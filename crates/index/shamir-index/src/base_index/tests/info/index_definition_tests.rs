use crate::base_index::index_definition::IndexDefinition;
use crate::base_index::index_info_item::IndexInfoItem;
use shamir_types::codecs::basic::postcard;

#[test]
fn test_index_definition_creation() {
    let def = IndexDefinition::new(1001, vec![IndexInfoItem::new(vec![1])]);
    assert_eq!(def.name_interned, 1001);
    assert_eq!(def.paths.len(), 1);
}

#[test]
fn test_index_definition_postcard() {
    let def = IndexDefinition::new(1002, vec![IndexInfoItem::new(vec![1, 2])]);
    let serialized = postcard::to_bytes(&def).unwrap();
    let deserialized: IndexDefinition = postcard::from_bytes(&serialized, 4096).unwrap();
    assert_eq!(def, deserialized);
}

#[test]
fn test_index_definition_roundtrip() {
    let def = IndexDefinition::new(
        1003,
        vec![
            IndexInfoItem::new(vec![1, 2]),
            IndexInfoItem::new(vec![3, 4, 5]),
        ],
    );

    let bytes = postcard::to_bytes(&def).unwrap();
    let deserialized: IndexDefinition = postcard::from_bytes(&bytes, 4096).unwrap();
    assert_eq!(def, deserialized);
}

#[test]
fn test_index_definition_zero_copy() {
    let def = IndexDefinition::new(1004, vec![IndexInfoItem::new(vec![10, 20, 30])]);

    let bytes = postcard::to_bytes(&def).unwrap();
    let def2 = postcard::from_bytes::<IndexDefinition>(&bytes, 4096).unwrap();
    assert_eq!(def2.name_interned, 1004);
    assert_eq!(def2.paths.len(), 1);
    assert_eq!(&def2.paths[0].path[..], &[10, 20, 30]);
}
