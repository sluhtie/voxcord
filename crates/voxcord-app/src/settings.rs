//! The app's own preferences (`<data_dir>/app.json`), separate from Voxcord's `config.toml`.

use std::fs;

use serde_json::{json, Value};

use crate::engine;

/// Whether Voxcord installs new versions on its own (default: on).
pub fn auto_update() -> bool {
    read()
        .get("auto_update")
        .and_then(Value::as_bool)
        .unwrap_or(true)
}

pub fn set_auto_update(on: bool) -> Result<(), String> {
    let mut v = read();
    if !v.is_object() {
        v = json!({});
    }
    v["auto_update"] = json!(on);
    let dir = engine::data_dir().ok_or("cannot determine Voxcord's data folder")?;
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    fs::write(dir.join("app.json"), v.to_string()).map_err(|e| e.to_string())
}

fn read() -> Value {
    engine::data_dir()
        .and_then(|d| fs::read_to_string(d.join("app.json")).ok())
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_else(|| json!({}))
}
