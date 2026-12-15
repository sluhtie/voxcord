//! Local TLS-terminating HTTP/HTTPS/WebSocket MITM proxy bound strictly to `127.0.0.1`.
//!
//! - Only intercepts configured Discord & telemetry hostnames; all unrelated traffic
//!   is transparently TCP-tunneled untouched.
//! - Applies `NoTrack` before user plugins, enforces the immutable auth/MFA/billing
//!   denylist, feeds `voxcord-state`, and runs independent streaming compression
//!   contexts (`zstd-stream` / `zlib-stream`) for Gateway sessions.

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};

use futures_util::{SinkExt, StreamExt};
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, RootCertStore};
use serde_json::Value;
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio_rustls::{TlsAcceptor, TlsConnector};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{accept_async, client_async};

use voxcord_state::StateMirror;

use crate::ca::{CaError, LocalCa};
use crate::codec::{
    decode_payload, encode_payload, GatewayCompression, GatewayEncoding, StreamCompressor,
    StreamDecompressor,
};
use crate::interceptor::{GatewayAction, HttpAction, InterceptedHttpRequest, NetInterceptor};
use crate::notrack::{
    check_notrack, is_immutable_sensitive_route, redact_headers, should_intercept_host,
    strip_api_prefix, NoTrackConfig, SyntheticResponse,
};

#[derive(Debug, Error)]
pub enum ProxyError {
    #[error("io error: {0}")]
    Io(#[from] io::Error),
    #[error("ca error: {0}")]
    Ca(#[from] CaError),
    #[error("tls error: {0}")]
    Tls(#[from] rustls::Error),
    #[error("invalid loopback bind address: must be 127.0.0.1")]
    NonLoopbackBind,
}

/// Optional upstream override used strictly for offline tests (`voxcord-mock-discord`).
#[derive(Clone)]
pub struct UpstreamOverride {
    /// Target TCP address (e.g., `127.0.0.1:<mock_port>`).
    pub target_addr: SocketAddr,
    /// When `true`, connect to the mock server using TLS trusting `extra_root_ca`.
    /// When `false`, connect to the local mock server over plaintext loopback TCP.
    pub use_tls: bool,
    /// Optional DER-encoded CA trusted for mock TLS upstreams.
    pub extra_root_ca: Option<rustls::pki_types::CertificateDer<'static>>,
}

/// Configuration for [`VoxcordProxy`].
#[derive(Clone)]
pub struct ProxyConfig {
    /// Loopback port (`0` selects an ephemeral OS port). Always binds to `127.0.0.1`.
    pub port: u16,
    /// Built-in privacy blocker configuration (`NoTrack`).
    pub notrack: NoTrackConfig,
    /// Optional upstream override for deterministic offline testing.
    pub upstream_override: Option<UpstreamOverride>,
}

impl Default for ProxyConfig {
    fn default() -> Self {
        Self {
            port: 18443,
            notrack: NoTrackConfig::default(),
            upstream_override: None,
        }
    }
}

/// Live atomic metrics for diagnostics & UI dashboards.
#[derive(Debug, Default)]
pub struct ProxyMetrics {
    pub connections_total: AtomicU64,
    pub notrack_blocked: AtomicU64,
    pub http_intercepted: AtomicU64,
    pub gateway_events_seen: AtomicU64,
    pub gateway_events_modified: AtomicU64,
    pub gateway_events_dropped: AtomicU64,
}

/// Running handle to a [`VoxcordProxy`] instance.
pub struct RunningProxy {
    pub addr: SocketAddr,
    pub metrics: Arc<ProxyMetrics>,
    shutdown_tx: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}

impl RunningProxy {
    /// Signals graceful shutdown and waits for the accept loop to stop.
    pub async fn shutdown(self) {
        let _ = self.shutdown_tx.send(true);
        let _ = self.task.await;
    }
}

struct SharedCtx {
    ca: LocalCa,
    state: StateMirror,
    interceptor: Arc<dyn NetInterceptor>,
    notrack: NoTrackConfig,
    upstream_override: Option<UpstreamOverride>,
    upstream_tls: Arc<ClientConfig>,
    metrics: Arc<ProxyMetrics>,
}

/// Starts the Voxcord local TLS proxy bound strictly to `127.0.0.1:<config.port>`.
pub async fn start_proxy(
    config: ProxyConfig,
    ca: LocalCa,
    state: StateMirror,
    interceptor: Arc<dyn NetInterceptor>,
) -> Result<RunningProxy, ProxyError> {
    let bind_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), config.port);
    if !bind_addr.ip().is_loopback() {
        return Err(ProxyError::NonLoopbackBind);
    }

    let listener = TcpListener::bind(bind_addr).await?;
    let local_addr = listener.local_addr()?;

    let mut root_store = RootCertStore::empty();
    root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    if let Some(ref ov) = config.upstream_override {
        if let Some(ref extra_der) = ov.extra_root_ca {
            let _ = root_store.add(extra_der.clone());
        }
    }

    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut upstream_tls = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_root_certificates(root_store)
        .with_no_client_auth();
    upstream_tls.alpn_protocols = vec![b"http/1.1".to_vec()];

    let metrics = Arc::new(ProxyMetrics::default());
    let ctx = Arc::new(SharedCtx {
        ca,
        state,
        interceptor,
        notrack: config.notrack,
        upstream_override: config.upstream_override,
        upstream_tls: Arc::new(upstream_tls),
        metrics: metrics.clone(),
    });

    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
    let task = tokio::spawn(async move {
        tracing::info!(%local_addr, "voxcord-net local proxy listening");
        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
                accept_res = listener.accept() => {
                    match accept_res {
                        Ok((stream, _peer)) => {
                            let ctx = ctx.clone();
                            ctx.metrics.connections_total.fetch_add(1, Ordering::Relaxed);
                            tokio::spawn(async move {
                                if let Err(err) = handle_client(stream, ctx).await {
                                    tracing::debug!(error = %err, "proxy connection ended");
                                }
                            });
                        }
                        Err(err) => {
                            tracing::warn!(error = %err, "proxy accept error");
                        }
                    }
                }
            }
        }
    });

    Ok(RunningProxy {
        addr: local_addr,
        metrics,
        shutdown_tx,
        task,
    })
}

async fn handle_client(mut client: TcpStream, ctx: Arc<SharedCtx>) -> io::Result<()> {
    let head = read_http_head(&mut client).await?;
    if head.is_empty() {
        return Ok(());
    }

    let (method, target, _headers) = parse_request_head(&head)?;
    if !method.eq_ignore_ascii_case("CONNECT") {
        let resp = SyntheticResponse {
            status: 405,
            content_type: "text/plain",
            body: b"Voxcord proxy expects HTTPS CONNECT tunnels".to_vec(),
        };
        write_synthetic_response(&mut client, &resp).await?;
        return Ok(());
    }

    let (host, port) = split_host_port(&target, 443);

    // Blindly tunnel unrelated hosts without TLS interception!
    if !should_intercept_host(&host) && ctx.upstream_override.is_none() {
        let mut upstream = TcpStream::connect((host.as_str(), port)).await?;
        client
            .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
            .await?;
        let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
        return Ok(());
    }

    client
        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        .await?;

    let server_cfg = ctx
        .ca
        .server_config_for_host(&host)
        .map_err(|e| io::Error::other(e.to_string()))?;
    let acceptor = TlsAcceptor::from(server_cfg);
    let mut tls_client = acceptor.accept(client).await?;

    // Read the inner decrypted HTTP/1.1 request head
    let inner_head = read_http_head(&mut tls_client).await?;
    if inner_head.is_empty() {
        return Ok(());
    }
    let (inner_method, inner_target, inner_headers_vec) = parse_request_head(&inner_head)?;

    let is_ws = header_get(&inner_headers_vec, "upgrade")
        .is_some_and(|v| v.eq_ignore_ascii_case("websocket"));

    if is_ws {
        handle_gateway_websocket(tls_client, inner_head, &host, port, &inner_target, ctx).await
    } else {
        handle_https_request(
            tls_client,
            &inner_method,
            &host,
            port,
            &inner_target,
            inner_headers_vec,
            ctx,
        )
        .await
    }
}

async fn handle_https_request<S>(
    mut client: S,
    method: &str,
    host: &str,
    port: u16,
    target: &str,
    headers: Vec<(String, String)>,
    ctx: Arc<SharedCtx>,
) -> io::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut req_body = read_http_body(&mut client, &headers, false).await?;

    // Stage 1: Always-on NoTrack blocker
    if let Some(synth) = check_notrack(&ctx.notrack, host, method, target) {
        ctx.metrics.notrack_blocked.fetch_add(1, Ordering::Relaxed);
        tracing::debug!(host, method, path = target, "NoTrack blocked request");
        write_synthetic_response(&mut client, &synth).await?;
        return Ok(());
    }

    // Stage 2: Plugin http:intercept (skipping immutable auth/MFA/billing routes!)
    if !is_immutable_sensitive_route(target) {
        let header_map: HashMap<String, String> = headers.iter().cloned().collect();
        let sanitized = InterceptedHttpRequest {
            method: method.to_string(),
            host: host.to_string(),
            path: target.to_string(),
            headers: redact_headers(&header_map),
            body: String::from_utf8(req_body.clone()).ok(),
        };
        match ctx.interceptor.on_http_request(&sanitized) {
            HttpAction::Pass => {}
            HttpAction::ModifyBody(new_body) => {
                ctx.metrics.http_intercepted.fetch_add(1, Ordering::Relaxed);
                req_body = new_body;
            }
            HttpAction::Respond(synth) => {
                ctx.metrics.http_intercepted.fetch_add(1, Ordering::Relaxed);
                write_synthetic_response(&mut client, &synth).await?;
                return Ok(());
            }
        }
    }

    let is_messages_fetch = method.eq_ignore_ascii_case("GET") && {
        let stripped = strip_api_prefix(target.split('?').next().unwrap_or(target));
        stripped.starts_with("/channels/") && stripped.ends_with("/messages")
    };

    // Stage 3: Forward upstream
    let mut upstream = connect_upstream(host, port, &ctx).await?;
    let mut wire_req = format!("{method} {target} HTTP/1.1\r\n");
    let mut has_host = false;
    for (k, v) in &headers {
        let lower = k.to_ascii_lowercase();
        if lower == "connection" || lower == "transfer-encoding" || lower == "content-length" {
            continue;
        }
        if lower == "host" {
            has_host = true;
        }
        if lower == "accept-encoding" && is_messages_fetch {
            let negotiated = filter_accept_encoding(v);
            wire_req.push_str(&format!("{k}: {negotiated}\r\n"));
            continue;
        }
        wire_req.push_str(&format!("{k}: {v}\r\n"));
    }
    if !has_host {
        wire_req.push_str(&format!("Host: {host}\r\n"));
    }
    if !req_body.is_empty() {
        wire_req.push_str(&format!("Content-Length: {}\r\n", req_body.len()));
    }
    wire_req.push_str("Connection: close\r\n\r\n");
    upstream.write_all(wire_req.as_bytes()).await?;
    if !req_body.is_empty() {
        upstream.write_all(&req_body).await?;
    }
    upstream.flush().await?;

    let resp_head = read_http_head(&mut upstream).await?;
    if resp_head.is_empty() {
        return Ok(());
    }
    let (status_line, status_code, resp_headers) = parse_response_head(&resp_head)?;
    let no_body =
        method.eq_ignore_ascii_case("HEAD") || matches!(status_code, 100..=199 | 204 | 304);
    let resp_body = if no_body {
        Vec::new()
    } else {
        read_http_body(&mut upstream, &resp_headers, true).await?
    };

    // Feed voxcord-state on GET /channels/:id/messages
    if method.eq_ignore_ascii_case("GET") && (200..300).contains(&status_code) {
        let stripped = strip_api_prefix(target.split('?').next().unwrap_or(target));
        if stripped.starts_with("/channels/") && stripped.ends_with("/messages") {
            let decoded_body = maybe_decompress_http_body(&resp_headers, &resp_body);
            if let Ok(Value::Array(msgs)) = serde_json::from_slice::<Value>(&decoded_body) {
                ctx.state.ingest_rest_messages(&msgs);
            }
        }
    }

    // Write clean HTTP/1.1 response back to Phoenix (preserving duplicate headers like Set-Cookie!)
    let mut wire_resp = format!("{status_line}\r\n");
    for (k, v) in &resp_headers {
        let lower = k.to_ascii_lowercase();
        if lower == "connection" || lower == "transfer-encoding" || lower == "content-length" {
            continue;
        }
        wire_resp.push_str(&format!("{k}: {v}\r\n"));
    }
    if !no_body {
        wire_resp.push_str(&format!("Content-Length: {}\r\n", resp_body.len()));
    }
    wire_resp.push_str("Connection: close\r\n\r\n");
    client.write_all(wire_resp.as_bytes()).await?;
    if !resp_body.is_empty() {
        client.write_all(&resp_body).await?;
    }
    client.flush().await?;
    let _ = client.shutdown().await;
    Ok(())
}

async fn handle_gateway_websocket<S>(
    client_tls: S,
    initial_http_head: Vec<u8>,
    host: &str,
    port: u16,
    target: &str,
    ctx: Arc<SharedCtx>,
) -> io::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let query = target.split_once('?').map(|(_, q)| q);
    let compression = GatewayCompression::from_query(query);
    let encoding = GatewayEncoding::from_query(query);
    tracing::info!(
        host,
        ?encoding,
        ?compression,
        "intercepting Discord Gateway session"
    );

    // Replay the already-read WebSocket upgrade request into tokio-tungstenite's accept_async
    let prefixed = PrefixedStream::new(initial_http_head, client_tls);
    let client_ws = accept_async(prefixed)
        .await
        .map_err(|e| io::Error::other(format!("client ws accept failed: {e}")))?;

    let upstream_stream = connect_upstream(host, port, &ctx).await?;
    let scheme = match &ctx.upstream_override {
        Some(ov) if !ov.use_tls => "ws",
        _ => "wss",
    };
    let upstream_url = format!("{scheme}://{host}{target}");
    let (upstream_ws, _) = client_async(&upstream_url, upstream_stream)
        .await
        .map_err(|e| io::Error::other(format!("upstream ws connect failed: {e}")))?;

    let (mut client_sink, mut client_stream) = client_ws.split();
    let (mut upstream_sink, mut upstream_stream) = upstream_ws.split();

    let mut upstream_decomp =
        StreamDecompressor::new(compression).map_err(|e| io::Error::other(e.to_string()))?;
    let mut client_comp =
        StreamCompressor::new(compression).map_err(|e| io::Error::other(e.to_string()))?;

    let c2u = async {
        while let Some(msg) = client_stream.next().await {
            match msg {
                Ok(m) => {
                    if upstream_sink.send(m).await.is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    };

    let u2c = async {
        while let Some(msg) = upstream_stream.next().await {
            let msg = match msg {
                Ok(m) => m,
                Err(_) => break,
            };

            let raw_bytes = match msg {
                Message::Binary(b) => b.to_vec(),
                Message::Text(t) => t.as_bytes().to_vec(),
                other => {
                    if client_sink.send(other).await.is_err() {
                        break;
                    }
                    continue;
                }
            };

            let plain = match upstream_decomp.push_chunk(&raw_bytes) {
                Ok(Some(p)) => p,
                Ok(None) => continue, // wait for flush suffix
                Err(err) => {
                    tracing::warn!(error = %err, "gateway decompress failed; closing session");
                    break;
                }
            };

            let mut payload = match decode_payload(encoding, &plain) {
                Ok(v) => v,
                Err(err) => {
                    tracing::warn!(error = %err, "gateway decode failed; forwarding raw");
                    if forward_gateway_frame(
                        &mut client_sink,
                        &mut client_comp,
                        compression,
                        encoding,
                        &plain,
                    )
                    .await
                    .is_err()
                    {
                        break;
                    }
                    continue;
                }
            };

            // Process Opcode 0 (Dispatch) events through state mirror & plugins
            let mut drop_frame = false;
            if payload.get("op").and_then(Value::as_u64) == Some(0) {
                if let Some(event_name) = payload
                    .get("t")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
                {
                    ctx.metrics
                        .gateway_events_seen
                        .fetch_add(1, Ordering::Relaxed);
                    let data = payload.get("d").cloned().unwrap_or(Value::Null);

                    if event_name == "READY" {
                        if let Some(resume) = data.get("resume_gateway_url").and_then(Value::as_str)
                        {
                            tracing::debug!(
                                resume_gateway_url = resume,
                                "captured READY resume_gateway_url"
                            );
                        }
                    }

                    // 1. Update protocol state mirror BEFORE plugins run on MESSAGE_CREATE,
                    //    but AFTER lookup for MESSAGE_DELETE (state mirror doesn't delete on MESSAGE_DELETE).
                    ctx.state.ingest_gateway_event(&event_name, &data);

                    // 2. Run plugin/interceptor pipeline
                    match ctx.interceptor.on_gateway_dispatch(&event_name, &data) {
                        GatewayAction::Pass => {}
                        GatewayAction::Drop => {
                            ctx.metrics
                                .gateway_events_dropped
                                .fetch_add(1, Ordering::Relaxed);
                            drop_frame = true;
                        }
                        GatewayAction::Modify(new_data) => {
                            ctx.metrics
                                .gateway_events_modified
                                .fetch_add(1, Ordering::Relaxed);
                            if let Some(obj) = payload.as_object_mut() {
                                obj.insert("d".to_string(), new_data);
                            }
                        }
                        GatewayAction::ReplaceWith {
                            event_name: new_name,
                            data: new_data,
                        } => {
                            ctx.metrics
                                .gateway_events_modified
                                .fetch_add(1, Ordering::Relaxed);
                            if let Some(obj) = payload.as_object_mut() {
                                obj.insert("t".to_string(), Value::String(new_name));
                                obj.insert("d".to_string(), new_data);
                            }
                        }
                    }
                }
            }

            if drop_frame {
                continue;
            }

            let encoded = match encode_payload(encoding, &payload) {
                Ok(b) => b,
                Err(err) => {
                    tracing::warn!(error = %err, "gateway re-encode failed");
                    break;
                }
            };
            if forward_gateway_frame(
                &mut client_sink,
                &mut client_comp,
                compression,
                encoding,
                &encoded,
            )
            .await
            .is_err()
            {
                break;
            }
        }
    };

    tokio::select! {
        _ = c2u => {}
        _ = u2c => {}
    }
    Ok(())
}

async fn forward_gateway_frame<S, E>(
    sink: &mut S,
    comp: &mut StreamCompressor,
    compression: GatewayCompression,
    encoding: GatewayEncoding,
    plain_bytes: &[u8],
) -> Result<(), io::Error>
where
    S: futures_util::Sink<Message, Error = E> + Unpin,
    E: std::fmt::Display,
{
    let wire = comp
        .compress_message(plain_bytes)
        .map_err(|e| io::Error::other(e.to_string()))?;
    let msg = if compression == GatewayCompression::None && encoding == GatewayEncoding::Json {
        Message::Text(String::from_utf8_lossy(&wire).into_owned().into())
    } else {
        Message::Binary(wire.into())
    };
    sink.send(msg)
        .await
        .map_err(|e| io::Error::other(e.to_string()))
}

enum UpstreamStream {
    Plain(TcpStream),
    Tls(Box<tokio_rustls::client::TlsStream<TcpStream>>),
}

impl AsyncRead for UpstreamStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_read(cx, buf),
            Self::Tls(s) => Pin::new(s).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for UpstreamStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_write(cx, buf),
            Self::Tls(s) => Pin::new(s).poll_write(cx, buf),
        }
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_flush(cx),
            Self::Tls(s) => Pin::new(s).poll_flush(cx),
        }
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_shutdown(cx),
            Self::Tls(s) => Pin::new(s).poll_shutdown(cx),
        }
    }
}

async fn connect_upstream(host: &str, port: u16, ctx: &SharedCtx) -> io::Result<UpstreamStream> {
    if let Some(ref ov) = ctx.upstream_override {
        let tcp = TcpStream::connect(ov.target_addr).await?;
        if !ov.use_tls {
            return Ok(UpstreamStream::Plain(tcp));
        }
        let server_name = ServerName::try_from(host.to_string())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid DNS name"))?;
        let connector = TlsConnector::from(ctx.upstream_tls.clone());
        let tls = connector.connect(server_name, tcp).await?;
        return Ok(UpstreamStream::Tls(Box::new(tls)));
    }

    let tcp = TcpStream::connect((host, port)).await?;
    let server_name = ServerName::try_from(host.to_string())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid DNS name"))?;
    let connector = TlsConnector::from(ctx.upstream_tls.clone());
    let tls = connector.connect(server_name, tcp).await?;
    Ok(UpstreamStream::Tls(Box::new(tls)))
}

struct PrefixedStream<S> {
    prefix: Vec<u8>,
    pos: usize,
    inner: S,
}

impl<S> PrefixedStream<S> {
    fn new(prefix: Vec<u8>, inner: S) -> Self {
        Self {
            prefix,
            pos: 0,
            inner,
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for PrefixedStream<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if this.pos < this.prefix.len() {
            let avail = &this.prefix[this.pos..];
            let to_copy = avail.len().min(buf.remaining());
            buf.put_slice(&avail[..to_copy]);
            this.pos += to_copy;
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut this.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for PrefixedStream<S> {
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

async fn read_http_head<S: AsyncRead + Unpin>(stream: &mut S) -> io::Result<Vec<u8>> {
    let mut buf = Vec::with_capacity(1024);
    let mut byte = [0u8; 1];
    while buf.len() < 65536 {
        let n = stream.read(&mut byte).await?;
        if n == 0 {
            break;
        }
        buf.push(byte[0]);
        if buf.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    Ok(buf)
}

type HeaderList = Vec<(String, String)>;

fn header_get<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

fn parse_request_head(head: &[u8]) -> io::Result<(String, String, HeaderList)> {
    let mut headers_arr = [httparse::EMPTY_HEADER; 128];
    let mut req = httparse::Request::new(&mut headers_arr);
    req.parse(head)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    let method = req
        .method
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing method"))?
        .to_string();
    let path = req
        .path
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing path"))?
        .to_string();
    let mut headers = Vec::new();
    for h in req.headers {
        if !h.name.is_empty() {
            headers.push((
                h.name.to_string(),
                String::from_utf8_lossy(h.value).trim().to_string(),
            ));
        }
    }
    Ok((method, path, headers))
}

fn parse_response_head(head: &[u8]) -> io::Result<(String, u16, HeaderList)> {
    let first_line = head
        .split(|&b| b == b'\r')
        .next()
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .unwrap_or_else(|| "HTTP/1.1 200 OK".to_string());
    let mut headers_arr = [httparse::EMPTY_HEADER; 128];
    let mut resp = httparse::Response::new(&mut headers_arr);
    resp.parse(head)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    let code = resp.code.unwrap_or(200);
    let mut headers = Vec::new();
    for h in resp.headers {
        if !h.name.is_empty() {
            headers.push((
                h.name.to_string(),
                String::from_utf8_lossy(h.value).trim().to_string(),
            ));
        }
    }
    Ok((first_line, code, headers))
}

async fn read_http_body<S: AsyncRead + Unpin>(
    stream: &mut S,
    headers: &[(String, String)],
    read_to_eof_if_unframed: bool,
) -> io::Result<Vec<u8>> {
    if header_get(headers, "transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"))
    {
        return read_chunked_body(stream).await;
    }
    if let Some(len_str) = header_get(headers, "content-length") {
        if let Ok(len) = len_str.trim().parse::<usize>() {
            let mut body = vec![0u8; len];
            stream.read_exact(&mut body).await?;
            return Ok(body);
        }
    }
    if read_to_eof_if_unframed {
        let mut body = Vec::new();
        let _ = stream.read_to_end(&mut body).await;
        return Ok(body);
    }
    Ok(Vec::new())
}

async fn read_chunked_body<S: AsyncRead + Unpin>(stream: &mut S) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let mut line = Vec::new();
        let mut b = [0u8; 1];
        while line.len() < 128 {
            if stream.read(&mut b).await? == 0 {
                return Ok(out);
            }
            line.push(b[0]);
            if line.ends_with(b"\r\n") {
                break;
            }
        }
        let line_str = String::from_utf8_lossy(&line);
        let size_hex = line_str.trim().split(';').next().unwrap_or("0");
        let size = usize::from_str_radix(size_hex, 16).unwrap_or(0);
        if size == 0 {
            let mut crlf = [0u8; 2];
            let _ = stream.read_exact(&mut crlf).await;
            break;
        }
        let mut chunk = vec![0u8; size];
        stream.read_exact(&mut chunk).await?;
        out.extend_from_slice(&chunk);
        let mut crlf = [0u8; 2];
        stream.read_exact(&mut crlf).await?;
    }
    Ok(out)
}

fn filter_accept_encoding(raw: &str) -> String {
    let kept: Vec<&str> = raw
        .split(',')
        .map(str::trim)
        .filter(|item| {
            let name = item.split(';').next().unwrap_or("").trim();
            matches!(
                name.to_ascii_lowercase().as_str(),
                "zstd" | "gzip" | "deflate" | "identity"
            )
        })
        .collect();
    if kept.is_empty() {
        "zstd, gzip, deflate".to_string()
    } else {
        kept.join(", ")
    }
}

fn maybe_decompress_http_body(headers: &[(String, String)], body: &[u8]) -> Vec<u8> {
    use std::io::Read;
    let enc = header_get(headers, "content-encoding")
        .map(|v| v.trim().to_ascii_lowercase())
        .unwrap_or_default();
    match enc.as_str() {
        "gzip" => {
            let mut dec = flate2::read::GzDecoder::new(body);
            let mut out = Vec::new();
            if dec.read_to_end(&mut out).is_ok() {
                return out;
            }
        }
        "deflate" => {
            let mut dec = flate2::read::ZlibDecoder::new(body);
            let mut out = Vec::new();
            if dec.read_to_end(&mut out).is_ok() {
                return out;
            }
        }
        "zstd" => {
            if let Ok(out) = zstd::stream::decode_all(body) {
                return out;
            }
        }
        _ => {}
    }
    body.to_vec()
}

fn split_host_port(target: &str, default_port: u16) -> (String, u16) {
    if let Some((h, p)) = target.rsplit_once(':') {
        if let Ok(port) = p.parse::<u16>() {
            return (h.to_string(), port);
        }
    }
    (target.to_string(), default_port)
}

async fn write_synthetic_response<S: AsyncWrite + Unpin>(
    stream: &mut S,
    resp: &SyntheticResponse,
) -> io::Result<()> {
    let reason = match resp.status {
        200 => "OK",
        204 => "No Content",
        405 => "Method Not Allowed",
        _ => "OK",
    };
    let head = format!(
        "HTTP/1.1 {} {reason}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        resp.status,
        resp.content_type,
        resp.body.len()
    );
    stream.write_all(head.as_bytes()).await?;
    if !resp.body.is_empty() {
        stream.write_all(&resp.body).await?;
    }
    stream.flush().await?;
    let _ = stream.shutdown().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn decompresses_gzip_deflate_and_zstd_http_bodies() {
        let plain = br#"[{"id":"1","content":"hello"}]"#;

        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(plain).unwrap();
        let gz_bytes = gz.finish().unwrap();
        assert_eq!(
            maybe_decompress_http_body(&[("Content-Encoding".into(), "gzip".into())], &gz_bytes),
            plain
        );

        let mut def = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        def.write_all(plain).unwrap();
        let def_bytes = def.finish().unwrap();
        assert_eq!(
            maybe_decompress_http_body(
                &[("content-encoding".into(), "deflate".into())],
                &def_bytes
            ),
            plain
        );

        let zstd_bytes = zstd::stream::encode_all(&plain[..], 1).unwrap();
        assert_eq!(
            maybe_decompress_http_body(&[("Content-Encoding".into(), "zstd".into())], &zstd_bytes),
            plain
        );
    }

    #[test]
    fn filters_brotli_from_accept_encoding_for_message_fetches() {
        assert_eq!(
            filter_accept_encoding("gzip, deflate, br, zstd"),
            "gzip, deflate, zstd"
        );
        assert_eq!(filter_accept_encoding("br"), "zstd, gzip, deflate");
    }
}
