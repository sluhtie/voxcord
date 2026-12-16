//! Dedicated QuickJS worker runtime with capability enforcement, 25ms watchdog,
//! automatic circuit breaker, and `voxcord_net::NetInterceptor` integration.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rquickjs::{Context, Ctx, Function, Runtime};
use serde::Serialize;
use serde_json::{json, Value};
use thiserror::Error;

use voxcord_net::{
    redact_log_text, GatewayAction, HttpAction, InterceptedHttpRequest, NetInterceptor,
    SyntheticResponse,
};
use voxcord_state::StateMirror;

use crate::manifest::{Capability, PluginPackage};

/// Default heap limit per QuickJS runtime (`32 MiB`).
pub const DEFAULT_MEMORY_LIMIT_BYTES: usize = 32 * 1024 * 1024;
/// Default per-event synchronous interception budget (`25 ms`).
pub const DEFAULT_EVENT_TIMEOUT: Duration = Duration::from_millis(25);
/// Number of faults within `CIRCUIT_BREAKER_WINDOW` before a plugin is paused.
pub const CIRCUIT_BREAKER_MAX_FAULTS: usize = 5;
/// Sliding window for the circuit breaker (`60 s`).
pub const CIRCUIT_BREAKER_WINDOW: Duration = Duration::from_secs(60);

#[derive(Debug, Error)]
pub enum RuntimeError {
    #[error("quickjs error: {0}")]
    QuickJs(String),
    #[error("plugin worker channel closed")]
    WorkerClosed,
    #[error("plugin '{0}' failed to load: {1}")]
    PluginLoad(String, String),
}

/// Configuration for [`PluginRuntime`].
#[derive(Debug, Clone)]
pub struct RuntimeConfig {
    pub memory_limit_bytes: usize,
    pub event_timeout: Duration,
    pub startup_timeout: Duration,
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            memory_limit_bytes: DEFAULT_MEMORY_LIMIT_BYTES,
            event_timeout: DEFAULT_EVENT_TIMEOUT,
            startup_timeout: Duration::from_millis(250),
        }
    }
}

/// Snapshot status of a loaded plugin.
#[derive(Debug, Clone, Serialize)]
pub struct PluginStatus {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub enabled: bool,
    pub paused: bool,
    pub fault_count: usize,
    pub capabilities: Vec<Capability>,
}

enum WorkerCmd {
    LoadPlugin {
        pkg: Box<PluginPackage>,
        settings_overrides: HashMap<String, Value>,
        /// `false` registers the plugin without running any of its code (it starts on first enable).
        start: bool,
        reply: Sender<Result<(), RuntimeError>>,
    },
    SetPluginEnabled {
        plugin_id: String,
        enabled: bool,
        reply: Sender<Result<bool, RuntimeError>>,
    },
    GatewayDispatch {
        event_name: String,
        data: Value,
        reply: Sender<GatewayAction>,
    },
    HttpRequest {
        req: InterceptedHttpRequest,
        reply: Sender<HttpAction>,
    },
    ListPlugins {
        reply: Sender<Vec<PluginStatus>>,
    },
    Shutdown,
}

/// Shared deadline checked by QuickJS's `interrupt_handler`.
#[derive(Clone)]
struct Watchdog {
    active: Arc<AtomicBool>,
    deadline_nanos: Arc<AtomicU64>,
    epoch: Arc<Instant>,
}

impl Watchdog {
    fn new() -> Self {
        Self {
            active: Arc::new(AtomicBool::new(false)),
            deadline_nanos: Arc::new(AtomicU64::new(0)),
            epoch: Arc::new(Instant::now()),
        }
    }

    fn arm(&self, budget: Duration) {
        let now_ns = self.epoch.elapsed().as_nanos() as u64;
        let deadline = now_ns.saturating_add(budget.as_nanos() as u64);
        self.deadline_nanos.store(deadline, Ordering::Relaxed);
        self.active.store(true, Ordering::Release);
    }

    fn disarm(&self) {
        self.active.store(false, Ordering::Release);
    }

    fn is_expired(&self) -> bool {
        if !self.active.load(Ordering::Acquire) {
            return false;
        }
        let now_ns = self.epoch.elapsed().as_nanos() as u64;
        now_ns >= self.deadline_nanos.load(Ordering::Relaxed)
    }
}

struct LoadedPluginMeta {
    id: String,
    name: String,
    version: String,
    description: String,
    capabilities: Vec<Capability>,
    subscribed_gateway_events: HashSet<String>,
    has_http_hooks: bool,
    enabled: bool,
    paused: bool,
    faults: VecDeque<Instant>,
    /// Whether the plugin's `start()` has run. A plugin registered disabled has not run any code yet.
    started: bool,
    /// Package + settings of a not-yet-started plugin, consumed on first enable.
    pending: Option<(Box<PluginPackage>, HashMap<String, Value>)>,
}

impl LoadedPluginMeta {
    fn record_fault(&mut self) {
        let now = Instant::now();
        self.faults.push_back(now);
        while let Some(&front) = self.faults.front() {
            if now.duration_since(front) > CIRCUIT_BREAKER_WINDOW {
                self.faults.pop_front();
            } else {
                break;
            }
        }
        if self.faults.len() >= CIRCUIT_BREAKER_MAX_FAULTS && !self.paused {
            self.paused = true;
            tracing::warn!(
                plugin = %self.id,
                faults = self.faults.len(),
                "plugin circuit breaker tripped; plugin paused"
            );
        }
    }
}

/// Thread-safe handle to the sandboxed QuickJS plugin worker.
#[derive(Clone)]
pub struct PluginRuntime {
    tx: Arc<Mutex<Sender<WorkerCmd>>>,
}

impl PluginRuntime {
    /// Spawns a dedicated QuickJS worker thread bound to `state`.
    pub fn spawn(state: StateMirror, config: RuntimeConfig) -> Result<Self, RuntimeError> {
        let (tx, rx) = mpsc::channel::<WorkerCmd>();
        let (init_tx, init_rx) = mpsc::channel::<Result<(), RuntimeError>>();

        thread::Builder::new()
            .name("voxcord-js-worker".to_string())
            .spawn(move || {
                run_worker(state, config, rx, init_tx);
            })
            .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;

        init_rx.recv().map_err(|_| RuntimeError::WorkerClosed)??;

        Ok(Self {
            tx: Arc::new(Mutex::new(tx)),
        })
    }

    /// Loads and starts a plugin package inside the QuickJS sandbox.
    pub fn load_plugin(
        &self,
        pkg: PluginPackage,
        settings_overrides: HashMap<String, Value>,
    ) -> Result<(), RuntimeError> {
        self.send_load(pkg, settings_overrides, true)
    }

    /// Registers a plugin as disabled WITHOUT running any of its code. It is listed like any other
    /// plugin and is only started (its `start()` executed) the first time it gets enabled.
    pub fn register_disabled_plugin(
        &self,
        pkg: PluginPackage,
        settings_overrides: HashMap<String, Value>,
    ) -> Result<(), RuntimeError> {
        self.send_load(pkg, settings_overrides, false)
    }

    fn send_load(
        &self,
        pkg: PluginPackage,
        settings_overrides: HashMap<String, Value>,
        start: bool,
    ) -> Result<(), RuntimeError> {
        let (reply, rx) = mpsc::channel();
        self.tx
            .lock()
            .expect("worker tx lock")
            .send(WorkerCmd::LoadPlugin {
                pkg: Box::new(pkg),
                settings_overrides,
                start,
                reply,
            })
            .map_err(|_| RuntimeError::WorkerClosed)?;
        rx.recv().map_err(|_| RuntimeError::WorkerClosed)?
    }

    /// Enables or disables a loaded plugin at runtime (returns `false` if unknown ID or if a
    /// never-started plugin failed to start).
    pub fn set_plugin_enabled(&self, plugin_id: &str, enabled: bool) -> bool {
        matches!(self.try_set_plugin_enabled(plugin_id, enabled), Ok(true))
    }

    /// Like [`Self::set_plugin_enabled`], but reports a start failure of a never-started plugin
    /// as an error. `Ok(false)` means the plugin ID is unknown.
    pub fn try_set_plugin_enabled(
        &self,
        plugin_id: &str,
        enabled: bool,
    ) -> Result<bool, RuntimeError> {
        let (reply, rx) = mpsc::channel();
        self.tx
            .lock()
            .expect("worker tx lock")
            .send(WorkerCmd::SetPluginEnabled {
                plugin_id: plugin_id.to_string(),
                enabled,
                reply,
            })
            .map_err(|_| RuntimeError::WorkerClosed)?;
        rx.recv().map_err(|_| RuntimeError::WorkerClosed)?
    }

    /// Lists all loaded plugins and their current circuit-breaker status.
    pub fn list_plugins(&self) -> Vec<PluginStatus> {
        let (reply, rx) = mpsc::channel();
        if self
            .tx
            .lock()
            .expect("worker tx lock")
            .send(WorkerCmd::ListPlugins { reply })
            .is_err()
        {
            return Vec::new();
        }
        rx.recv().unwrap_or_default()
    }

    /// Gracefully stops the QuickJS worker thread.
    pub fn shutdown(&self) {
        let _ = self
            .tx
            .lock()
            .expect("worker tx lock")
            .send(WorkerCmd::Shutdown);
    }
}

impl NetInterceptor for PluginRuntime {
    fn on_gateway_dispatch(&self, event_name: &str, data: &Value) -> GatewayAction {
        let (reply, rx) = mpsc::channel();
        if self
            .tx
            .lock()
            .expect("worker tx lock")
            .send(WorkerCmd::GatewayDispatch {
                event_name: event_name.to_string(),
                data: data.clone(),
                reply,
            })
            .is_err()
        {
            return GatewayAction::Pass;
        }
        rx.recv().unwrap_or(GatewayAction::Pass)
    }

    fn on_http_request(&self, req: &InterceptedHttpRequest) -> HttpAction {
        let (reply, rx) = mpsc::channel();
        if self
            .tx
            .lock()
            .expect("worker tx lock")
            .send(WorkerCmd::HttpRequest {
                req: req.clone(),
                reply,
            })
            .is_err()
        {
            return HttpAction::Pass;
        }
        rx.recv().unwrap_or(HttpAction::Pass)
    }
}

/// Core JS harness installed once inside the QuickJS context.
/// Disables `eval` / `Function` construction and implements `definePlugin`, capability
/// checks (`PermissionError`), settings, state queries, and route matching.
const HARNESS_JS: &str = r#"
(function () {
    "use strict";

    class PermissionError extends Error {
        constructor(cap, pluginId) {
            super(`Plugin '${pluginId}' lacks required capability '${cap}'`);
            this.name = "PermissionError";
        }
    }
    globalThis.PermissionError = PermissionError;

    // Disable dynamic code generation for sandboxing
    Object.defineProperty(globalThis, "eval", {
        value: function () {
            throw new Error("eval() is disabled in Voxcord plugins");
        },
        writable: false,
        configurable: false,
    });
    const FnProto = Object.getPrototypeOf(function () {});
    if (FnProto && FnProto.constructor) {
        Object.defineProperty(FnProto, "constructor", {
            value: function () {
                throw new Error("Function constructor is disabled in Voxcord plugins");
            },
            writable: false,
            configurable: false,
        });
    }

    globalThis.definePlugin = function definePlugin(def) {
        return def;
    };

    const registry = {
        plugins: Object.create(null),
        gatewayHooks: [], // { pluginId, eventName, handler, canModify }
        httpHooks: [],    // { pluginId, method, pattern, handler }
    };

    function matchRoute(pattern, actualPath) {
        let clean = actualPath.split("?")[0];
        if (!pattern.startsWith("/api")) {
            clean = clean.replace(/^\/api(?:\/v\d+)?(?=\/)/, "");
        }
        const pSegs = pattern.split("/").filter(Boolean);
        const aSegs = clean.split("/").filter(Boolean);
        if (pSegs.length !== aSegs.length) return false;
        for (let i = 0; i < pSegs.length; i++) {
            const p = pSegs[i];
            const a = aSegs[i];
            if (p === "*" || p.startsWith(":")) continue;
            if (p.includes("*")) {
                const escaped = p.replace(/[.+?^${}()|[\]\\]/g, "\\$&").replace(/\*/g, ".*");
                if (!new RegExp("^" + escaped + "$").test(a)) return false;
            } else if (p !== a) {
                return false;
            }
        }
        return true;
    }

    function requireCap(caps, cap, pluginId) {
        if (!caps.has(cap)) {
            throw new PermissionError(cap, pluginId);
        }
    }

    globalThis.__voxcord_register = function (pluginId, capsJson, settingsJson, def) {
        const caps = new Set(JSON.parse(capsJson));
        const overrides = JSON.parse(settingsJson);
        const settingsSchema = (def && def.settings) ? def.settings : {};

        const ctx = {
            pluginId,
            settings: {
                get(key) {
                    if (Object.prototype.hasOwnProperty.call(overrides, key)) {
                        return overrides[key];
                    }
                    if (settingsSchema[key] && Object.prototype.hasOwnProperty.call(settingsSchema[key], "default")) {
                        return settingsSchema[key].default;
                    }
                    return undefined;
                },
            },
            logger: {
                info(msg) { __host_log(pluginId, "info", String(msg)); },
                warn(msg) { __host_log(pluginId, "warn", String(msg)); },
                error(msg) { __host_log(pluginId, "error", String(msg)); },
            },
            storage: {
                get(key) {
                    requireCap(caps, "storage", pluginId);
                    const raw = __host_storage_get(pluginId, String(key));
                    return raw ? JSON.parse(raw) : null;
                },
                set(key, value) {
                    requireCap(caps, "storage", pluginId);
                    const ok = __host_storage_set(pluginId, String(key), JSON.stringify(value));
                    if (!ok) throw new Error("Plugin storage quota exceeded (10 MiB)");
                },
                delete(key) {
                    requireCap(caps, "storage", pluginId);
                    __host_storage_delete(pluginId, String(key));
                },
            },
            state: {
                messages: {
                    get(channelId, messageId) {
                        requireCap(caps, "state:messages", pluginId);
                        const raw = __host_state_get_message(String(channelId), String(messageId));
                        return raw ? JSON.parse(raw) : null;
                    },
                },
                users: {
                    get(userId) {
                        requireCap(caps, "state:users", pluginId);
                        const raw = __host_state_get_user(String(userId));
                        return raw ? JSON.parse(raw) : null;
                    },
                },
                guilds: {
                    get(guildId) {
                        requireCap(caps, "state:guilds", pluginId);
                        const raw = __host_state_get_guild(String(guildId));
                        return raw ? JSON.parse(raw) : null;
                    },
                },
            },
            gateway: {
                intercept(eventName, handler) {
                    requireCap(caps, "gateway:read", pluginId);
                    registry.gatewayHooks.push({
                        pluginId,
                        eventName: String(eventName),
                        handler,
                        canModify: caps.has("gateway:modify"),
                    });
                },
            },
            http: {
                intercept(method, pattern, handler) {
                    requireCap(caps, "http:intercept", pluginId);
                    registry.httpHooks.push({
                        pluginId,
                        method: String(method).toUpperCase(),
                        pattern: String(pattern),
                        handler,
                    });
                },
            },
        };

        registry.plugins[pluginId] = { def, ctx, caps };
        if (def && typeof def.start === "function") {
            def.start(ctx);
        }
        const events = registry.gatewayHooks
            .filter(h => h.pluginId === pluginId)
            .map(h => h.eventName);
        const hasHttp = registry.httpHooks.some(h => h.pluginId === pluginId);
        return JSON.stringify({ events, hasHttp });
    };

    globalThis.__voxcord_dispatch_gateway = function (pluginId, eventName, dataJson) {
        let currentEvent = eventName;
        let currentData = JSON.parse(dataJson);
        let outcome = { kind: "pass" };

        for (const hook of registry.gatewayHooks) {
            if (hook.pluginId !== pluginId) continue;
            if (hook.eventName !== "*" && hook.eventName !== currentEvent) continue;

            const action = {
                drop() {
                    if (!hook.canModify) throw new PermissionError("gateway:modify", pluginId);
                    outcome = { kind: "drop" };
                },
                modify(newData) {
                    if (!hook.canModify) throw new PermissionError("gateway:modify", pluginId);
                    currentData = newData;
                    outcome = { kind: "modify", data: newData };
                },
                replaceWith(newEventName, newData) {
                    if (!hook.canModify) throw new PermissionError("gateway:modify", pluginId);
                    currentEvent = String(newEventName);
                    currentData = newData;
                    outcome = { kind: "replace", eventName: currentEvent, data: newData };
                },
            };

            hook.handler(currentData, action);
            if (outcome.kind === "drop") break;
        }
        return JSON.stringify(outcome);
    };

    globalThis.__voxcord_dispatch_http = function (pluginId, reqJson) {
        const req = JSON.parse(reqJson);
        let outcome = { kind: "pass" };

        for (const hook of registry.httpHooks) {
            if (hook.pluginId !== pluginId) continue;
            if (hook.method !== "*" && hook.method !== req.method.toUpperCase()) continue;
            if (!matchRoute(hook.pattern, req.path)) continue;

            const action = {
                respond(status, body, contentType) {
                    outcome = {
                        kind: "respond",
                        status: Number(status) || 200,
                        body: body === undefined || body === null ? "" : String(body),
                        contentType: contentType ? String(contentType) : "application/json",
                    };
                },
                drop() {
                    outcome = {
                        kind: "respond",
                        status: 204,
                        body: "",
                        contentType: "text/plain",
                    };
                },
                modifyBody(newBody) {
                    const serialized = typeof newBody === "string" ? newBody : JSON.stringify(newBody);
                    req.body = serialized;
                    outcome = {
                        kind: "modifyBody",
                        body: serialized,
                    };
                },
            };

            hook.handler(req, action);
            if (outcome.kind === "respond") break;
        }
        return JSON.stringify(outcome);
    };
})();
"#;

fn run_worker(
    state: StateMirror,
    config: RuntimeConfig,
    rx: mpsc::Receiver<WorkerCmd>,
    init_tx: Sender<Result<(), RuntimeError>>,
) {
    let rt = match Runtime::new() {
        Ok(r) => r,
        Err(e) => {
            let _ = init_tx.send(Err(RuntimeError::QuickJs(e.to_string())));
            return;
        }
    };
    rt.set_memory_limit(config.memory_limit_bytes);
    rt.set_max_stack_size(512 * 1024);

    let watchdog = Watchdog::new();
    let wd_clone = watchdog.clone();
    rt.set_interrupt_handler(Some(Box::new(move || wd_clone.is_expired())));

    let ctx = match Context::full(&rt) {
        Ok(c) => c,
        Err(e) => {
            let _ = init_tx.send(Err(RuntimeError::QuickJs(e.to_string())));
            return;
        }
    };

    // Bind host bridge functions and install sandbox harness
    let init_res = ctx.with(|js| -> Result<(), RuntimeError> {
        install_host_bindings(&js, state.clone())?;
        js.eval::<(), _>(HARNESS_JS)
            .map_err(|e| RuntimeError::QuickJs(format_js_error(&js, e)))?;
        Ok(())
    });

    if let Err(err) = init_res {
        let _ = init_tx.send(Err(err));
        return;
    }
    let _ = init_tx.send(Ok(()));

    let mut plugins: Vec<LoadedPluginMeta> = Vec::new();

    while let Ok(cmd) = rx.recv() {
        match cmd {
            WorkerCmd::Shutdown => break,
            WorkerCmd::ListPlugins { reply } => {
                let list = plugins
                    .iter()
                    .map(|p| PluginStatus {
                        id: p.id.clone(),
                        name: p.name.clone(),
                        version: p.version.clone(),
                        description: p.description.clone(),
                        enabled: p.enabled,
                        paused: p.paused,
                        fault_count: p.faults.len(),
                        capabilities: p.capabilities.clone(),
                    })
                    .collect();
                let _ = reply.send(list);
            }
            WorkerCmd::SetPluginEnabled {
                plugin_id,
                enabled,
                reply,
            } => {
                let mut out = Ok(false);
                if let Some(p) = plugins.iter_mut().find(|p| p.id == plugin_id) {
                    out = Ok(true);
                    // First enable of a plugin that was registered disabled: run its start() now.
                    if enabled && !p.started {
                        if let Some((pkg, overrides)) = p.pending.take() {
                            match load_plugin_in_ctx(
                                &ctx,
                                &watchdog,
                                config.startup_timeout,
                                &pkg,
                                &overrides,
                            ) {
                                Ok((events, has_http_hooks)) => {
                                    p.subscribed_gateway_events = events;
                                    p.has_http_hooks = has_http_hooks;
                                    p.started = true;
                                }
                                Err(e) => {
                                    tracing::warn!(plugin = %p.id, error = %e, "failed to start plugin on enable");
                                    // Keep it registered (and disabled) so a later retry is possible.
                                    p.pending = Some((pkg, overrides));
                                    out = Err(e);
                                }
                            }
                        }
                    }
                    if out.is_ok() {
                        p.enabled = enabled;
                        if enabled {
                            p.paused = false;
                            p.faults.clear();
                        }
                    }
                }
                let _ = reply.send(out);
            }
            WorkerCmd::LoadPlugin {
                pkg,
                settings_overrides,
                start: false,
                reply,
            } => {
                // Registered disabled: list it, but run none of its code until it is enabled.
                plugins.push(LoadedPluginMeta {
                    id: pkg.manifest.id.clone(),
                    name: pkg.manifest.name.clone(),
                    version: pkg.manifest.version.clone(),
                    description: pkg.manifest.description.clone(),
                    capabilities: pkg.manifest.capabilities.iter().cloned().collect(),
                    subscribed_gateway_events: HashSet::new(),
                    has_http_hooks: false,
                    enabled: false,
                    paused: false,
                    faults: VecDeque::new(),
                    started: false,
                    pending: Some((pkg, settings_overrides)),
                });
                let _ = reply.send(Ok(()));
            }
            WorkerCmd::LoadPlugin {
                pkg,
                settings_overrides,
                start: true,
                reply,
            } => {
                let res = load_plugin_in_ctx(
                    &ctx,
                    &watchdog,
                    config.startup_timeout,
                    &pkg,
                    &settings_overrides,
                );
                let out = match res {
                    Ok((events, has_http_hooks)) => {
                        let caps: Vec<Capability> =
                            pkg.manifest.capabilities.iter().cloned().collect();
                        plugins.push(LoadedPluginMeta {
                            id: pkg.manifest.id.clone(),
                            name: pkg.manifest.name.clone(),
                            version: pkg.manifest.version.clone(),
                            description: pkg.manifest.description.clone(),
                            capabilities: caps,
                            subscribed_gateway_events: events,
                            has_http_hooks,
                            enabled: true,
                            paused: false,
                            faults: VecDeque::new(),
                            started: true,
                            pending: None,
                        });
                        Ok(())
                    }
                    Err(e) => Err(e),
                };
                let _ = reply.send(out);
            }
            WorkerCmd::GatewayDispatch {
                event_name,
                data,
                reply,
            } => {
                let action = dispatch_gateway_to_plugins(
                    &ctx,
                    &watchdog,
                    config.event_timeout,
                    &mut plugins,
                    &event_name,
                    data,
                );
                let _ = reply.send(action);
            }
            WorkerCmd::HttpRequest { req, reply } => {
                let action = dispatch_http_to_plugins(
                    &ctx,
                    &watchdog,
                    config.event_timeout,
                    &mut plugins,
                    &req,
                );
                let _ = reply.send(action);
            }
        }
    }
}

fn install_host_bindings(js: &Ctx<'_>, state: StateMirror) -> Result<(), RuntimeError> {
    let globals = js.globals();

    let log_fn = Function::new(
        js.clone(),
        |plugin_id: String, level: String, msg: String| {
            let safe_msg = redact_log_text(&msg);
            match level.as_str() {
                "error" => tracing::error!(plugin = %plugin_id, "{safe_msg}"),
                "warn" => tracing::warn!(plugin = %plugin_id, "{safe_msg}"),
                _ => tracing::info!(plugin = %plugin_id, "{safe_msg}"),
            }
        },
    )
    .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
    globals
        .set("__host_log", log_fn)
        .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;

    let state_msg = state.clone();
    let get_msg_fn = Function::new(js.clone(), move |channel_id: String, message_id: String| {
        state_msg
            .get_message(&channel_id, &message_id)
            .and_then(|m| serde_json::to_string(&m.raw).ok())
            .unwrap_or_default()
    })
    .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
    globals
        .set("__host_state_get_message", get_msg_fn)
        .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;

    let state_user = state.clone();
    let get_user_fn = Function::new(js.clone(), move |user_id: String| {
        state_user
            .get_user(&user_id)
            .and_then(|u| serde_json::to_string(&u).ok())
            .unwrap_or_default()
    })
    .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
    globals
        .set("__host_state_get_user", get_user_fn)
        .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;

    let get_guild_fn = Function::new(js.clone(), move |guild_id: String| {
        state
            .get_guild(&guild_id)
            .and_then(|g| serde_json::to_string(&g).ok())
            .unwrap_or_default()
    })
    .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
    globals
        .set("__host_state_get_guild", get_guild_fn)
        .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;

    // Per-plugin isolated KV storage with 10 MiB quota
    const MAX_PLUGIN_STORAGE_BYTES: usize = 10 * 1024 * 1024;
    let kv: Arc<Mutex<HashMap<String, HashMap<String, String>>>> =
        Arc::new(Mutex::new(HashMap::new()));

    let kv_get = kv.clone();
    globals
        .set(
            "__host_storage_get",
            Function::new(js.clone(), move |plugin_id: String, key: String| {
                kv_get
                    .lock()
                    .expect("kv lock")
                    .get(&plugin_id)
                    .and_then(|m| m.get(&key))
                    .cloned()
                    .unwrap_or_default()
            })
            .map_err(|e| RuntimeError::QuickJs(e.to_string()))?,
        )
        .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;

    let kv_set = kv.clone();
    globals
        .set(
            "__host_storage_set",
            Function::new(
                js.clone(),
                move |plugin_id: String, key: String, val: String| -> bool {
                    let mut guard = kv_set.lock().expect("kv lock");
                    let store = guard.entry(plugin_id).or_default();
                    let current_bytes: usize = store
                        .iter()
                        .filter(|(k, _)| *k != &key)
                        .map(|(k, v)| k.len() + v.len())
                        .sum();
                    if current_bytes + key.len() + val.len() > MAX_PLUGIN_STORAGE_BYTES {
                        return false;
                    }
                    store.insert(key, val);
                    true
                },
            )
            .map_err(|e| RuntimeError::QuickJs(e.to_string()))?,
        )
        .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;

    globals
        .set(
            "__host_storage_delete",
            Function::new(js.clone(), move |plugin_id: String, key: String| {
                if let Some(store) = kv.lock().expect("kv lock").get_mut(&plugin_id) {
                    store.remove(&key);
                }
            })
            .map_err(|e| RuntimeError::QuickJs(e.to_string()))?,
        )
        .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;

    Ok(())
}

/// Normalizes ESM `export default ...` plugin files into an evaluable expression.
fn wrap_plugin_source(source: &str) -> String {
    let trimmed = source.trim();
    if let Some(idx) = trimmed.find("export default") {
        let before = &trimmed[..idx];
        let after = trimmed[idx + "export default".len()..].trim();
        return format!("(function() {{\n\"use strict\";\n{before}\nreturn {after}\n}})()");
    }
    format!("(function() {{\n\"use strict\";\nconst module = {{ exports: {{}} }};\nconst exports = module.exports;\n{trimmed}\nreturn module.exports.default ?? module.exports;\n}})()")
}

fn load_plugin_in_ctx(
    ctx: &Context,
    watchdog: &Watchdog,
    budget: Duration,
    pkg: &PluginPackage,
    settings_overrides: &HashMap<String, Value>,
) -> Result<(HashSet<String>, bool), RuntimeError> {
    let wrapped = wrap_plugin_source(&pkg.source);
    let caps_json = serde_json::to_string(&pkg.manifest.capabilities)
        .map_err(|e| RuntimeError::PluginLoad(pkg.manifest.id.clone(), e.to_string()))?;
    let settings_json = serde_json::to_string(settings_overrides)
        .map_err(|e| RuntimeError::PluginLoad(pkg.manifest.id.clone(), e.to_string()))?;

    watchdog.arm(budget);
    let res = ctx.with(|js| -> Result<(HashSet<String>, bool), RuntimeError> {
        let def: rquickjs::Value = js.eval(wrapped).map_err(|e| {
            RuntimeError::PluginLoad(pkg.manifest.id.clone(), format_js_error(&js, e))
        })?;
        let register: Function = js
            .globals()
            .get("__voxcord_register")
            .map_err(|e| RuntimeError::QuickJs(e.to_string()))?;
        let meta_str: String = register
            .call((pkg.manifest.id.clone(), caps_json, settings_json, def))
            .map_err(|e| {
                RuntimeError::PluginLoad(pkg.manifest.id.clone(), format_js_error(&js, e))
            })?;
        let parsed: Value = serde_json::from_str(&meta_str).unwrap_or(Value::Null);
        let events: HashSet<String> = parsed
            .get("events")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let has_http = parsed
            .get("hasHttp")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        Ok((events, has_http))
    });
    watchdog.disarm();
    res
}

fn dispatch_gateway_to_plugins(
    ctx: &Context,
    watchdog: &Watchdog,
    budget: Duration,
    plugins: &mut [LoadedPluginMeta],
    event_name: &str,
    initial_data: Value,
) -> GatewayAction {
    let mut current_event = event_name.to_string();
    let mut current_data = initial_data;
    let mut changed = false;

    for plugin in plugins.iter_mut() {
        if !plugin.enabled || plugin.paused {
            continue;
        }
        // Fast-path: skip JSON serialization & QuickJS call when plugin didn't subscribe!
        if !plugin.subscribed_gateway_events.contains(&current_event)
            && !plugin.subscribed_gateway_events.contains("*")
        {
            continue;
        }
        let Ok(data_json) = serde_json::to_string(&current_data) else {
            return GatewayAction::Pass;
        };

        watchdog.arm(budget);
        let call_res = ctx.with(|js| -> Result<String, String> {
            let func: Function = js
                .globals()
                .get("__voxcord_dispatch_gateway")
                .map_err(|e| e.to_string())?;
            func.call::<_, String>((plugin.id.clone(), current_event.clone(), data_json))
                .map_err(|e| format_js_error(&js, e))
        });
        let timed_out = watchdog.is_expired();
        watchdog.disarm();

        match call_res {
            Ok(outcome_str) => {
                if let Ok(outcome) = serde_json::from_str::<Value>(&outcome_str) {
                    match outcome.get("kind").and_then(Value::as_str) {
                        Some("drop") => return GatewayAction::Drop,
                        Some("modify") => {
                            if let Some(d) = outcome.get("data").cloned() {
                                current_data = d;
                                changed = true;
                            }
                        }
                        Some("replace") => {
                            if let (Some(name), Some(d)) = (
                                outcome.get("eventName").and_then(Value::as_str),
                                outcome.get("data").cloned(),
                            ) {
                                current_event = name.to_string();
                                current_data = d;
                                changed = true;
                            }
                        }
                        _ => {}
                    }
                }
            }
            Err(err) => {
                plugin.record_fault();
                tracing::warn!(
                    plugin = %plugin.id,
                    event = %current_event,
                    timed_out,
                    error = %redact_log_text(&err),
                    "plugin.fault during gateway dispatch; passing event through"
                );
            }
        }
    }

    if !changed {
        GatewayAction::Pass
    } else if current_event != event_name {
        GatewayAction::ReplaceWith {
            event_name: current_event,
            data: current_data,
        }
    } else {
        GatewayAction::Modify(current_data)
    }
}

fn dispatch_http_to_plugins(
    ctx: &Context,
    watchdog: &Watchdog,
    budget: Duration,
    plugins: &mut [LoadedPluginMeta],
    req: &InterceptedHttpRequest,
) -> HttpAction {
    if !plugins
        .iter()
        .any(|p| p.enabled && !p.paused && p.has_http_hooks)
    {
        return HttpAction::Pass;
    }
    let mut current_body = req.body.clone();
    let mut body_modified = false;

    for plugin in plugins.iter_mut() {
        if !plugin.enabled || plugin.paused || !plugin.has_http_hooks {
            continue;
        }
        let req_json = json!({
            "method": req.method,
            "host": req.host,
            "path": req.path,
            "headers": req.headers,
            "body": current_body,
        })
        .to_string();

        watchdog.arm(budget);
        let call_res = ctx.with(|js| -> Result<String, String> {
            let func: Function = js
                .globals()
                .get("__voxcord_dispatch_http")
                .map_err(|e| e.to_string())?;
            func.call::<_, String>((plugin.id.clone(), req_json))
                .map_err(|e| format_js_error(&js, e))
        });
        let timed_out = watchdog.is_expired();
        watchdog.disarm();

        match call_res {
            Ok(outcome_str) => {
                if let Ok(outcome) = serde_json::from_str::<Value>(&outcome_str) {
                    match outcome.get("kind").and_then(Value::as_str) {
                        Some("respond") => {
                            let status =
                                outcome.get("status").and_then(Value::as_u64).unwrap_or(204) as u16;
                            let body = outcome
                                .get("body")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .as_bytes()
                                .to_vec();
                            let content_type =
                                match outcome.get("contentType").and_then(Value::as_str) {
                                    Some("text/plain") => "text/plain",
                                    _ => "application/json",
                                };
                            return HttpAction::Respond(SyntheticResponse {
                                status,
                                content_type,
                                body,
                            });
                        }
                        Some("modifyBody") => {
                            if let Some(new_body) = outcome.get("body").and_then(Value::as_str) {
                                current_body = Some(new_body.to_string());
                                body_modified = true;
                            }
                        }
                        _ => {}
                    }
                }
            }
            Err(err) => {
                plugin.record_fault();
                tracing::warn!(
                    plugin = %plugin.id,
                    path = %req.path,
                    timed_out,
                    error = %redact_log_text(&err),
                    "plugin.fault during http intercept; passing request through"
                );
            }
        }
    }

    if body_modified {
        HttpAction::ModifyBody(current_body.unwrap_or_default().into_bytes())
    } else {
        HttpAction::Pass
    }
}

fn format_js_error(js: &Ctx<'_>, err: rquickjs::Error) -> String {
    if matches!(err, rquickjs::Error::Exception) {
        let caught = js.catch();
        if let Some(exc) = caught.as_exception() {
            let name = exc
                .as_object()
                .get::<_, String>("name")
                .unwrap_or_else(|_| "Error".into());
            return format!(
                "{name}: {} {}",
                exc.message().unwrap_or_else(|| "JS Exception".into()),
                exc.stack().unwrap_or_default()
            );
        }
    }
    err.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::PluginManifest;
    use std::collections::HashSet;

    fn make_manifest(id: &str, caps: &[Capability]) -> PluginManifest {
        PluginManifest {
            schema_version: 1,
            id: id.into(),
            name: id.into(),
            version: "1.0.0".into(),
            description: String::new(),
            authors: Vec::new(),
            license: "GPL-3.0".into(),
            min_voxcord_version: "0.1.0".into(),
            entry: "index.js".into(),
            capabilities: caps.iter().cloned().collect::<HashSet<_>>(),
            allowed_external_hosts: Vec::new(),
        }
    }

    #[test]
    fn message_logger_rewrites_delete_using_state_mirror() {
        let state = StateMirror::default();
        state.ingest_gateway_event(
            "MESSAGE_CREATE",
            &json!({
                "id": "1346069614634864772",
                "channel_id": "999",
                "content": "secret original message",
                "author": { "id": "42", "username": "alice", "bot": false }
            }),
        );

        let rt = PluginRuntime::spawn(state, RuntimeConfig::default()).unwrap();
        let pkg = PluginPackage::from_source(
            make_manifest(
                "dev.voxcord.message-logger",
                &[
                    Capability::GatewayRead,
                    Capability::GatewayModify,
                    Capability::StateMessages,
                ],
            ),
            r#"
            export default definePlugin({
                settings: {
                    deletedPrefix: { type: "string", default: "[Deleted] " },
                },
                start(ctx) {
                    ctx.gateway.intercept("MESSAGE_DELETE", (evt, action) => {
                        const cached = ctx.state.messages.get(evt.channel_id, evt.id);
                        if (!cached) return;
                        action.replaceWith("MESSAGE_UPDATE", {
                            ...cached,
                            content: ctx.settings.get("deletedPrefix") + cached.content,
                        });
                    });
                },
            });
            "#,
        )
        .unwrap();

        rt.load_plugin(pkg, HashMap::new()).unwrap();

        let action = rt.on_gateway_dispatch(
            "MESSAGE_DELETE",
            &json!({ "channel_id": "999", "id": "1346069614634864772" }),
        );
        match action {
            GatewayAction::ReplaceWith { event_name, data } => {
                assert_eq!(event_name, "MESSAGE_UPDATE");
                assert_eq!(data["content"], "[Deleted] secret original message");
                assert_eq!(data["id"], "1346069614634864772");
            }
            other => panic!("expected ReplaceWith, got {other:?}"),
        }
        rt.shutdown();
    }

    #[test]
    fn enforces_capabilities_and_disables_eval() {
        let state = StateMirror::default();
        let rt = PluginRuntime::spawn(state, RuntimeConfig::default()).unwrap();

        // Missing gateway:read should fail on load
        let no_cap = PluginPackage::from_source(
            make_manifest("dev.voxcord.nocap", &[]),
            r#"export default definePlugin({ start(ctx) { ctx.gateway.intercept("MESSAGE_CREATE", () => {}); } });"#,
        )
        .unwrap();
        let err = rt.load_plugin(no_cap, HashMap::new()).unwrap_err();
        assert!(err.to_string().contains("PermissionError"));

        // eval() must be blocked
        let eval_pkg = PluginPackage::from_source(
            make_manifest("dev.voxcord.eval", &[]),
            r#"export default definePlugin({ start() { eval("1+1"); } });"#,
        )
        .unwrap();
        let err = rt.load_plugin(eval_pkg, HashMap::new()).unwrap_err();
        assert!(err.to_string().contains("eval() is disabled"));
        rt.shutdown();
    }

    #[test]
    fn watchdog_interrupts_infinite_loop_and_trips_circuit_breaker() {
        let state = StateMirror::default();
        let rt = PluginRuntime::spawn(
            state,
            RuntimeConfig {
                event_timeout: Duration::from_millis(20),
                ..RuntimeConfig::default()
            },
        )
        .unwrap();

        let bad_pkg = PluginPackage::from_source(
            make_manifest("dev.voxcord.hang", &[Capability::GatewayRead]),
            r#"
            export default definePlugin({
                start(ctx) {
                    ctx.gateway.intercept("MESSAGE_CREATE", () => {
                        while (true) {}
                    });
                },
            });
            "#,
        )
        .unwrap();
        rt.load_plugin(bad_pkg, HashMap::new()).unwrap();

        // Trigger 5 faults -> circuit breaker pauses plugin!
        for _ in 0..CIRCUIT_BREAKER_MAX_FAULTS {
            let start = Instant::now();
            let action = rt.on_gateway_dispatch("MESSAGE_CREATE", &json!({"id": "1"}));
            assert!(matches!(action, GatewayAction::Pass));
            assert!(
                start.elapsed() < Duration::from_millis(300),
                "watchdog took too long: {:?}",
                start.elapsed()
            );
        }

        let statuses = rt.list_plugins();
        assert_eq!(statuses.len(), 1);
        assert!(
            statuses[0].paused,
            "circuit breaker should have paused plugin"
        );
        rt.shutdown();
    }

    #[test]
    fn disabled_plugin_runs_no_code_until_first_enable() {
        let state = StateMirror::default();
        let rt = PluginRuntime::spawn(state, RuntimeConfig::default()).unwrap();

        // start() throws: registering it disabled must still succeed, proving no code ran.
        let throwing = PluginPackage::from_source(
            make_manifest("dev.voxcord.throws", &[Capability::GatewayRead]),
            r#"
            export default definePlugin({
                start(ctx) { throw new Error("start ran"); },
            });
            "#,
        )
        .unwrap();
        rt.register_disabled_plugin(throwing, HashMap::new())
            .unwrap();
        let listed = rt.list_plugins();
        assert!(listed
            .iter()
            .any(|p| p.id == "dev.voxcord.throws" && !p.enabled));
        // Enabling runs start() now; its failure is reported and the plugin stays disabled.
        assert!(rt
            .try_set_plugin_enabled("dev.voxcord.throws", true)
            .is_err());
        assert!(rt
            .list_plugins()
            .iter()
            .any(|p| p.id == "dev.voxcord.throws" && !p.enabled));

        let counter = PluginPackage::from_source(
            make_manifest(
                "dev.voxcord.lazy-counter",
                &[Capability::GatewayRead, Capability::GatewayModify],
            ),
            r#"
            export default definePlugin({
                start(ctx) {
                    let n = 0;
                    ctx.gateway.intercept("MESSAGE_CREATE", (evt, action) => {
                        n += 1;
                        action.modify({ ...evt, seen_count: n });
                    });
                },
            });
            "#,
        )
        .unwrap();
        rt.register_disabled_plugin(counter, HashMap::new())
            .unwrap();
        assert!(matches!(
            rt.on_gateway_dispatch("MESSAGE_CREATE", &json!({"id": "1"})),
            GatewayAction::Pass
        ));
        assert!(rt.set_plugin_enabled("dev.voxcord.lazy-counter", true));
        match rt.on_gateway_dispatch("MESSAGE_CREATE", &json!({"id": "2"})) {
            GatewayAction::Modify(d) => assert_eq!(d["seen_count"], 1),
            other => panic!("expected Modify, got {other:?}"),
        }
        // Disable + re-enable must not run start() a second time (state survives).
        assert!(rt.set_plugin_enabled("dev.voxcord.lazy-counter", false));
        assert!(rt.set_plugin_enabled("dev.voxcord.lazy-counter", true));
        match rt.on_gateway_dispatch("MESSAGE_CREATE", &json!({"id": "3"})) {
            GatewayAction::Modify(d) => assert_eq!(d["seen_count"], 2),
            other => panic!("expected Modify, got {other:?}"),
        }
        rt.shutdown();
    }

    #[test]
    fn supports_capability_gated_storage_and_live_toggle() {
        let state = StateMirror::default();
        let rt = PluginRuntime::spawn(state, RuntimeConfig::default()).unwrap();

        let pkg = PluginPackage::from_source(
            make_manifest(
                "dev.voxcord.counter",
                &[
                    Capability::GatewayRead,
                    Capability::GatewayModify,
                    Capability::Storage,
                ],
            ),
            r#"
            export default definePlugin({
                start(ctx) {
                    ctx.gateway.intercept("MESSAGE_CREATE", (evt, action) => {
                        const n = (ctx.storage.get("count") || 0) + 1;
                        ctx.storage.set("count", n);
                        action.modify({ ...evt, seen_count: n });
                    });
                },
            });
            "#,
        )
        .unwrap();
        rt.load_plugin(pkg, HashMap::new()).unwrap();

        match rt.on_gateway_dispatch("MESSAGE_CREATE", &json!({"id": "1"})) {
            GatewayAction::Modify(d) => assert_eq!(d["seen_count"], 1),
            other => panic!("expected Modify, got {other:?}"),
        }

        assert!(rt.set_plugin_enabled("dev.voxcord.counter", false));
        assert!(matches!(
            rt.on_gateway_dispatch("MESSAGE_CREATE", &json!({"id": "2"})),
            GatewayAction::Pass
        ));

        assert!(rt.set_plugin_enabled("dev.voxcord.counter", true));
        match rt.on_gateway_dispatch("MESSAGE_CREATE", &json!({"id": "3"})) {
            GatewayAction::Modify(d) => assert_eq!(d["seen_count"], 2),
            other => panic!("expected Modify, got {other:?}"),
        }
        rt.shutdown();
    }

    #[test]
    fn http_modify_body_rewrites_reply_mentions() {
        let state = StateMirror::default();
        let rt = PluginRuntime::spawn(state, RuntimeConfig::default()).unwrap();

        let pkg = PluginPackage::from_source(
            make_manifest("dev.voxcord.no-reply-mention", &[Capability::HttpIntercept]),
            include_str!("../../../plugins/no-reply-mention/index.js"),
        )
        .unwrap();
        rt.load_plugin(pkg, HashMap::new()).unwrap();

        let req = InterceptedHttpRequest {
            method: "POST".into(),
            host: "discord.com".into(),
            path: "/api/v9/channels/12345/messages".into(),
            headers: HashMap::new(),
            body: Some(
                json!({
                    "content": "hello",
                    "message_reference": { "message_id": "999" }
                })
                .to_string(),
            ),
        };
        match rt.on_http_request(&req) {
            HttpAction::ModifyBody(bytes) => {
                let parsed: Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(parsed["allowed_mentions"]["replied_user"], false);
            }
            other => panic!("expected ModifyBody, got {other:?}"),
        }

        // Non-reply message passes through unchanged
        let plain_req = InterceptedHttpRequest {
            body: Some(json!({ "content": "plain" }).to_string()),
            ..req
        };
        assert!(matches!(rt.on_http_request(&plain_req), HttpAction::Pass));
        rt.shutdown();
    }
}
