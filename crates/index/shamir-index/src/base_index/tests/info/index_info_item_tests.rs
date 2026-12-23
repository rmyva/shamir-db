use crate::base_index::index_info_item::IndexInfoItem;
use shamir_types::codecs::basic::postcard;

#[test]
fn test_index_info_item_creation() {
    let item = IndexInfoItem::new(vec![1, 2, 3]);
    assert_eq!(item.path, vec![1, 2, 3]);
}

#[test]
fn test_index_info_item_postcard() {
    let item = IndexInfoItem {
        path: vec![1, 2, 3],
    };

    let serialized = postcard::to_bytes(&item).unwrap();
    let deserialized: IndexInfoItem = postcard::from_bytes(&serialized, 4096).unwrap();

    assert_eq!(deserialized, item);
}

#[test]
fn test_index_info_item_roundtrip() {
    let item = IndexInfoItem {
        path: vec![1, 2, 3, 4, 5],
    };

    let bytes = postcard::to_bytes(&item).unwrap();
    let deserialized: IndexInfoItem = postcard::from_bytes(&bytes, 4096).unwrap();
    assert_eq!(deserialized, item);
}

#[test]
fn test_index_info_item_zero_copy() {
    let item = IndexInfoItem {
        path: vec![10, 20, 30],
    };

    let bytes = postcard::to_bytes(&item).unwrap();
    let item2 = postcard::from_bytes::<IndexInfoItem>(&bytes, 4096).unwrap();
    assert_eq!(&item2.path[..], &[10, 20, 30]);
}
