//! `K(F)` storage-key helper tests (FK1 §A) and the guest fault table
//! totality tests (FKD1 §4).

use shamir_query_types::wire::WireFaultCode;

use crate::write::dict::fault_table::{guest_fault_from_raw, guest_fault_kind, GuestFaultKind};
use crate::write::dict::storage_key::{
    is_canonical_key_width, storage_key, storage_key_id, StorageKeyError,
};

#[test]
fn storage_key_uses_smallest_le_width() {
    assert_eq!(storage_key(0), vec![0x00]);
    assert_eq!(storage_key(1), vec![0x01]);
    assert_eq!(storage_key(255), vec![0xff]);
    assert_eq!(storage_key(256), vec![0x00, 0x01]);
    assert_eq!(storage_key(300), vec![0x2c, 0x01]);
    assert_eq!(storage_key(65_536), vec![0x00, 0x00, 0x01, 0x00]);
    assert_eq!(
        storage_key(4_294_967_296),
        vec![0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00]
    );
    assert_eq!(storage_key(u64::MAX), vec![0xff; 8]);
}

#[test]
fn storage_key_id_decodes_canonical_widths_only() {
    assert_eq!(storage_key_id(&storage_key(300)), Ok(300));
    assert_eq!(storage_key_id(&storage_key(65_536)), Ok(65_536));
    assert_eq!(storage_key_id(&storage_key(u64::MAX)), Ok(u64::MAX));
    assert_eq!(
        storage_key_id(&[0x2c, 0x01, 0x00]),
        Err(StorageKeyError::BadWidth(3))
    );
    assert_eq!(
        storage_key_id(&[0x2c, 0x01, 0x00, 0x00, 0x00]),
        Err(StorageKeyError::BadWidth(5))
    );
    assert_eq!(storage_key_id(&[0x00]), Err(StorageKeyError::ZeroId));
    assert!(is_canonical_key_width(8));
    assert!(!is_canonical_key_width(3));
}

#[test]
fn every_wire_fault_code_maps_to_a_guest_kind() {
    for code in WireFaultCode::all() {
        let raw = code as u64;
        let kind = guest_fault_from_raw(raw).expect("every in-range code maps");
        assert_eq!(kind, guest_fault_kind(code));
        assert_eq!(kind, GuestFaultKind::DbError(code));
        assert_eq!(kind.kind_id(), 1);
        assert_eq!(kind.fault_code(), Some(raw));
    }
    assert!(guest_fault_from_raw(WireFaultCode::MAX_NUMBER + 1).is_none());
    assert!(guest_fault_from_raw(u64::MAX).is_none());
    assert_eq!(GuestFaultKind::BatchReferenceUnresolved.kind_id(), 2);
    assert_eq!(GuestFaultKind::BatchReferenceUnresolved.fault_code(), None);
    assert_eq!(GuestFaultKind::MalformedShape.kind_id(), 3);
}
