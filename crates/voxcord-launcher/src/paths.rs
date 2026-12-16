//! Standard cross-platform filesystem layout for Voxcord (`docs/architecture/overview.md`).

use std::path::PathBuf;

use directories::ProjectDirs;

/// Resolved standard directories and state files for a Voxcord installation.
#[derive(Debug, Clone)]
pub struct VoxcordPaths {
    pub data_dir: PathBuf,
    pub config_file: PathBuf,
    pub ca_cert: PathBuf,
    pub ca_key: PathBuf,
    pub plugins_dir: PathBuf,
    pub themes_dir: PathBuf,
    pub state_db: PathBuf,
    pub boot_lock: PathBuf,
    pub ipc_token: PathBuf,
    #[cfg_attr(target_os = "windows", allow(dead_code))]
    pub themed_clone_dir: PathBuf,
}

impl VoxcordPaths {
    pub fn resolve() -> Self {
        let (config_dir, data_dir) =
            if let Some(proj) = ProjectDirs::from("dev", "voxcord", "Voxcord") {
                (
                    proj.config_dir().to_path_buf(),
                    proj.data_local_dir().to_path_buf(),
                )
            } else {
                let fallback = std::env::current_dir()
                    .unwrap_or_else(|_| PathBuf::from("."))
                    .join(".voxcord");
                (fallback.clone(), fallback)
            };

        let certs_dir = data_dir.join("certs");
        Self {
            config_file: config_dir.join("config.toml"),
            ca_cert: certs_dir.join("ca.pem"),
            ca_key: certs_dir.join("ca.key"),
            plugins_dir: data_dir.join("plugins"),
            themes_dir: data_dir.join("themes"),
            state_db: data_dir.join("state.sqlite"),
            boot_lock: data_dir.join("boot.lock"),
            ipc_token: data_dir.join("ipc.token"),
            themed_clone_dir: data_dir.join("themed-phoenix"),
            data_dir,
        }
    }
}

/// Directory holding resources shipped with an installed Voxcord (built-in `plugins/` and
/// `themes/`): `Voxcord.app/Contents/Resources` on macOS, the install folder next to the
/// executables elsewhere. `None` when running from a dev checkout (`target/…`).
pub fn bundled_resources_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let exe_dir = exe.parent()?;
    let candidates = [
        exe_dir.join("../Resources"), // macOS app bundle: Contents/MacOS -> Contents/Resources
        exe_dir.to_path_buf(),        // Windows / Linux install folder
    ];
    candidates
        .into_iter()
        .find(|dir| dir.join("plugins").is_dir() || dir.join("themes").is_dir())
        .map(|dir| dir.canonicalize().unwrap_or(dir))
}
