//! `check`: everything a start refuses about the settings, without starting.

use crate::config::{Config, ConfigError};

impl Config {
    /// Read-only. Opens no data directory, binds no port and creates nothing.
    pub fn check_for_start(&self) -> Result<(), ConfigError> {
        self.validate_for_launch()?;
        let (cert, key) = (&self.tls.cert_path, &self.tls.key_path);
        if cert.exists() != key.exists() {
            return Err(ConfigError::Validation(format!(
                "tls material is half-present: cert_path exists = {}, key_path exists = {}",
                cert.exists(),
                key.exists()
            )));
        }
        if let Some(file) = &self.logging.file {
            crate::logging::validate_sink_path(std::path::Path::new(file), &self.data_dir)
                .map_err(|e| ConfigError::Validation(format!("logging.file: {e}")))?;
        }
        Ok(())
    }
}
