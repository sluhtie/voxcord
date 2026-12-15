//! Interception traits shared between `voxcord-net` and `voxcord-js`.

use std::collections::HashMap;

use serde_json::Value;

use crate::notrack::SyntheticResponse;

/// Action returned by plugins/interceptors when observing a Gateway dispatch event.
#[derive(Debug, Clone)]
pub enum GatewayAction {
    /// Forward the original event unchanged.
    Pass,
    /// Drop the event so Phoenix never receives it.
    Drop,
    /// Keep the same event name (`t`) with modified payload (`d`).
    Modify(Value),
    /// Rewrite both event name (`t`) and payload (`d`) (e.g., `MESSAGE_DELETE` -> `MESSAGE_UPDATE`).
    ReplaceWith { event_name: String, data: Value },
}

/// Sanitized HTTP request view exposed to `http:intercept` plugins.
/// Never includes sensitive routes (`/auth`, `/billing`, `/mfa`) or raw auth tokens.
#[derive(Debug, Clone)]
pub struct InterceptedHttpRequest {
    pub method: String,
    pub host: String,
    pub path: String,
    pub headers: HashMap<String, String>,
    pub body: Option<String>,
}

/// Action returned by plugins/interceptors for an outgoing REST request.
#[derive(Debug, Clone)]
pub enum HttpAction {
    /// Forward the request upstream to Discord unchanged.
    Pass,
    /// Forward the request upstream with a modified request body.
    ModifyBody(Vec<u8>),
    /// Short-circuit the request locally with a synthetic HTTP response.
    Respond(SyntheticResponse),
}

/// Synchronous interception hook plugged into `voxcord-net`.
pub trait NetInterceptor: Send + Sync {
    /// Called for each incoming Discord Gateway dispatch event (`op == 0`).
    fn on_gateway_dispatch(&self, _event_name: &str, _data: &Value) -> GatewayAction {
        GatewayAction::Pass
    }

    /// Called for each non-sensitive, non-`NoTrack` outgoing Discord REST request.
    fn on_http_request(&self, _req: &InterceptedHttpRequest) -> HttpAction {
        HttpAction::Pass
    }
}

/// No-op interceptor used when running proxy-only without plugins.
#[derive(Debug, Default)]
pub struct NoopInterceptor;

impl NetInterceptor for NoopInterceptor {}
