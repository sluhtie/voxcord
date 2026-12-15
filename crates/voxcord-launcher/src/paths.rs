//! Standard cross-platform filesystem layout for Voxcord (`docs/architecture/overview.md`).

use std::path::PathBuf;

use directories::ProjectDirs;

/// Resolved standard directories for a Voxcord installation.
#[derive(Debug, Clone)]
pub struct VoxcordPaths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub ca_cert: PathBuf,
    pub ca_key: PathBuf,
    pub plugins_dir: PathBuf,
    pub state_db: PathBuf,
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
            ca_cert: certs_dir.join("ca.pem"),
            ca_key: certs_dir.join("ca.key"),
            plugins_dir: data_dir.join("plugins"),
            state_db: data_dir.join("state.sqlite"),
            config_dir,
            data_dir,
        }
    }
}
