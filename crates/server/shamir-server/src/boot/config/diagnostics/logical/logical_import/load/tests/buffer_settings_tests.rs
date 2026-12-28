use shamir_db::storage::storage_membuffer::MemBufferConfig;

use super::super::super::super::buffer_settings::{from_dump, to_dump};

fn through_a_dump(config: MemBufferConfig) -> MemBufferConfig {
    let (ttl_ms, settings) = to_dump(Some(&config));
    from_dump(ttl_ms, settings)
        .expect("what the writer produces is accepted")
        .expect("a stored configuration stays stored")
}

#[test]
fn every_live_member_of_a_stored_configuration_is_carried() {
    let sized = MemBufferConfig {
        max_bytes: 8 << 20,
        max_entries: 777,
        ttl_ms: Some(9_000),
        ..MemBufferConfig::default()
    };
    for config in [sized, MemBufferConfig::default()] {
        let read = through_a_dump(config.clone());
        assert_eq!(read.max_bytes, config.max_bytes);
        assert_eq!(read.max_entries, config.max_entries);
        assert_eq!(read.ttl_ms, config.ttl_ms);
    }
}

/// A stored configuration of an embedded write-back store differs from the
/// defaults only in its flush knobs; a dump carries the three live members
/// only, so such a configuration imports at the storage defaults.
#[test]
fn an_embedded_stores_flush_knobs_do_not_travel() {
    let written_back = MemBufferConfig {
        flush_interval_ms: 250,
        flush_batch_size: 17,
        ..MemBufferConfig::default()
    };
    let read = through_a_dump(written_back);
    assert_eq!(
        format!("{read:?}"),
        format!("{:?}", MemBufferConfig::default())
    );
}

/// A TTL over the defaults keeps the earlier shape; saying it twice is refused.
#[test]
fn a_ttl_over_the_defaults_has_one_form() {
    let ttl_only = MemBufferConfig {
        ttl_ms: Some(5_000),
        ..MemBufferConfig::default()
    };
    assert_eq!(to_dump(Some(&ttl_only)), (Some(5_000), None));
    let (_, defaults) = to_dump(Some(&MemBufferConfig::default()));
    assert!(defaults.is_some());
    assert!(from_dump(Some(5_000), defaults).is_err());
    assert_eq!(to_dump(None), (None, None));
}
