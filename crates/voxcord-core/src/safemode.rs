//! Safe Mode boot counter (`boot.lock`) preventing boot loops (`docs/architecture/layer-0-loader.md`).

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Number of consecutive incomplete launches before Safe Mode activates automatically.
pub const SAFE_MODE_THRESHOLD: u32 = 3;

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct BootLockState {
    consecutive_failures: u32,
}

/// Manages the `boot.lock` file across startup and clean shutdown.
#[derive(Debug, Clone)]
pub struct SafeModeGuard {
    lock_path: PathBuf,
    safe_mode_active: bool,
    consecutive_failures: u32,
}

impl SafeModeGuard {
    /// Records the start of a launch attempt and determines whether Safe Mode should activate.
    pub fn begin_boot(lock_path: impl AsRef<Path>) -> Self {
        let lock_path = lock_path.as_ref().to_path_buf();
        let env_forced = std::env::var("VOXCORD_SAFE_MODE")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false);

        let mut state: BootLockState = fs::read_to_string(&lock_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();

        let prior_failures = state.consecutive_failures;
        let safe_mode_active = env_forced || prior_failures >= SAFE_MODE_THRESHOLD;

        // Increment before running; cleared once `mark_healthy()` runs.
        state.consecutive_failures = state.consecutive_failures.saturating_add(1);
        if let Some(parent) = lock_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string(&state) {
            let _ = fs::write(&lock_path, json);
        }

        Self {
            lock_path,
            safe_mode_active,
            consecutive_failures: prior_failures,
        }
    }

    /// Returns `true` if Safe Mode is active (plugins & hooks must stay disabled; `NoTrack` remains on).
    pub fn is_safe_mode(&self) -> bool {
        self.safe_mode_active
    }

    /// Returns the number of consecutive prior failed boots recorded before this launch.
    pub fn prior_failures(&self) -> u32 {
        self.consecutive_failures
    }

    /// Marks the current session as healthy, resetting the failure counter to 0.
    pub fn mark_healthy(&self) {
        let _ = fs::remove_file(&self.lock_path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enters_safe_mode_after_three_unhealthy_boots_and_recovers() {
        let path = std::env::temp_dir().join(format!("voxcord-boot-{}.lock", std::process::id()));
        let _ = fs::remove_file(&path);

        for attempt in 0..SAFE_MODE_THRESHOLD {
            let g = SafeModeGuard::begin_boot(&path);
            assert!(
                !g.is_safe_mode(),
                "attempt {attempt} should not be safe mode"
            );
        }

        // 4th launch after 3 consecutive failures triggers Safe Mode
        let g4 = SafeModeGuard::begin_boot(&path);
        assert!(g4.is_safe_mode());
        assert_eq!(g4.prior_failures(), SAFE_MODE_THRESHOLD);

        // Marking healthy clears lock
        g4.mark_healthy();
        let g5 = SafeModeGuard::begin_boot(&path);
        assert!(!g5.is_safe_mode());
        g5.mark_healthy();
    }
}
