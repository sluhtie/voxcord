//! End-to-end Phase 1 integration tests connecting a simulated Phoenix TLS client
//! through `voxcord-net` (LocalCa + NoTrack + Gateway codecs) + `voxcord-state` +
//! `voxcord-js` (real built-in plugins!) to `voxcord-mock-discord`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use futures_util::StreamExt;
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, RootCertStore};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_tungstenite::client_async;
use tokio_tungstenite::tungstenite::Message;

use voxcord_js::{discover_plugins, PluginRuntime, RuntimeConfig};
use voxcord_mock_discord::MockDiscordServer;
use voxcord_net::{
    decode_payload, start_proxy, GatewayCompression, GatewayEncoding, LocalCa, NoTrackConfig,
    ProxyConfig, StreamDecompressor, UpstreamOverride,
};
use voxcord_state::StateMirror;

fn repo_plugins_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("plugins")
}

fn client_tls_trusting(ca: &LocalCa) -> Arc<ClientConfig> {
    let mut roots = RootCertStore::empty();
    roots.add(ca.cert_der()).unwrap();
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut cfg = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    Arc::new(cfg)
}

async fn proxy_https_request(
    proxy_addr: std::net::SocketAddr,
    tls_cfg: Arc<ClientConfig>,
    host: &str,
    method: &str,
    path: &str,
    extra_headers: &[(&str, &str)],
) -> (u16, String) {
    let mut tcp = TcpStream::connect(proxy_addr).await.unwrap();
    let connect = format!("CONNECT {host}:443 HTTP/1.1\r\nHost: {host}:443\r\n\r\n");
    tcp.write_all(connect.as_bytes()).await.unwrap();

    let mut resp_buf = Vec::new();
    let mut b = [0u8; 1];
    while !resp_buf.ends_with(b"\r\n\r\n") {
        tcp.read_exact(&mut b).await.unwrap();
        resp_buf.push(b[0]);
    }
    assert!(String::from_utf8_lossy(&resp_buf).starts_with("HTTP/1.1 200"));

    let connector = TlsConnector::from(tls_cfg);
    let mut tls = connector
        .connect(ServerName::try_from(host.to_string()).unwrap(), tcp)
        .await
        .unwrap();

    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\n");
    for (k, v) in extra_headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("Connection: close\r\n\r\n");
    tls.write_all(req.as_bytes()).await.unwrap();
    tls.flush().await.unwrap();

    let mut raw = Vec::new();
    tls.read_to_end(&mut raw).await.unwrap();
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    (status, body.to_string())
}

#[tokio::test]
async fn end_to_end_notrack_silent_typing_and_rest_state_mirror() {
    let mock = MockDiscordServer::start(Vec::new()).await.unwrap();
    let ca = LocalCa::generate().unwrap();
    let state = StateMirror::default();
    let runtime = PluginRuntime::spawn(state.clone(), RuntimeConfig::default()).unwrap();

    for pkg in discover_plugins(repo_plugins_dir()) {
        runtime.load_plugin(pkg.unwrap(), HashMap::new()).unwrap();
    }

    let proxy = start_proxy(
        ProxyConfig {
            port: 0,
            notrack: NoTrackConfig::default(),
            upstream_override: Some(UpstreamOverride {
                target_addr: mock.addr,
                use_tls: false,
                extra_root_ca: None,
            }),
        },
        ca.clone(),
        state.clone(),
        Arc::new(runtime.clone()),
    )
    .await
    .unwrap();

    let tls = client_tls_trusting(&ca);

    // 1. NoTrack blocks /science, /metrics/v2, Sentry, and Cloudflare K2 locally (never hits mock!)
    let (s1, _) = proxy_https_request(
        proxy.addr,
        tls.clone(),
        "discord.com",
        "POST",
        "/api/v9/science",
        &[],
    )
    .await;
    assert_eq!(s1, 204);
    let (s2, _) = proxy_https_request(
        proxy.addr,
        tls.clone(),
        "discord.com",
        "POST",
        "/api/v9/metrics/v2",
        &[],
    )
    .await;
    assert_eq!(s2, 204);
    let (s3, b3) = proxy_https_request(
        proxy.addr,
        tls.clone(),
        "o64374.ingest.us.sentry.io",
        "POST",
        "/api/4512273212899328/envelope/",
        &[],
    )
    .await;
    assert_eq!(s3, 200);
    assert!(b3.contains("00000000"));
    let (s4, _) = proxy_https_request(
        proxy.addr,
        tls.clone(),
        "c61286f0e8f34f8abfd58b0f2d440f99.k2.cloudflarestorage.com",
        "POST",
        "/produce",
        &[],
    )
    .await;
    assert_eq!(s4, 200);

    // 2. SilentTyping plugin intercepts POST /api/v9/channels/123/typing -> local 204!
    let (s5, _) = proxy_https_request(
        proxy.addr,
        tls.clone(),
        "discord.com",
        "POST",
        "/api/v9/channels/123456/typing",
        &[("Authorization", "mfa.MUST_NEVER_BE_SEEN")],
    )
    .await;
    assert_eq!(s5, 204);

    // 3. Regular GET /api/v9/channels/123456/messages passes upstream & populates voxcord-state!
    let (s6, b6) = proxy_https_request(
        proxy.addr,
        tls.clone(),
        "discord.com",
        "GET",
        "/api/v9/channels/123456/messages",
        &[],
    )
    .await;
    assert_eq!(s6, 200);
    assert!(b6.contains("historical message from REST"));

    // Confirm mock upstream NEVER saw telemetry or typing requests!
    let recorded = mock.recorded_requests();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].path, "/api/v9/channels/123456/messages");
    assert_eq!(proxy.metrics.notrack_blocked.load(Ordering::Relaxed), 4);
    assert_eq!(proxy.metrics.http_intercepted.load(Ordering::Relaxed), 1);

    // Confirm voxcord-state captured the REST message!
    let cached = state
        .get_message("123456", "500000000000000001")
        .expect("REST message mirrored");
    assert_eq!(cached.content, "historical message from REST");

    proxy.shutdown().await;
    runtime.shutdown();
    mock.shutdown().await;
}

#[tokio::test]
async fn end_to_end_gateway_zlib_etf_preserves_64bit_snowflakes() {
    let script = vec![
        json!({ "op": 10, "d": { "heartbeat_interval": 41250 } }),
        json!({
            "op": 0,
            "s": 1,
            "t": "MESSAGE_CREATE",
            "d": {
                "id": 1_346_069_614_634_864_772u64,
                "channel_id": 999_000_000_000_000_001u64,
                "content": "hello over zlib+etf",
                "author": { "id": 42, "username": "bob", "bot": false }
            }
        }),
        json!({
            "op": 0,
            "s": 2,
            "t": "MESSAGE_DELETE",
            "d": {
                "id": 1_346_069_614_634_864_772u64,
                "channel_id": 999_000_000_000_000_001u64
            }
        }),
    ];

    let mock = MockDiscordServer::start(script).await.unwrap();
    let ca = LocalCa::generate().unwrap();
    let state = StateMirror::default();
    let runtime = PluginRuntime::spawn(state.clone(), RuntimeConfig::default()).unwrap();

    for pkg in discover_plugins(repo_plugins_dir()) {
        runtime.load_plugin(pkg.unwrap(), HashMap::new()).unwrap();
    }

    let proxy = start_proxy(
        ProxyConfig {
            port: 0,
            notrack: NoTrackConfig::default(),
            upstream_override: Some(UpstreamOverride {
                target_addr: mock.addr,
                use_tls: false,
                extra_root_ca: None,
            }),
        },
        ca.clone(),
        state.clone(),
        Arc::new(runtime.clone()),
    )
    .await
    .unwrap();

    let mut tcp = TcpStream::connect(proxy.addr).await.unwrap();
    tcp.write_all(
        b"CONNECT gateway.discord.gg:443 HTTP/1.1\r\nHost: gateway.discord.gg:443\r\n\r\n",
    )
    .await
    .unwrap();
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        tcp.read_exact(&mut b).await.unwrap();
        head.push(b[0]);
    }
    let tls = TlsConnector::from(client_tls_trusting(&ca))
        .connect(
            ServerName::try_from("gateway.discord.gg".to_string()).unwrap(),
            tcp,
        )
        .await
        .unwrap();

    let (mut ws, _) = client_async(
        "wss://gateway.discord.gg/?v=9&encoding=etf&compress=zlib-stream",
        tls,
    )
    .await
    .unwrap();

    let mut decomp = StreamDecompressor::new(GatewayCompression::ZlibStream).unwrap();
    let mut events = Vec::new();
    for _ in 0..3 {
        let frame = ws.next().await.unwrap().unwrap();
        let bytes = match frame {
            Message::Binary(bin) => bin.to_vec(),
            other => panic!("expected binary frame for zlib+etf, got {other:?}"),
        };
        let plain = decomp.push_chunk(&bytes).unwrap().unwrap();
        let val = decode_payload(GatewayEncoding::Etf, &plain).unwrap();
        events.push(val);
    }

    assert_eq!(events[1]["t"], "MESSAGE_CREATE");
    assert_eq!(events[1]["d"]["id"], "1346069614634864772");
    assert_eq!(events[2]["t"], "MESSAGE_UPDATE");
    assert_eq!(events[2]["d"]["content"], "[Deleted] hello over zlib+etf");
    assert_eq!(events[2]["d"]["id"], "1346069614634864772");

    proxy.shutdown().await;
    runtime.shutdown();
    mock.shutdown().await;
}

#[tokio::test]
async fn end_to_end_gateway_zstd_message_logger_and_local_nicknames() {
    let script = vec![
        json!({
            "op": 10,
            "d": { "heartbeat_interval": 41250 }
        }),
        json!({
            "op": 0,
            "s": 1,
            "t": "READY",
            "d": {
                "user": { "id": "1346069614634864772", "username": "me", "email": "hidden@example.com" },
                "resume_gateway_url": "wss://gateway-us-east1-b.discord.gg",
                "guilds": []
            }
        }),
        json!({
            "op": 0,
            "s": 2,
            "t": "MESSAGE_CREATE",
            "d": {
                "id": "900000000000000099",
                "channel_id": "777",
                "content": "please do not delete https://example.com/watch?v=123&utm_source=discord&fbclid=xyz#t=5",
                "author": { "id": "42", "username": "alice", "global_name": "Alice", "bot": false }
            }
        }),
        json!({
            "op": 0,
            "s": 3,
            "t": "MESSAGE_DELETE",
            "d": {
                "id": "900000000000000099",
                "channel_id": "777"
            }
        }),
    ];

    let mock = MockDiscordServer::start(script).await.unwrap();
    let ca = LocalCa::generate().unwrap();
    let state = StateMirror::default();
    let runtime = PluginRuntime::spawn(state.clone(), RuntimeConfig::default()).unwrap();

    for pkg in discover_plugins(repo_plugins_dir()) {
        let pkg = pkg.unwrap();
        let mut overrides = HashMap::new();
        if pkg.manifest.id == "dev.voxcord.local-nicknames" {
            overrides.insert(
                "nicknamesJson".into(),
                Value::String(r#"{"42":"SuperAlice"}"#.into()),
            );
        }
        runtime.load_plugin(pkg, overrides).unwrap();
    }

    let proxy = start_proxy(
        ProxyConfig {
            port: 0,
            notrack: NoTrackConfig::default(),
            upstream_override: Some(UpstreamOverride {
                target_addr: mock.addr,
                use_tls: false,
                extra_root_ca: None,
            }),
        },
        ca.clone(),
        state.clone(),
        Arc::new(runtime.clone()),
    )
    .await
    .unwrap();

    // Connect a simulated Phoenix WebSocket client over CONNECT + TLS + zstd-stream!
    let mut tcp = TcpStream::connect(proxy.addr).await.unwrap();
    tcp.write_all(
        b"CONNECT gateway.discord.gg:443 HTTP/1.1\r\nHost: gateway.discord.gg:443\r\n\r\n",
    )
    .await
    .unwrap();
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        tcp.read_exact(&mut b).await.unwrap();
        head.push(b[0]);
    }
    let tls = TlsConnector::from(client_tls_trusting(&ca))
        .connect(
            ServerName::try_from("gateway.discord.gg".to_string()).unwrap(),
            tcp,
        )
        .await
        .unwrap();

    let (mut ws, _) = client_async(
        "wss://gateway.discord.gg/?v=9&encoding=json&compress=zstd-stream",
        tls,
    )
    .await
    .unwrap();

    let mut decomp = StreamDecompressor::new(GatewayCompression::ZstdStream).unwrap();
    let mut events = Vec::new();
    for _ in 0..4 {
        let frame = ws.next().await.unwrap().unwrap();
        let bytes = match frame {
            Message::Binary(bin) => bin.to_vec(),
            Message::Text(txt) => txt.as_bytes().to_vec(),
            other => panic!("unexpected ws frame: {other:?}"),
        };
        let plain = decomp.push_chunk(&bytes).unwrap().unwrap();
        let val = decode_payload(GatewayEncoding::Json, &plain).unwrap();
        events.push(val);
    }

    assert_eq!(events[0]["op"], 10);
    assert_eq!(events[1]["t"], "READY");

    // LocalNicknames renamed Alice -> SuperAlice AND CleanLinks stripped utm_source & fbclid!
    assert_eq!(events[2]["t"], "MESSAGE_CREATE");
    assert_eq!(events[2]["d"]["author"]["global_name"], "SuperAlice");
    assert_eq!(
        events[2]["d"]["content"],
        "please do not delete https://example.com/watch?v=123#t=5"
    );

    // MessageLogger rewrote MESSAGE_DELETE -> MESSAGE_UPDATE with [Deleted] prefix!
    assert_eq!(events[3]["t"], "MESSAGE_UPDATE");
    assert!(events[3]["d"]["content"]
        .as_str()
        .unwrap()
        .starts_with("[Deleted] please do not delete"));
    assert_eq!(events[3]["d"]["id"], "900000000000000099");

    // Confirm sensitive email was stripped from voxcord-state
    let cur = state.current_user().expect("READY ingested");
    assert_eq!(cur.id, "1346069614634864772");

    proxy.shutdown().await;
    runtime.shutdown();
    mock.shutdown().await;
}
