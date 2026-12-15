//! Authenticated local JSON-RPC 2.0 IPC over loopback TCP (`127.0.0.1`).
//!
//! Security model (`docs/architecture/overview.md`):
//! - Bound strictly to `127.0.0.1` (never `0.0.0.0`).
//! - Protected by a fresh per-session 256-bit random hex bearer token written
//!   to `ipc.token` with `0600` permissions on Unix.
//! - Requests without a matching token are rejected with JSON-RPC error `-32001`.

use std::fs;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

#[derive(Debug, Error)]
pub enum IpcError {
    #[error("io error: {0}")]
    Io(#[from] io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("random generation error: {0}")]
    Random(String),
    #[error("ipc server returned error ({code}): {message}")]
    Remote { code: i64, message: String },
}

/// Persisted session descriptor written to `ipc.token` (`0600` on Unix).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcTokenFile {
    pub port: u16,
    pub pid: u32,
    pub token: String,
}

#[derive(Debug, Deserialize)]
struct RpcRequest {
    #[serde(default)]
    id: Value,
    #[serde(default)]
    auth: String,
    method: String,
    #[serde(default)]
    params: Value,
}

/// Handler trait implemented by `voxcord-launcher` to answer authenticated IPC methods.
pub trait IpcHandler: Send + Sync + 'static {
    fn handle(&self, method: &str, params: Value) -> Result<Value, (i64, String)>;
}

/// Handle to a running authenticated IPC server.
pub struct RunningIpcServer {
    pub addr: SocketAddr,
    pub token_path: PathBuf,
    shutdown_tx: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}

impl RunningIpcServer {
    pub async fn shutdown(self) {
        let _ = self.shutdown_tx.send(true);
        let _ = self.task.await;
        let _ = fs::remove_file(&self.token_path);
    }
}

/// Starts the authenticated JSON-RPC IPC server on `127.0.0.1:<port>` and writes `token_path`.
pub async fn start_ipc_server(
    port: u16,
    token_path: impl AsRef<Path>,
    handler: Arc<dyn IpcHandler>,
) -> Result<RunningIpcServer, IpcError> {
    let token_path = token_path.as_ref().to_path_buf();
    let token = generate_hex_token()?;

    let listener =
        TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)).await?;
    let addr = listener.local_addr()?;

    if let Some(parent) = token_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let meta = IpcTokenFile {
        port: addr.port(),
        pid: std::process::id(),
        token: token.clone(),
    };
    fs::write(&token_path, serde_json::to_string_pretty(&meta)?)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&token_path, fs::Permissions::from_mode(0o600))?;
    }

    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
    let expected_token = Arc::new(token);

    let task = tokio::spawn(async move {
        tracing::info!(%addr, "voxcord-core authenticated IPC listening");
        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
                accepted = listener.accept() => {
                    if let Ok((stream, _)) = accepted {
                        let handler = handler.clone();
                        let expected = expected_token.clone();
                        tokio::spawn(async move {
                            let _ = serve_ipc_conn(stream, expected, handler).await;
                        });
                    }
                }
            }
        }
    });

    Ok(RunningIpcServer {
        addr,
        token_path,
        shutdown_tx,
        task,
    })
}

async fn serve_ipc_conn(
    stream: TcpStream,
    expected_token: Arc<String>,
    handler: Arc<dyn IpcHandler>,
) -> io::Result<()> {
    let (reader, mut writer) = stream.into_split();
    let mut lines = BufReader::new(reader).lines();

    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let resp = match serde_json::from_str::<RpcRequest>(&line) {
            Err(err) => json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": { "code": -32700, "message": format!("invalid JSON: {err}") }
            }),
            Ok(req) => {
                if !constant_time_eq(req.auth.as_bytes(), expected_token.as_bytes()) {
                    json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "error": { "code": -32001, "message": "unauthorized IPC token" }
                    })
                } else {
                    let h = handler.clone();
                    let method = req.method;
                    let params = req.params;
                    let handled = tokio::task::spawn_blocking(move || h.handle(&method, params))
                        .await
                        .unwrap_or_else(|e| Err((-32603, format!("ipc worker error: {e}"))));
                    match handled {
                        Ok(result) => json!({
                            "jsonrpc": "2.0",
                            "id": req.id,
                            "result": result
                        }),
                        Err((code, message)) => json!({
                            "jsonrpc": "2.0",
                            "id": req.id,
                            "error": { "code": code, "message": message }
                        }),
                    }
                }
            }
        };
        let mut encoded = serde_json::to_string(&resp).unwrap_or_default();
        encoded.push('\n');
        writer.write_all(encoded.as_bytes()).await?;
        writer.flush().await?;
    }
    Ok(())
}

/// Client helper for `voxcord status` and `voxcord-ui`.
pub struct IpcClient {
    addr: SocketAddr,
    token: String,
}

impl IpcClient {
    pub fn from_token_file(token_path: impl AsRef<Path>) -> Result<Self, IpcError> {
        let raw = fs::read_to_string(token_path)?;
        let info: IpcTokenFile = serde_json::from_str(&raw)?;
        Ok(Self {
            addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), info.port),
            token: info.token,
        })
    }

    pub async fn call(&self, method: &str, params: Value) -> Result<Value, IpcError> {
        let stream = TcpStream::connect(self.addr).await?;
        let (reader, mut writer) = stream.into_split();
        let mut req = serde_json::to_string(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "auth": self.token,
            "method": method,
            "params": params,
        }))?;
        req.push('\n');
        writer.write_all(req.as_bytes()).await?;
        writer.flush().await?;

        let mut line = String::new();
        let mut buf_reader = BufReader::new(reader);
        buf_reader.read_line(&mut line).await?;
        let val: Value = serde_json::from_str(&line)?;
        if let Some(err) = val.get("error") {
            return Err(IpcError::Remote {
                code: err.get("code").and_then(Value::as_i64).unwrap_or(-1),
                message: err
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown error")
                    .to_string(),
            });
        }
        Ok(val.get("result").cloned().unwrap_or(Value::Null))
    }
}

fn generate_hex_token() -> Result<String, IpcError> {
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).map_err(|e| IpcError::Random(e.to_string()))?;
    let mut out = String::with_capacity(64);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    Ok(out)
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestHandler;
    impl IpcHandler for TestHandler {
        fn handle(&self, method: &str, _params: Value) -> Result<Value, (i64, String)> {
            match method {
                "ping" => Ok(json!({ "pong": true })),
                _ => Err((-32601, "method not found".into())),
            }
        }
    }

    #[tokio::test]
    async fn authenticated_ipc_accepts_valid_token_and_rejects_bad_token() {
        let token_path =
            std::env::temp_dir().join(format!("voxcord-ipc-test-{}.token", std::process::id()));
        let _ = fs::remove_file(&token_path);

        let srv = start_ipc_server(0, &token_path, Arc::new(TestHandler))
            .await
            .unwrap();

        let client = IpcClient::from_token_file(&token_path).unwrap();
        let res = client.call("ping", Value::Null).await.unwrap();
        assert_eq!(res["pong"], true);

        let bad_client = IpcClient {
            addr: srv.addr,
            token: "0".repeat(64),
        };
        let err = bad_client.call("ping", Value::Null).await.unwrap_err();
        assert!(err.to_string().contains("unauthorized"));

        srv.shutdown().await;
        assert!(!token_path.exists());
    }
}
