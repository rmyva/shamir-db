//! OS service entry: reads from the configuration what the security crate
//! cannot know, then delegates to it.

use std::path::{Path, PathBuf};

use crate::boot::config::Config;
pub use crate::security::service::*;

#[cfg(windows)]
pub use super::windows_service;

/// Install the OS service for the server configured by `config`.
pub fn install(config: &Path, user: Option<&str>) -> anyhow::Result<()> {
    let writes = if cfg!(windows) {
        let loaded = Config::from_file(config)?;
        ServiceWrites {
            data_dir: Some(loaded.data_dir),
            log_file: loaded.logging.file.map(PathBuf::from),
        }
    } else {
        ServiceWrites::default()
    };
    crate::security::service::install(config, user, &writes)
}
