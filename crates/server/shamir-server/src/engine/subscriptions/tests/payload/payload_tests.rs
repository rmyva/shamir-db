//! Storage-key identity oracles for the subscription payload builders:
//! snapshot and live records/keys derive their `key` from the source
//! storage-key bytes, never from a row `_id` field. Raw non-MessagePack
//! storage keys ride as `DVal::Binary`; MessagePack-encoded scalar keys
//! decode to their `DVal` scalar.

use std::sync::Arc;

use shamir_db::core::interner::Interner;
use shamir_db::engine::table::InternerReadView;
use shamir_db::types::value::QueryValue;
use shamir_query_types::read::FieldId;
use shamir_query_types::subscription_wire::{decode_subscription_data, SubscriptionData};
use shamir_query_types::write::DVal;
use shamir_tx::changefeed::RecordChange;
use shamir_tx::ChangeOp;

use crate::subscriptions::payload::{
    make_event_data, make_keys_data, make_snapshot_data, make_snapshot_keys_data,
};

fn interner_with_id_field() -> Arc<InternerReadView> {
    let interner = Interner::new();
    interner.touch_ind("_id").expect("intern _id field");
    Arc::new(InternerReadView::from_interner_for_test(interner))
}

fn change_with_key(key: Vec<u8>) -> RecordChange {
    RecordChange {
        table: "users".into(),
        key: bytes::Bytes::from(key),
        op: ChangeOp::Put,
        value: None,
    }
}

fn decoded_records_key(bytes: &[u8]) -> DVal {
    match decode_subscription_data(bytes).unwrap() {
        SubscriptionData::Records(record) => record.key,
        other => panic!("expected Records payload: {other:?}"),
    }
}

fn decoded_keys_key(bytes: &[u8]) -> DVal {
    match decode_subscription_data(bytes).unwrap() {
        SubscriptionData::Keys(record) => record.key,
        other => panic!("expected Keys payload: {other:?}"),
    }
}

#[test]
fn source_storage_key_raw_bytes_stay_raw_binary_for_records_and_keys() {
    let table = "users";
    let key = [0x11u8; 16];
    let change = change_with_key(key.to_vec());

    let live_records =
        make_event_data(&change, None, None, 7, 0, None).expect("live records encode");
    let live_keys =
        make_keys_data(table, &ChangeOp::Put, &key, 7, 0, None).expect("live keys encode");
    let snapshot_records = make_snapshot_data(table, &key, &QueryValue::Null, None, 0, None)
        .expect("snapshot records encode");
    let snapshot_keys =
        make_snapshot_keys_data(table, &key, 0, None).expect("snapshot keys encode");

    let expected = DVal::Binary(key.to_vec());
    assert_eq!(decoded_records_key(&live_records), expected);
    assert_eq!(decoded_records_key(&snapshot_records), expected);
    assert_eq!(decoded_keys_key(&live_keys), expected);
    assert_eq!(decoded_keys_key(&snapshot_keys), expected);
}

#[test]
fn snapshot_key_is_storage_key_not_id_field() {
    let table = "users";
    let key = [0x11u8; 16];
    let cell = interner_with_id_field();

    let no_id_value = QueryValue::Map(shamir_db::types::common::new_map());
    let records_no_id = make_snapshot_data(table, &key, &no_id_value, Some(&cell), 0, None)
        .expect("snapshot records encode");
    let keys_no_id = make_snapshot_keys_data(table, &key, 0, None).expect("snapshot keys encode");
    assert_eq!(
        decoded_records_key(&records_no_id),
        DVal::Binary(key.to_vec())
    );
    assert_eq!(decoded_keys_key(&keys_no_id), DVal::Binary(key.to_vec()));

    let mut row = shamir_db::types::common::new_map();
    row.insert("_id".to_owned(), QueryValue::Int(7));
    let int_id_value = QueryValue::Map(row);
    let records = make_snapshot_data(table, &key, &int_id_value, Some(&cell), 0, None)
        .expect("snapshot records encode");
    let keys = make_snapshot_keys_data(table, &key, 0, None).expect("snapshot keys encode");
    assert_eq!(decoded_records_key(&records), DVal::Binary(key.to_vec()));
    assert_eq!(decoded_keys_key(&keys), DVal::Binary(key.to_vec()));

    let mut expected_value = shamir_collections::TMap::default();
    expected_value.insert(FieldId::new(1).expect("field id 1"), DVal::Int(7));
    match decode_subscription_data(&records).unwrap() {
        SubscriptionData::Records(record) => {
            assert_eq!(record.key, DVal::Binary(key.to_vec()));
            assert_eq!(record.value, Some(DVal::Map(expected_value)));
        }
        other => panic!("expected Records payload: {other:?}"),
    }
}

#[test]
fn snapshot_and_live_agree_on_identity_for_same_row() {
    let table = "users";
    let ordinal = 5u64;
    let key = [0x11u8; 16];
    let value = QueryValue::Map(shamir_db::types::common::new_map());
    let change = change_with_key(key.to_vec());

    let snapshot_records = make_snapshot_data(table, &key, &value, None, ordinal, None)
        .expect("snapshot records encode");
    let snapshot_keys =
        make_snapshot_keys_data(table, &key, ordinal, None).expect("snapshot keys encode");
    let live_records = make_event_data(&change, Some(&value), None, 7, ordinal, None)
        .expect("live records encode");
    let live_keys =
        make_keys_data(table, &ChangeOp::Put, &key, 7, ordinal, None).expect("live keys encode");

    let binary_key = DVal::Binary(key.to_vec());
    assert_eq!(decoded_records_key(&snapshot_records), binary_key);
    assert_eq!(decoded_records_key(&live_records), binary_key);
    assert_eq!(decoded_keys_key(&snapshot_keys), binary_key);
    assert_eq!(decoded_keys_key(&live_keys), binary_key);

    let skey = rmp_serde::encode::to_vec("k").unwrap();
    let str_change = change_with_key(skey.clone());
    let str_snap_records = make_snapshot_data(table, &skey, &value, None, ordinal, None)
        .expect("snapshot records encode");
    let str_snap_keys =
        make_snapshot_keys_data(table, &skey, ordinal, None).expect("snapshot keys");
    let str_live_records = make_event_data(&str_change, Some(&value), None, 7, ordinal, None)
        .expect("live records encode");
    let str_live_keys =
        make_keys_data(table, &ChangeOp::Put, &skey, 7, ordinal, None).expect("live keys encode");

    let expected_string = DVal::String("k".into());
    assert_eq!(decoded_records_key(&str_snap_records), expected_string);
    assert_eq!(decoded_records_key(&str_live_records), expected_string);
    assert_eq!(decoded_keys_key(&str_snap_keys), expected_string);
    assert_eq!(decoded_keys_key(&str_live_keys), expected_string);
}
