//! Deterministic seeds and mutations for the hostile-input suite. Valid
//! seeds come from the crate's own public encoder (`DumpWriter`); hostile
//! artifacts are assembled frame by frame with `encode_canonical` and
//! locally computed SHA-256 frame checksums, because the writer refuses
//! hostile states on purpose. No byte literal is hand-typed except named
//! format constants.

use std::io::Cursor;
use std::sync::OnceLock;

use sha2::{Digest, Sha256};
use shamir_sync::replication_seed::{
    encode_canonical, record_item, DatabaseItem, DumpScope, DumpWriter, Durability, EncryptionMode,
    IdentityItem, IdentityKind, LogicalDumpHeader, LogicalValue, PortableItem, RecordItem,
    RepositoryEngine, RepositoryItem, RepositoryVersion, SectionInventory, SectionKind,
    SectionRecord, TableItem, Trailer, TrailerSection,
};

/// One-element fixarray marker; nesting is built by repeating it.
const ONE_ELEMENT_FIXARRAY: u8 = 0x91;
/// MessagePack fixarray marker base (lengths 0..=15).
const FIXARRAY_BASE: u8 = 0x90;
/// MessagePack fixstr marker base (lengths 0..=31).
const FIXSTR_BASE: u8 = 0xa0;
/// LogicalValue::List tag as serialized into the 2-element envelope.
const LIST_TAG: &[u8] = b"list";
/// Scalar terminator closing every nested chain (smallest positive fixint).
const NESTED_TERMINATOR: u8 = 0x01;
/// Raw record-id width required by logical-import preflight.
pub(crate) const RECORD_KEY_LEN: usize = 16;
/// Frame wire overhead: 4-byte big-endian length plus SHA-256 checksum.
const FRAME_OVERHEAD: usize = 4 + 32;
/// Artifact magic; plain ASCII, not a hand-typed hex literal.
const MAGIC: &[u8; 8] = b"SDBLDMP\n";
const VERSION: u16 = 1;
const SUPPORTED_FLAGS: u16 = 0;

/// Fixed-seed xorshift64*; no external crate.
pub(crate) struct Xorshift64(u64);

impl Xorshift64 {
    pub(crate) const fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub(crate) fn next_u64(&mut self) -> u64 {
        let mut state = self.0;
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        self.0 = state;
        state.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    pub(crate) fn byte(&mut self) -> u8 {
        (self.next_u64() >> 24) as u8
    }

    pub(crate) fn blob(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| self.byte()).collect()
    }
}

fn database_item() -> DatabaseItem {
    DatabaseItem {
        name: "app".into(),
        owner: Some("svc".into()),
        group: None,
        mode: 0o644,
        settings: Vec::new(),
    }
}

fn identity_item() -> IdentityItem {
    IdentityItem {
        logical_name: "svc".into(),
        kind: IdentityKind::User,
        disabled_on_import: true,
    }
}

fn repository_item() -> RepositoryItem {
    RepositoryItem {
        name: "app/main".into(),
        engine: RepositoryEngine::Hybrid,
        durability: Durability::Durable,
        owner: None,
        group: None,
        mode: 0o600,
    }
}

fn table_item() -> TableItem {
    TableItem {
        repository: "app/main".into(),
        name: "rows".into(),
        enable_indexes: true,
        schema_version: 1,
        schema: LogicalValue::Null,
        schema_validator: None,
        buffer_ttl_ms: None,
        buffer_settings: None,
        retention: None,
        owner: None,
        group: None,
        mode: 0o600,
    }
}

fn record(key_byte: u8) -> RecordItem {
    record_item(
        "app/main".into(),
        "rows".into(),
        vec![key_byte; RECORD_KEY_LEN],
        LogicalValue::Map(vec![("v".into(), LogicalValue::Int(1))]),
    )
}

fn header(scope: DumpScope, expected: &[(SectionKind, u64)]) -> LogicalDumpHeader {
    LogicalDumpHeader {
        format_version: 1,
        required_features: Vec::new(),
        source_storage_epoch: Some(1),
        application_schema_version: None,
        snapshot_instant: 1,
        repository_versions: vec![RepositoryVersion {
            repository: "app/main".into(),
            version: 1,
        }],
        scope,
        encryption: EncryptionMode::None,
        sections: expected
            .iter()
            .map(|(section, count)| SectionInventory {
                section: *section,
                expected_items: Some(*count),
            })
            .collect(),
    }
}

pub(crate) fn write_artifact(
    artifact_header: LogicalDumpHeader,
    sections: &[(SectionKind, Vec<PortableItem>)],
) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut writer = DumpWriter::new(&mut bytes, artifact_header).expect("preamble writes");
    for (section, items) in sections {
        writer.start_section(*section).expect("section starts");
        for item in items {
            writer.write_item(item).expect("item writes");
        }
        writer.end_section().expect("section ends");
    }
    writer.finish().expect("trailer writes");
    bytes
}

fn importable_scope() -> DumpScope {
    DumpScope {
        repository: None,
        table: None,
        schema_only: false,
        include_artifacts: false,
    }
}

fn importable_sections(keys: &[u8]) -> Vec<(SectionKind, Vec<PortableItem>)> {
    let records = keys.iter().map(|key| PortableItem::Record(record(*key)));
    vec![
        (
            SectionKind::Identities,
            vec![PortableItem::Identity(identity_item())],
        ),
        (
            SectionKind::Database,
            vec![PortableItem::Database(database_item())],
        ),
        (
            SectionKind::Repositories,
            vec![PortableItem::Repository(repository_item())],
        ),
        (SectionKind::Tables, vec![PortableItem::Table(table_item())]),
        (SectionKind::PortableSchemas, Vec::new()),
        (SectionKind::ValidatorsAndFunctions, Vec::new()),
        (SectionKind::GuestWasmModules, Vec::new()),
        (SectionKind::Bindings, Vec::new()),
        (SectionKind::IndexDescriptors, Vec::new()),
        (SectionKind::Acls, Vec::new()),
        (SectionKind::Records, records.collect()),
        (SectionKind::End, Vec::new()),
    ]
}

fn importable_header(expected: &[(SectionKind, u64)]) -> LogicalDumpHeader {
    header(importable_scope(), expected)
}

fn expected_of(sections: &[(SectionKind, Vec<PortableItem>)]) -> Vec<(SectionKind, u64)> {
    sections
        .iter()
        .map(|(section, items)| (*section, items.len() as u64))
        .collect()
}

/// Valid importable artifact with one record; written by the public encoder.
pub(crate) fn seed_full() -> &'static Vec<u8> {
    static SEED: OnceLock<Vec<u8>> = OnceLock::new();
    SEED.get_or_init(|| {
        let sections = importable_sections(&[1]);
        write_artifact(importable_header(&expected_of(&sections)), &sections)
    })
}

/// Valid artifact without records (empty Records and End sections).
pub(crate) fn seed_schema_like() -> &'static Vec<u8> {
    static SEED: OnceLock<Vec<u8>> = OnceLock::new();
    SEED.get_or_init(|| {
        let sections = importable_sections(&[]);
        write_artifact(importable_header(&expected_of(&sections)), &sections)
    })
}

/// Frame wire bytes with a correct sequence-bound checksum.
fn frame(sequence: u64, payload: &[u8]) -> Vec<u8> {
    let mut wire = Vec::with_capacity(payload.len() + FRAME_OVERHEAD);
    wire.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    wire.extend_from_slice(payload);
    let mut checksum = Sha256::new();
    checksum.update(sequence.to_be_bytes());
    checksum.update((payload.len() as u32).to_be_bytes());
    checksum.update(payload);
    wire.extend_from_slice(&checksum.finalize());
    wire
}

/// Manual assembler mirroring the public writer's frame semantics, for
/// hostile artifacts the writer deliberately refuses to produce.
/// `lie_trailer` writes `u64::MAX` totals and a zero prefix digest.
fn assemble(
    artifact_header: LogicalDumpHeader,
    sections: &[(SectionKind, Vec<PortableItem>)],
    lie_trailer: bool,
) -> Vec<u8> {
    let header_bytes = encode_canonical(&artifact_header).expect("header encodes");
    let mut out = Vec::new();
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&VERSION.to_be_bytes());
    out.extend_from_slice(&SUPPORTED_FLAGS.to_be_bytes());
    out.extend_from_slice(&(header_bytes.len() as u32).to_be_bytes());
    out.extend_from_slice(&header_bytes);
    let header_checksum: [u8; 32] = Sha256::digest(&header_bytes).into();
    out.extend_from_slice(&header_checksum);
    let mut prefix = Sha256::new();
    prefix.update(&out);
    let mut sequence = 0u64;
    let mut items = 0u64;
    let mut bytes = out.len() as u64;
    let mut reports = Vec::new();
    for (index, (section, group)) in sections.iter().enumerate() {
        let expected = artifact_header.sections[index].expected_items;
        let start = encode_canonical(&SectionRecord::<PortableItem>::Start {
            section: *section,
            expected_items: expected,
        })
        .expect("start encodes");
        let wire = frame(sequence, &start);
        prefix.update(&wire);
        sequence += 1;
        bytes += wire.len() as u64;
        out.extend_from_slice(&wire);
        let mut digest = Sha256::new();
        for item in group {
            let payload = encode_canonical(&SectionRecord::Item {
                section: *section,
                item: item.clone(),
            })
            .expect("item encodes");
            digest.update(&payload);
            let wire = frame(sequence, &payload);
            prefix.update(&wire);
            sequence += 1;
            items += 1;
            bytes += wire.len() as u64;
            out.extend_from_slice(&wire);
        }
        let count = group.len() as u64;
        let section_digest: [u8; 32] = digest.finalize().into();
        let end = encode_canonical(&SectionRecord::<PortableItem>::End {
            section: *section,
            actual_items: count,
            digest: section_digest,
        })
        .expect("end encodes");
        let wire = frame(sequence, &end);
        prefix.update(&wire);
        sequence += 1;
        bytes += wire.len() as u64;
        out.extend_from_slice(&wire);
        reports.push(TrailerSection {
            section: *section,
            items: count,
            digest: section_digest,
        });
    }
    let trailer = if lie_trailer {
        Trailer {
            preceding_frames: u64::MAX,
            preceding_items: u64::MAX,
            preceding_sections: u64::MAX,
            sections: Vec::new(),
            preceding_bytes: u64::MAX,
            prefix_sha256: [0u8; 32],
        }
    } else {
        Trailer {
            preceding_frames: sequence,
            preceding_items: items,
            preceding_sections: reports.len() as u64,
            sections: reports,
            preceding_bytes: bytes,
            prefix_sha256: prefix.finalize().into(),
        }
    };
    let payload = encode_canonical(&trailer).expect("trailer encodes");
    out.extend_from_slice(&frame(sequence, &payload));
    out
}

/// Two identical record keys in one table (duplicate-key refusal case).
pub(crate) fn duplicate_keys() -> Vec<u8> {
    let sections = importable_sections(&[1, 1]);
    assemble(importable_header(&expected_of(&sections)), &sections, false)
}

/// Strictly decreasing record keys in one table (out-of-order refusal case).
pub(crate) fn out_of_order_keys() -> Vec<u8> {
    let sections = importable_sections(&[3, 2]);
    assemble(importable_header(&expected_of(&sections)), &sections, false)
}

/// Schema-only header carrying record items; the import must refuse it.
/// The stream verifier rejects a record item under a schema-only scope while
/// the artifact is verified, before `check_header` runs, so the typed refusal
/// is `Artifact`.
pub(crate) fn schema_only_with_records() -> Vec<u8> {
    let sections = importable_sections(&[1]);
    let mut scope = importable_scope();
    scope.schema_only = true;
    assemble(header(scope, &expected_of(&sections)), &sections, false)
}

/// Header and section start declare `expected` Records while the section
/// closes with one item; the reader must refuse the mismatch. Production
/// has no explicit record-count cap (only `u64` overflow checks in the
/// stream state), so hostile values are arbitrary large counts, exercised
/// at 0, `u32::MAX` and `u64::MAX`.
pub(crate) fn declared_record_count(expected: u64) -> Vec<u8> {
    let sections = importable_sections(&[1]);
    let mut expected_counts = expected_of(&sections);
    for entry in &mut expected_counts {
        if entry.0 == SectionKind::Records {
            entry.1 = expected;
        }
    }
    assemble(importable_header(&expected_counts), &sections, false)
}

/// Valid artifact whose trailer totals and prefix digest are lies.
pub(crate) fn lying_trailer() -> Vec<u8> {
    let sections = importable_sections(&[1]);
    assemble(importable_header(&expected_of(&sections)), &sections, true)
}

/// Well-formed canonical MessagePack generic nesting `depth` arrays deep
/// with a scalar terminator, inside valid frame checksums.
pub(crate) fn deeply_nested(depth: usize) -> Vec<u8> {
    let seed = seed_full();
    let header_length = u32::from_be_bytes(seed[12..16].try_into().expect("header length"));
    let mut artifact = seed[..16 + header_length as usize + 32].to_vec();
    artifact.extend(frame(0, &nested_value_bytes(depth)));
    artifact
}

/// Well-formed generic nested canonical MessagePack bytes: `depth`
/// one-element fixarrays around one scalar terminator; built directly,
/// never encoded, so fixture construction cannot panic.
pub(crate) fn nested_value_bytes(depth: usize) -> Vec<u8> {
    let mut bytes = vec![ONE_ELEMENT_FIXARRAY; depth];
    bytes.push(NESTED_TERMINATOR);
    bytes
}

/// `depth` nested one-element `LogicalValue::List` values around a public-
/// encoder scalar terminal. Wire shape per list (named marker parts): a
/// 2-element envelope array of the "list" tag fixstr and a one-element
/// array. MessagePack container depth is `2 * depth + 1` (terminal
/// envelope counts as the last array; fixstr and bin are not containers).
pub(crate) fn nested_logical_value_bytes(depth: usize) -> Vec<u8> {
    let terminal = shamir_sync::replication_seed::encode_value(&LogicalValue::Int(1))
        .expect("terminal encodes");
    let envelope_marker = FIXARRAY_BASE + 2;
    let tag_marker = FIXSTR_BASE + LIST_TAG.len() as u8;
    let elements_marker = FIXARRAY_BASE + 1;
    let mut bytes = Vec::with_capacity(depth * (3 + LIST_TAG.len()) + terminal.len());
    for _ in 0..depth {
        bytes.push(envelope_marker);
        bytes.push(tag_marker);
        bytes.extend_from_slice(LIST_TAG);
        bytes.push(elements_marker);
    }
    bytes.extend_from_slice(&terminal);
    bytes
}

/// Splices a big-endian u32 into the seed at `offset`.
pub(crate) fn splice_u32(seed: &[u8], offset: usize, value: u32) -> Vec<u8> {
    let mut mutated = seed.to_vec();
    mutated[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
    mutated
}

/// Replaces one byte at `offset`.
pub(crate) fn replace_byte(seed: &[u8], offset: usize, byte: u8) -> Vec<u8> {
    let mut mutated = seed.to_vec();
    mutated[offset] = byte;
    mutated
}

/// Every proper prefix of the seed (full artifact dropped, EOF refused).
pub(crate) fn prefixes(seed: &[u8]) -> Vec<Vec<u8>> {
    (0..seed.len()).map(|end| seed[..end].to_vec()).collect()
}

/// Byte replacements at a stride chosen by the caller over the whole seed;
/// skips offsets whose byte already equals the replacement, so every case
/// changes the input. Returns each mutation's actual offset next to the
/// mutated bytes.
pub(crate) fn replacements(seed: &[u8], stride: usize, byte: u8) -> Vec<(usize, Vec<u8>)> {
    (0..seed.len())
        .step_by(stride)
        .filter(|offset| seed[*offset] != byte)
        .map(|offset| (offset, replace_byte(seed, offset, byte)))
        .collect()
}

/// Reads the seed through the public reader, returning items and header.
pub(crate) fn read_items(bytes: &[u8]) -> (LogicalDumpHeader, Vec<PortableItem>) {
    let mut reader =
        shamir_sync::replication_seed::DumpReader::new(Cursor::new(bytes)).expect("seed opens");
    let artifact_header = reader.header().clone();
    let mut items = Vec::new();
    while let Some(item) = reader.next_item().expect("seed streams") {
        items.push(item);
    }
    (artifact_header, items)
}
