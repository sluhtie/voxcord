//! Offline Mock Discord Server (REST + Gateway with `zstd-stream` / `zlib-stream` & JSON / ETF)
//! for deterministic integration testing without real Discord accounts.

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio_tungstenite::accept_async;
use tokio_tungstenite::tungstenite::Message;

use voxcord_net::{encode_payload, GatewayCompression, GatewayEncoding, StreamCompressor};

/// Record of an HTTP request that reached the mock upstream Discord server.
#[derive(Debug, Clone)]
pub struct RecordedRequest {
    pub method: String,
    pub path: String,
}

/// Running handle to a mock Discord server.
pub struct MockDiscordServer {
    pub addr: SocketAddr,
    pub received_http: Arc<Mutex<Vec<RecordedRequest>>>,
    shutdown_tx: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}

impl MockDiscordServer {
    /// Starts the mock Discord server on `127.0.0.1:0` with a predefined script of
    /// Gateway events pushed to any connecting WebSocket client.
    pub async fn start(gateway_script: Vec<Value>) -> io::Result<Self> {
        let listener =
            TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)).await?;
        let addr = listener.local_addr()?;
        let received_http = Arc::new(Mutex::new(Vec::new()));
        let script = Arc::new(gateway_script);
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

        let rec_clone = received_http.clone();
        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    accepted = listener.accept() => {
                        if let Ok((stream, _)) = accepted {
                            let rec = rec_clone.clone();
                            let sc = script.clone();
                            tokio::spawn(async move {
                                let _ = handle_mock_conn(stream, rec, sc).await;
                            });
                        }
                    }
                }
            }
        });

        Ok(Self {
            addr,
            received_http,
            shutdown_tx,
            task,
        })
    }

    /// Returns a snapshot of every HTTP request that reached the mock upstream.
    pub fn recorded_requests(&self) -> Vec<RecordedRequest> {
        self.received_http.lock().unwrap().clone()
    }

    pub async fn shutdown(self) {
        let _ = self.shutdown_tx.send(true);
        let _ = self.task.await;
    }
}

async fn handle_mock_conn(
    mut stream: TcpStream,
    recorded: Arc<Mutex<Vec<RecordedRequest>>>,
    script: Arc<Vec<Value>>,
) -> io::Result<()> {
    let mut head = Vec::with_capacity(1024);
    let mut b = [0u8; 1];
    while head.len() < 32768 {
        if stream.read(&mut b).await? == 0 {
            return Ok(());
        }
        head.push(b[0]);
        if head.ends_with(b"\r\n\r\n") {
            break;
        }
    }

    let mut hdrs = [httparse::EMPTY_HEADER; 64];
    let mut req = httparse::Request::new(&mut hdrs);
    req.parse(&head)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    let method = req.method.unwrap_or("GET").to_string();
    let path = req.path.unwrap_or("/").to_string();

    let mut headers = HashMap::new();
    for h in req.headers {
        if !h.name.is_empty() {
            headers.insert(
                h.name.to_ascii_lowercase(),
                String::from_utf8_lossy(h.value).trim().to_string(),
            );
        }
    }

    let is_ws = headers
        .get("upgrade")
        .is_some_and(|v| v.eq_ignore_ascii_case("websocket"));

    if is_ws {
        let query = path.split_once('?').map(|(_, q)| q);
        let compression = GatewayCompression::from_query(query);
        let encoding = GatewayEncoding::from_query(query);

        let prefixed = PrefixedTcp {
            prefix: head,
            pos: 0,
            inner: stream,
        };
        let mut ws = accept_async(prefixed)
            .await
            .map_err(|e| io::Error::other(e.to_string()))?;
        let mut comp =
            StreamCompressor::new(compression).map_err(|e| io::Error::other(e.to_string()))?;

        // Push HELLO + scripted dispatch events
        for event in script.iter() {
            let encoded =
                encode_payload(encoding, event).map_err(|e| io::Error::other(e.to_string()))?;
            let wire = comp
                .compress_message(&encoded)
                .map_err(|e| io::Error::other(e.to_string()))?;
            let msg =
                if compression == GatewayCompression::None && encoding == GatewayEncoding::Json {
                    Message::Text(String::from_utf8_lossy(&wire).into_owned().into())
                } else {
                    Message::Binary(wire.into())
                };
            ws.send(msg)
                .await
                .map_err(|e| io::Error::other(e.to_string()))?;
        }

        // Wait briefly for client close
        let _ = ws.next().await;
        return Ok(());
    }

    // Drain optional body
    if let Some(len) = headers
        .get("content-length")
        .and_then(|s| s.parse::<usize>().ok())
    {
        let mut sink = vec![0u8; len];
        let _ = stream.read_exact(&mut sink).await;
    }

    recorded.lock().unwrap().push(RecordedRequest {
        method: method.clone(),
        path: path.clone(),
    });

    let body = if path.starts_with("/api/v9/channels/") && path.ends_with("/messages") {
        json!([
            {
                "id": "500000000000000001",
                "channel_id": "123456",
                "content": "historical message from REST",
                "author": { "id": "42", "username": "alice" }
            }
        ])
        .to_string()
    } else if path.starts_with("/api/v9/users/@me") {
        json!({ "id": "1346069614634864772", "username": "mock_user" }).to_string()
    } else {
        json!({ "ok": true, "path": path }).to_string()
    };

    let resp = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(resp.as_bytes()).await?;
    stream.flush().await?;
    Ok(())
}

struct PrefixedTcp {
    prefix: Vec<u8>,
    pos: usize,
    inner: TcpStream,
}

impl AsyncRead for PrefixedTcp {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if this.pos < this.prefix.len() {
            let avail = &this.prefix[this.pos..];
            let n = avail.len().min(buf.remaining());
            buf.put_slice(&avail[..n]);
            this.pos += n;
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut this.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for PrefixedTcp {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner).poll_write(cx, buf)
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_flush(cx)
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
    }
}
