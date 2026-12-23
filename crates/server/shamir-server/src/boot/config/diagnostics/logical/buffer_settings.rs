//! A table's stored buffer configuration as a logical dump carries it:
//! `buffer_ttl_ms` and, when that alone does not say it, `buffer_settings`.

use shamir_db::storage::storage_membuffer::MemBufferConfig;
use shamir_sync::replication_seed::TableBufferSettings;

/// The two dump members of a stored configuration.
pub(super) fn to_dump(
    stored: Option<&MemBufferConfig>,
) -> (Option<u64>, Option<TableBufferSettings>) {
    let Some(config) = stored else {
        return (None, None);
    };
    let settings = settings_of(config);
    let settings = (!ttl_says_it(config.ttl_ms, &settings)).then_some(settings);
    (config.ttl_ms, settings)
}

/// The configuration to store; `None` when the table had none. Refuses what
/// the writer never produces and what this platform cannot hold.
pub(super) fn from_dump(
    ttl_ms: Option<u64>,
    settings: Option<TableBufferSettings>,
) -> Result<Option<MemBufferConfig>, &'static str> {
    let Some(settings) = settings else {
        return Ok(ttl_ms.map(|ttl| MemBufferConfig {
            ttl_ms: Some(ttl),
            ..MemBufferConfig::default()
        }));
    };
    if ttl_says_it(ttl_ms, &settings) {
        return Err("noncanonical buffer settings: the buffer TTL alone says them");
    }
    let size = |value: u64| {
        usize::try_from(value).map_err(|_| "a buffer setting does not fit this platform")
    };
    Ok(Some(MemBufferConfig {
        max_bytes: size(settings.max_bytes)?,
        max_entries: size(settings.max_entries)?,
        ttl_ms,
        flush_interval_ms: settings.flush_interval_ms,
        flush_batch_size: size(settings.flush_batch_size)?,
    }))
}

fn settings_of(config: &MemBufferConfig) -> TableBufferSettings {
    TableBufferSettings {
        max_bytes: config.max_bytes as u64,
        max_entries: config.max_entries as u64,
        flush_interval_ms: config.flush_interval_ms,
        flush_batch_size: config.flush_batch_size as u64,
    }
}

/// What a dump with only `buffer_ttl_ms` means: that TTL over the defaults.
fn ttl_says_it(ttl_ms: Option<u64>, settings: &TableBufferSettings) -> bool {
    ttl_ms.is_some() && *settings == settings_of(&MemBufferConfig::default())
}
