//! Voxcord Layer 1: Local TLS Proxy, `NoTrack` Privacy Blocker, and Gateway Wire Codecs.

pub mod ca;
pub mod codec;
pub mod interceptor;
pub mod notrack;
pub mod proxy;

pub use ca::{CaError, LocalCa};
pub use codec::{
    decode_payload, encode_payload, etf_decode, etf_encode, CodecError, GatewayCompression,
    GatewayEncoding, StreamCompressor, StreamDecompressor,
};
pub use interceptor::{
    GatewayAction, HttpAction, InterceptedHttpRequest, NetInterceptor, NoopInterceptor,
};
pub use notrack::{
    check_notrack, is_immutable_sensitive_route, redact_headers, redact_log_text,
    should_intercept_host, NoTrackConfig, SyntheticResponse,
};
pub use proxy::{
    start_proxy, ProxyConfig, ProxyError, ProxyMetrics, RunningProxy, UpstreamOverride,
};
