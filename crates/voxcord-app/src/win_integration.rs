//! Windows seamless Discord launch integration: redirects Discord's Start Menu, Desktop, and
//! Taskbar `.lnk` shortcuts plus `HKCU\…\Run\Discord` to `voxcord-app.exe` so opening Discord
//! normally launches it directly with Voxcord. Original values are backed up to
//! `<data_dir>/win_launch_backup.json` and restored 1:1 on Remove / Uninstall.
//!
//! Discord's own binaries on disk are never modified.

#![cfg(any(windows, test))]

#[cfg(windows)]
use std::fs;
#[cfg(windows)]
use std::io::Write;
use std::path::Path;
#[cfg(windows)]
use std::path::PathBuf;
#[cfg(windows)]
use std::process::{Command, Stdio};

use serde_json::{json, Value};

#[cfg(windows)]
const BACKUP_FILE: &str = "win_launch_backup.json";
const SCHEMA_VERSION: u64 = 1;
const SHORTCUT_LAUNCH_ARGS: &str = "--launch-discord";
#[cfg(windows)]
const LOG: &str = "agent.log";

#[derive(Debug, Clone, PartialEq, Eq)]
struct ShortcutEntry {
    path: String,
    target_path: String,
    arguments: String,
    working_directory: String,
    icon_location: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct LaunchBackup {
    shortcuts: Vec<ShortcutEntry>,
    run_discord: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ShortcutMutation {
    path: String,
    target_path: String,
    arguments: String,
    working_directory: String,
    icon_location: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct ApplyPlan {
    backup: LaunchBackup,
    shortcut_updates: Vec<ShortcutMutation>,
    run_discord_update: Option<String>,
}

impl ApplyPlan {
    fn change_count(&self) -> usize {
        self.shortcut_updates.len() + usize::from(self.run_discord_update.is_some())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct RestorePlan {
    shortcut_restores: Vec<ShortcutMutation>,
    run_discord_restore: Option<String>,
}

/// Normalizes a Windows path string for case-insensitive comparison.
fn normalize_win_path(raw: &str) -> String {
    raw.trim()
        .trim_matches('"')
        .replace('/', "\\")
        .to_ascii_lowercase()
}

/// Splits a Windows command line (such as a `Run` registry value) into `(executable, arguments)`.
fn split_command_line(cmd: &str) -> (String, String) {
    let trimmed = cmd.trim();
    if let Some(rest) = trimmed.strip_prefix('"') {
        if let Some(end) = rest.find('"') {
            return (rest[..end].to_string(), rest[end + 1..].trim().to_string());
        }
        return (rest.to_string(), String::new());
    }
    // Handle unquoted paths that may contain spaces up to `.exe`.
    let lower = trimmed.to_ascii_lowercase();
    let mut search_from = 0;
    while let Some(rel) = lower[search_from..].find(".exe") {
        let end = search_from + rel + 4;
        if end == trimmed.len() || trimmed.as_bytes()[end].is_ascii_whitespace() {
            return (
                trimmed[..end].to_string(),
                trimmed[end..].trim().to_string(),
            );
        }
        search_from = end;
    }
    match trimmed.find(char::is_whitespace) {
        Some(idx) => (
            trimmed[..idx].to_string(),
            trimmed[idx..].trim().to_string(),
        ),
        None => (trimmed.to_string(), String::new()),
    }
}

/// Returns `true` only if `target_path` (+ `arguments`) points to Discord Stable:
/// - `...\Discord\Discord.exe`
/// - `...\Discord\Update.exe` with `Discord.exe` in `arguments`
/// - `...\Discord\phoenix-*\Discord.exe` or `...\Discord\app-*\Discord.exe`
pub(crate) fn is_discord_shortcut(target_path: &str, arguments: &str) -> bool {
    let norm = normalize_win_path(target_path);
    let parts: Vec<&str> = norm.split('\\').filter(|s| !s.is_empty()).collect();
    let Some(&file) = parts.last() else {
        return false;
    };
    let parent = parts.len().checked_sub(2).map(|i| parts[i]);
    let grandparent = parts.len().checked_sub(3).map(|i| parts[i]);

    match file {
        "discord.exe" => {
            if parent == Some("discord") {
                return true;
            }
            grandparent == Some("discord")
                && parent.is_some_and(|p| p.starts_with("phoenix-") || p.starts_with("app-"))
        }
        "update.exe" => {
            parent == Some("discord") && arguments.to_ascii_lowercase().contains("discord.exe")
        }
        _ => false,
    }
}

/// Returns `true` if `target_path` points to `voxcord-app.exe` (either `voxcord_exe` if provided,
/// or any executable named `voxcord-app.exe`).
pub(crate) fn is_voxcord_target(target_path: &str, voxcord_exe: Option<&Path>) -> bool {
    let norm = normalize_win_path(target_path);
    if norm.is_empty() {
        return false;
    }
    if let Some(exe) = voxcord_exe {
        if norm == normalize_win_path(&exe.to_string_lossy()) {
            return true;
        }
    }
    norm.rsplit('\\').next() == Some("voxcord-app.exe")
}

/// Returns `true` if a `HKCU\...\Run\Discord` value points to Discord.
pub(crate) fn is_discord_run_value(value: &str) -> bool {
    let (exe, args) = split_command_line(value);
    is_discord_shortcut(&exe, &args)
}

/// Returns `true` if a `HKCU\...\Run\Discord` value points to `voxcord-app.exe`.
pub(crate) fn is_voxcord_run_value(value: &str, voxcord_exe: Option<&Path>) -> bool {
    let (exe, _) = split_command_line(value);
    is_voxcord_target(&exe, voxcord_exe)
}

/// Preserves an explicit Discord icon, or resolves a fallback (`<discord_dir>\app.ico,0` if
/// present, else `<discord_dir>\Discord.exe,0`) when the original icon is empty or starts with `,`
/// (which would otherwise inherit `voxcord-app.exe`'s icon).
pub(crate) fn resolve_discord_icon(
    original_icon: &str,
    discord_dir: &Path,
    has_app_ico: bool,
) -> String {
    let trimmed = original_icon.trim();
    if !trimmed.is_empty()
        && !trimmed.starts_with(',')
        && !trimmed.to_ascii_lowercase().contains("voxcord-app.exe")
    {
        return trimmed.to_string();
    }
    let icon_file = if has_app_ico {
        discord_dir.join("app.ico")
    } else {
        discord_dir.join("Discord.exe")
    };
    format!("{},0", icon_file.display())
}

fn format_run_discord_value(voxcord_app_exe: &Path) -> String {
    format!("\"{}\" --start-discord", voxcord_app_exe.display())
}

fn parse_backup_json(raw: &str) -> LaunchBackup {
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        return LaunchBackup::default();
    };
    let shortcuts = val
        .get("shortcuts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(parse_shortcut_value)
        .collect();
    let run_discord = val
        .get("run_discord")
        .and_then(Value::as_str)
        .map(str::to_string);
    LaunchBackup {
        shortcuts,
        run_discord,
    }
}

fn serialize_backup_json(backup: &LaunchBackup) -> String {
    let shortcuts: Vec<Value> = backup
        .shortcuts
        .iter()
        .map(|s| {
            json!({
                "path": s.path,
                "target_path": s.target_path,
                "arguments": s.arguments,
                "working_directory": s.working_directory,
                "icon_location": s.icon_location,
            })
        })
        .collect();
    let doc = json!({
        "schema_version": SCHEMA_VERSION,
        "shortcuts": shortcuts,
        "run_discord": backup.run_discord,
    });
    serde_json::to_string_pretty(&doc).unwrap_or_else(|_| doc.to_string())
}

fn parse_shortcut_value(v: &Value) -> Option<ShortcutEntry> {
    let path = v.get("path")?.as_str()?.to_string();
    if path.is_empty() {
        return None;
    }
    let get = |k: &str| {
        v.get(k)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    Some(ShortcutEntry {
        path,
        target_path: get("target_path"),
        arguments: get("arguments"),
        working_directory: get("working_directory"),
        icon_location: get("icon_location"),
    })
}

fn paths_equal_ci(a: &str, b: &str) -> bool {
    normalize_win_path(a) == normalize_win_path(b)
}

fn upsert_backup_shortcut(backup: &mut LaunchBackup, entry: ShortcutEntry) {
    if let Some(existing) = backup
        .shortcuts
        .iter_mut()
        .find(|s| paths_equal_ci(&s.path, &entry.path))
    {
        *existing = entry;
    } else {
        backup.shortcuts.push(entry);
    }
}

fn plan_apply(
    existing_backup: &LaunchBackup,
    discovered: &[ShortcutEntry],
    current_run_discord: Option<&str>,
    voxcord_app_exe: &Path,
    discord_dir: &Path,
    has_app_ico: bool,
) -> ApplyPlan {
    let mut backup = existing_backup.clone();
    let mut shortcut_updates = Vec::new();
    let desired_target = voxcord_app_exe.to_string_lossy().to_string();
    let desired_workdir = voxcord_app_exe
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();

    for cur in discovered {
        if is_discord_shortcut(&cur.target_path, &cur.arguments) {
            upsert_backup_shortcut(&mut backup, cur.clone());
            let desired_icon = resolve_discord_icon(&cur.icon_location, discord_dir, has_app_ico);
            shortcut_updates.push(ShortcutMutation {
                path: cur.path.clone(),
                target_path: desired_target.clone(),
                arguments: SHORTCUT_LAUNCH_ARGS.to_string(),
                working_directory: desired_workdir.clone(),
                icon_location: desired_icon,
            });
        } else if is_voxcord_target(&cur.target_path, Some(voxcord_app_exe)) {
            let orig_icon = backup
                .shortcuts
                .iter()
                .find(|s| paths_equal_ci(&s.path, &cur.path))
                .map(|s| s.icon_location.as_str())
                .unwrap_or(cur.icon_location.as_str());
            let desired_icon = resolve_discord_icon(orig_icon, discord_dir, has_app_ico);
            let already_matches = paths_equal_ci(&cur.target_path, &desired_target)
                && cur.arguments.trim() == SHORTCUT_LAUNCH_ARGS
                && paths_equal_ci(&cur.working_directory, &desired_workdir)
                && paths_equal_ci(&cur.icon_location, &desired_icon);
            if !already_matches {
                shortcut_updates.push(ShortcutMutation {
                    path: cur.path.clone(),
                    target_path: desired_target.clone(),
                    arguments: SHORTCUT_LAUNCH_ARGS.to_string(),
                    working_directory: desired_workdir.clone(),
                    icon_location: desired_icon,
                });
            }
        }
    }

    let desired_run = format_run_discord_value(voxcord_app_exe);
    let mut run_discord_update = None;
    if let Some(cur_run) = current_run_discord {
        if is_discord_run_value(cur_run) {
            backup.run_discord = Some(cur_run.to_string());
            run_discord_update = Some(desired_run);
        } else if is_voxcord_run_value(cur_run, Some(voxcord_app_exe))
            && !cur_run.trim().eq_ignore_ascii_case(&desired_run)
        {
            run_discord_update = Some(desired_run);
        }
    }

    ApplyPlan {
        backup,
        shortcut_updates,
        run_discord_update,
    }
}

fn plan_restore(
    backup: &LaunchBackup,
    current_shortcuts: &[ShortcutEntry],
    current_run_discord: Option<&str>,
) -> RestorePlan {
    let mut shortcut_restores = Vec::new();
    for orig in &backup.shortcuts {
        if let Some(cur) = current_shortcuts
            .iter()
            .find(|s| paths_equal_ci(&s.path, &orig.path))
        {
            if is_voxcord_target(&cur.target_path, None) {
                shortcut_restores.push(ShortcutMutation {
                    path: orig.path.clone(),
                    target_path: orig.target_path.clone(),
                    arguments: orig.arguments.clone(),
                    working_directory: orig.working_directory.clone(),
                    icon_location: orig.icon_location.clone(),
                });
            }
        }
    }
    let run_discord_restore = match (&backup.run_discord, current_run_discord) {
        (Some(orig), Some(cur)) if is_voxcord_run_value(cur, None) => Some(orig.clone()),
        _ => None,
    };
    RestorePlan {
        shortcut_restores,
        run_discord_restore,
    }
}

#[cfg(windows)]
fn backup_path() -> Result<PathBuf, String> {
    crate::engine::data_dir()
        .map(|d| d.join(BACKUP_FILE))
        .ok_or_else(|| "cannot determine Voxcord's data folder".to_string())
}

#[cfg(windows)]
fn discord_base_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(|d| PathBuf::from(d).join("Discord"))
        .unwrap_or_else(|| PathBuf::from("Discord"))
}

#[cfg(windows)]
fn run_powershell(
    script: &str,
    stdin_payload: Option<&str>,
    voxcord_app_exe: Option<&Path>,
    backup_file: Option<&Path>,
) -> Result<String, String> {
    let mut cmd = Command::new("powershell.exe");
    crate::engine::hidden(&mut cmd)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            script,
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if stdin_payload.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }
    if let Some(exe) = voxcord_app_exe {
        cmd.env("VOXCORD_APP_EXE", exe);
    }
    if let Some(path) = backup_file {
        cmd.env("VOXCORD_BACKUP_PATH", path);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("could not run powershell.exe: {e}"))?;
    if let Some(payload) = stdin_payload {
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(payload.as_bytes())
                .map_err(|e| format!("could not write PowerShell input: {e}"))?;
        }
    }
    let output = child
        .wait_with_output()
        .map_err(|e| format!("powershell.exe failed: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        return Err(format!(
            "PowerShell exited with {}: {detail}",
            output.status
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

#[cfg(windows)]
struct InspectedState {
    shortcuts: Vec<ShortcutEntry>,
    run_discord: Option<String>,
}

#[cfg(windows)]
fn inspect_windows_state(
    extra_paths: &[String],
    voxcord_app_exe: Option<&Path>,
    backup_file: Option<&Path>,
) -> Result<InspectedState, String> {
    const INSPECT_SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
[Console]::InputEncoding = [System.Text.UTF8Encoding]::new($false)
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)

$rawIn = [Console]::In.ReadToEnd()
$extra = @()
if ($rawIn -and $rawIn.Trim().Length -gt 0) {
    $parsed = $rawIn | ConvertFrom-Json
    if ($null -ne $parsed) { $extra = @($parsed) }
}

$seen = @{}
$paths = New-Object System.Collections.Generic.List[string]
$addPath = {
    param([string]$p)
    if ([string]::IsNullOrWhiteSpace($p)) { return }
    if (-not (Test-Path -LiteralPath $p -PathType Leaf)) { return }
    $key = $p.ToLowerInvariant()
    if (-not $seen.ContainsKey($key)) {
        $seen[$key] = $true
        $paths.Add($p)
    }
}

$roots = @(
    @{ Path = (Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs'); Depth = 2 },
    @{ Path = (Join-Path $env:USERPROFILE 'Desktop'); Depth = 0 },
    @{ Path = (Join-Path $env:APPDATA 'Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar'); Depth = 0 }
)
foreach ($r in $roots) {
    if ($r.Path -and (Test-Path -LiteralPath $r.Path)) {
        if ($r.Depth -gt 0) {
            Get-ChildItem -LiteralPath $r.Path -Filter '*Discord*.lnk' -Recurse -Depth $r.Depth -ErrorAction SilentlyContinue | ForEach-Object { & $addPath $_.FullName }
        } else {
            Get-ChildItem -LiteralPath $r.Path -Filter '*Discord*.lnk' -ErrorAction SilentlyContinue | ForEach-Object { & $addPath $_.FullName }
        }
    }
}
foreach ($ep in $extra) { & $addPath ([string]$ep) }

$ws = New-Object -ComObject WScript.Shell
$shortcuts = @()
foreach ($p in $paths) {
    try {
        $sc = $ws.CreateShortcut($p)
        $shortcuts += [PSCustomObject]@{
            path = $p
            target_path = [string]$sc.TargetPath
            arguments = [string]$sc.Arguments
            working_directory = [string]$sc.WorkingDirectory
            icon_location = [string]$sc.IconLocation
        }
    } catch {
        # Skip unreadable shortcut
    }
}

$runDiscord = $null
try {
    $reg = Get-ItemProperty -Path 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -Name 'Discord' -ErrorAction SilentlyContinue
    if ($null -ne $reg -and $null -ne $reg.Discord) {
        $runDiscord = [string]$reg.Discord
    }
} catch {}

[PSCustomObject]@{
    shortcuts = $shortcuts
    run_discord = $runDiscord
} | ConvertTo-Json -Depth 5 -Compress
"#;

    let extra_json = serde_json::to_string(extra_paths).map_err(|e| e.to_string())?;
    let stdout = run_powershell(
        INSPECT_SCRIPT,
        Some(&extra_json),
        voxcord_app_exe,
        backup_file,
    )?;
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return Ok(InspectedState {
            shortcuts: Vec::new(),
            run_discord: None,
        });
    }
    let val: Value =
        serde_json::from_str(trimmed).map_err(|e| format!("invalid inspect JSON: {e}"))?;
    let shortcuts = match val.get("shortcuts") {
        Some(Value::Array(arr)) => arr.iter().filter_map(parse_shortcut_value).collect(),
        Some(obj @ Value::Object(_)) => parse_shortcut_value(obj).into_iter().collect(),
        _ => Vec::new(),
    };
    let run_discord = val
        .get("run_discord")
        .and_then(Value::as_str)
        .map(str::to_string);
    Ok(InspectedState {
        shortcuts,
        run_discord,
    })
}

#[cfg(windows)]
fn apply_windows_mutations(
    shortcuts: &[ShortcutMutation],
    run_discord: Option<&str>,
    voxcord_app_exe: Option<&Path>,
    backup_file: Option<&Path>,
) -> Result<(), String> {
    if shortcuts.is_empty() && run_discord.is_none() {
        return Ok(());
    }
    const MUTATE_SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
[Console]::InputEncoding = [System.Text.UTF8Encoding]::new($false)
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)

$rawIn = [Console]::In.ReadToEnd()
if ([string]::IsNullOrWhiteSpace($rawIn)) { exit 0 }
$plan = $rawIn | ConvertFrom-Json

$errors = New-Object System.Collections.Generic.List[string]
if ($null -ne $plan.shortcuts) {
    $ws = New-Object -ComObject WScript.Shell
    foreach ($item in @($plan.shortcuts)) {
        try {
            $sc = $ws.CreateShortcut([string]$item.path)
            $sc.TargetPath = [string]$item.target_path
            $sc.Arguments = [string]$item.arguments
            $sc.WorkingDirectory = [string]$item.working_directory
            $sc.IconLocation = [string]$item.icon_location
            $sc.Save()
        } catch {
            $errors.Add("shortcut $($item.path): $($_.Exception.Message)")
        }
    }
}

if ($null -ne $plan.run_discord) {
    try {
        $regPath = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
        if (-not (Test-Path -LiteralPath $regPath)) {
            New-Item -Path $regPath -Force | Out-Null
        }
        Set-ItemProperty -Path $regPath -Name 'Discord' -Value ([string]$plan.run_discord) -Type String
    } catch {
        $errors.Add("Run\Discord: $($_.Exception.Message)")
    }
}

if ($errors.Count -gt 0) {
    [Console]::Error.WriteLine(($errors -join '; '))
    exit 1
}
"#;

    let payload = json!({
        "shortcuts": shortcuts.iter().map(|s| json!({
            "path": s.path,
            "target_path": s.target_path,
            "arguments": s.arguments,
            "working_directory": s.working_directory,
            "icon_location": s.icon_location,
        })).collect::<Vec<_>>(),
        "run_discord": run_discord,
    })
    .to_string();
    let _ = run_powershell(MUTATE_SCRIPT, Some(&payload), voxcord_app_exe, backup_file)?;
    Ok(())
}

#[cfg(windows)]
fn apply_launch_hooks_inner(voxcord_app_exe: &Path) -> Result<usize, String> {
    let bpath = backup_path()?;
    let existing_backup = fs::read_to_string(&bpath)
        .ok()
        .map(|raw| parse_backup_json(&raw))
        .unwrap_or_default();
    let extra_paths: Vec<String> = existing_backup
        .shortcuts
        .iter()
        .map(|s| s.path.clone())
        .collect();
    let state = inspect_windows_state(&extra_paths, Some(voxcord_app_exe), Some(&bpath))?;

    let ddir = discord_base_dir();
    let has_app_ico = ddir.join("app.ico").is_file();
    let plan = plan_apply(
        &existing_backup,
        &state.shortcuts,
        state.run_discord.as_deref(),
        voxcord_app_exe,
        &ddir,
        has_app_ico,
    );

    let changed = plan.change_count();
    if plan.backup != existing_backup || (!bpath.exists() && changed > 0) {
        if let Some(parent) = bpath.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        fs::write(&bpath, serialize_backup_json(&plan.backup)).map_err(|e| e.to_string())?;
    }
    if changed > 0 {
        apply_windows_mutations(
            &plan.shortcut_updates,
            plan.run_discord_update.as_deref(),
            Some(voxcord_app_exe),
            Some(&bpath),
        )?;
    }
    Ok(changed)
}

/// Redirects Discord's shortcuts and `HKCU\…\Run\Discord` entry to `voxcord_app_exe` after
/// saving the exact original values to `<data_dir>/win_launch_backup.json`.
#[cfg(windows)]
pub fn apply_launch_hooks(voxcord_app_exe: &Path) -> Result<(), String> {
    let changed = apply_launch_hooks_inner(voxcord_app_exe)?;
    if changed > 0 {
        crate::engine::log_line(
            LOG,
            &format!("applied Windows launch hooks ({changed} updated)"),
        );
    }
    Ok(())
}

/// Silently re-checks Discord shortcuts and `Run\Discord`, self-healing any entries reset by a
/// Discord update without touching or restarting Discord. Logs only when changes are made.
#[cfg(windows)]
pub fn maintain_launch_hooks() {
    if !crate::patch::autostart_installed() {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    match apply_launch_hooks_inner(&exe) {
        Ok(0) => {}
        Ok(changed) => crate::engine::log_line(
            LOG,
            &format!("healed Windows launch hooks ({changed} updated)"),
        ),
        Err(err) => crate::engine::log_line(LOG, &format!("maintain launch hooks failed: {err}")),
    }
}

/// Restores all backed-up Discord shortcuts and `HKCU\…\Run\Discord` entries (when still pointing
/// to `voxcord-app.exe`) back to their exact original values, then deletes the backup file.
#[cfg(windows)]
pub fn restore_launch_hooks() -> Result<(), String> {
    let bpath = backup_path()?;
    if !bpath.is_file() {
        return Ok(());
    }
    let raw = fs::read_to_string(&bpath).map_err(|e| e.to_string())?;
    let backup = parse_backup_json(&raw);
    let extra_paths: Vec<String> = backup.shortcuts.iter().map(|s| s.path.clone()).collect();
    let state = inspect_windows_state(&extra_paths, None, Some(&bpath))?;
    let plan = plan_restore(&backup, &state.shortcuts, state.run_discord.as_deref());
    apply_windows_mutations(
        &plan.shortcut_restores,
        plan.run_discord_restore.as_deref(),
        None,
        Some(&bpath),
    )?;
    if bpath.exists() {
        fs::remove_file(&bpath).map_err(|e| e.to_string())?;
    }
    let restored = plan.shortcut_restores.len() + usize::from(plan.run_discord_restore.is_some());
    if restored > 0 {
        crate::engine::log_line(
            LOG,
            &format!("restored Windows launch hooks ({restored} restored)"),
        );
    }
    Ok(())
}

/// Brings an already running Discord window to the foreground without spawning or restarting it.
#[cfg(windows)]
pub fn focus_discord_window() {
    const FOCUS_SCRIPT: &str = r#"
$proc = Get-Process -Name Discord -ErrorAction SilentlyContinue |
    Where-Object { $_.MainWindowHandle -ne [IntPtr]::Zero } |
    Select-Object -First 1
if ($null -eq $proc) { exit 0 }
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class VoxcordWinFocus {
    [DllImport("user32.dll")] public static extern bool ShowWindowAsync(IntPtr hWnd, int nCmdShow);
    [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
}
"@
$h = $proc.MainWindowHandle
if ([VoxcordWinFocus]::IsIconic($h)) {
    [void][VoxcordWinFocus]::ShowWindowAsync($h, 9)
} else {
    [void][VoxcordWinFocus]::ShowWindowAsync($h, 5)
}
[void][VoxcordWinFocus]::SetForegroundWindow($h)
"#;
    let _ = run_powershell(FOCUS_SCRIPT, None, None, None);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_discord_shortcut_targets() {
        assert!(is_discord_shortcut(
            r"C:\Users\alice\AppData\Local\Discord\Discord.exe",
            ""
        ));
        assert!(is_discord_shortcut(
            r"C:\Users\alice\AppData\Local\Discord\Discord.exe",
            "--processStart Discord.exe"
        ));
        assert!(is_discord_shortcut(
            r"C:\Users\alice\AppData\Local\Discord\Update.exe",
            "--processStart Discord.exe"
        ));
        assert!(is_discord_shortcut(
            r"C:\Users\alice\AppData\Local\Discord\phoenix-2.0.101652\Discord.exe",
            ""
        ));
        assert!(is_discord_shortcut(
            r"C:\Users\alice\AppData\Local\Discord\app-1.0.9274\Discord.exe",
            ""
        ));

        // Non-matches: Update.exe without Discord.exe, other channels, unrelated apps, Voxcord.
        assert!(!is_discord_shortcut(
            r"C:\Users\alice\AppData\Local\Discord\Update.exe",
            "--checkInstall"
        ));
        assert!(!is_discord_shortcut(
            r"C:\Users\alice\AppData\Local\Slack\Update.exe",
            "--processStart slack.exe"
        ));
        assert!(!is_discord_shortcut(
            r"C:\Users\alice\AppData\Local\DiscordCanary\Discord.exe",
            ""
        ));
        assert!(!is_discord_shortcut(
            r"C:\Users\alice\AppData\Local\Programs\Voxcord\voxcord-app.exe",
            "--launch-discord"
        ));
    }

    #[test]
    fn detects_discord_and_voxcord_run_values() {
        let discord_run = r#""C:\Users\alice\AppData\Local\Discord\Discord.exe" --processStart Discord.exe --process-start-args "--start-inactive""#;
        let squirrel_run = r#"C:\Users\alice\AppData\Local\Discord\Update.exe --processStart Discord.exe --process-start-args "--start-inactive""#;
        let voxcord_run =
            r#""C:\Users\alice\AppData\Local\Programs\Voxcord\voxcord-app.exe" --start-discord"#;
        let steam_run = r#""C:\Program Files (x86)\Steam\steam.exe" -silent"#;
        let voxcord_exe =
            Path::new(r"C:\Users\alice\AppData\Local\Programs\Voxcord\voxcord-app.exe");

        assert!(is_discord_run_value(discord_run));
        assert!(is_discord_run_value(squirrel_run));
        assert!(!is_discord_run_value(voxcord_run));
        assert!(!is_discord_run_value(steam_run));

        assert!(is_voxcord_run_value(voxcord_run, Some(voxcord_exe)));
        assert!(is_voxcord_run_value(voxcord_run, None));
        assert!(!is_voxcord_run_value(discord_run, Some(voxcord_exe)));
    }

    #[test]
    fn preserves_or_resolves_discord_icon() {
        let discord_dir = Path::new(r"C:\Users\alice\AppData\Local\Discord");
        assert_eq!(
            resolve_discord_icon(
                r"C:\Users\alice\AppData\Local\Discord\app.ico,0",
                discord_dir,
                true
            ),
            r"C:\Users\alice\AppData\Local\Discord\app.ico,0"
        );
        assert_eq!(
            resolve_discord_icon(",0", discord_dir, true),
            format!("{},0", discord_dir.join("app.ico").display())
        );
        assert_eq!(
            resolve_discord_icon("", discord_dir, false),
            format!("{},0", discord_dir.join("Discord.exe").display())
        );
        assert_eq!(
            resolve_discord_icon(
                r"C:\Users\alice\AppData\Local\Programs\Voxcord\voxcord-app.exe,0",
                discord_dir,
                true
            ),
            format!("{},0", discord_dir.join("app.ico").display())
        );
    }

    #[test]
    fn plan_apply_heal_and_restore_roundtrip() {
        let voxcord_exe =
            Path::new(r"C:\Users\alice\AppData\Local\Programs\Voxcord\voxcord-app.exe");
        let discord_dir = Path::new(r"C:\Users\alice\AppData\Local\Discord");
        let orig_sc = ShortcutEntry {
            path:
                r"C:\Users\alice\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\Discord.lnk"
                    .into(),
            target_path: r"C:\Users\alice\AppData\Local\Discord\Discord.exe".into(),
            arguments: String::new(),
            working_directory: r"C:\Users\alice\AppData\Local\Discord\app-1.0.9274".into(),
            icon_location: ",0".into(),
        };
        let orig_run = r#""C:\Users\alice\AppData\Local\Discord\Discord.exe" --processStart Discord.exe --process-start-args "--start-inactive""#;

        // 1. Initial apply backs up originals and plans redirects.
        let p1 = plan_apply(
            &LaunchBackup::default(),
            std::slice::from_ref(&orig_sc),
            Some(orig_run),
            voxcord_exe,
            discord_dir,
            true,
        );
        assert_eq!(p1.shortcut_updates.len(), 1);
        assert_eq!(p1.shortcut_updates[0].arguments, "--launch-discord");
        assert_eq!(
            p1.shortcut_updates[0].icon_location,
            format!("{},0", discord_dir.join("app.ico").display())
        );
        assert_eq!(
            p1.run_discord_update.as_deref(),
            Some(
                r#""C:\Users\alice\AppData\Local\Programs\Voxcord\voxcord-app.exe" --start-discord"#
            )
        );
        assert_eq!(p1.backup.shortcuts, vec![orig_sc.clone()]);
        assert_eq!(p1.backup.run_discord.as_deref(), Some(orig_run));

        // Backup JSON round-trip preserves exact fields.
        let serialized = serialize_backup_json(&p1.backup);
        assert_eq!(parse_backup_json(&serialized), p1.backup);

        // 2. Re-running apply when already redirected does not clobber backup and makes 0 changes.
        let redirected_sc = ShortcutEntry {
            path: orig_sc.path.clone(),
            target_path: p1.shortcut_updates[0].target_path.clone(),
            arguments: p1.shortcut_updates[0].arguments.clone(),
            working_directory: p1.shortcut_updates[0].working_directory.clone(),
            icon_location: p1.shortcut_updates[0].icon_location.clone(),
        };
        let p2 = plan_apply(
            &p1.backup,
            std::slice::from_ref(&redirected_sc),
            p1.run_discord_update.as_deref(),
            voxcord_exe,
            discord_dir,
            true,
        );
        assert_eq!(p2.change_count(), 0);
        assert_eq!(p2.backup, p1.backup);

        // 3. Simulated Discord update resets shortcut & Run\Discord to a newer Discord path:
        // backup is refreshed with the new Discord original and both are re-redirected.
        let updated_sc = ShortcutEntry {
            path: orig_sc.path.clone(),
            target_path: r"C:\Users\alice\AppData\Local\Discord\phoenix-2.0.102000\Discord.exe"
                .into(),
            arguments: String::new(),
            working_directory: r"C:\Users\alice\AppData\Local\Discord\phoenix-2.0.102000".into(),
            icon_location: r"C:\Users\alice\AppData\Local\Discord\app.ico,0".into(),
        };
        let p_heal = plan_apply(
            &p1.backup,
            std::slice::from_ref(&updated_sc),
            Some(orig_run),
            voxcord_exe,
            discord_dir,
            true,
        );
        assert_eq!(p_heal.change_count(), 2);
        assert_eq!(p_heal.backup.shortcuts, vec![updated_sc.clone()]);

        // 4. Restore returns exact original values (including `,0` icon from p1 or updated from p_heal).
        let restore = plan_restore(
            &p1.backup,
            std::slice::from_ref(&redirected_sc),
            p1.run_discord_update.as_deref(),
        );
        assert_eq!(restore.shortcut_restores.len(), 1);
        assert_eq!(
            restore.shortcut_restores[0].target_path,
            orig_sc.target_path
        );
        assert_eq!(restore.shortcut_restores[0].icon_location, ",0");
        assert_eq!(restore.run_discord_restore.as_deref(), Some(orig_run));
    }
}
