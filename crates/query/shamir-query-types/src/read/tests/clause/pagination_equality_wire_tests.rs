use crate::read::clause::limit::Pagination;
use crate::testing_alloc::count_allocations;
use crate::write::DVal;

fn after(key: Vec<DVal>) -> Pagination {
    Pagination::after(key, None)
}

#[test]
fn pagination_after_equality_preserves_numeric_wire_representations() {
    assert_eq!(
        after(vec![DVal::Int(1), DVal::Float(0.0)]),
        after(vec![DVal::Int(1), DVal::Float(0.0)])
    );
    assert_ne!(
        after(vec![DVal::Int(1), DVal::Float(0.0)]),
        after(vec![DVal::Int(1), DVal::Float(-0.0)])
    );

    let mut first = DVal::Map(Default::default());
    let mut reversed = DVal::Map(Default::default());
    if let DVal::Map(map) = &mut first {
        map.insert(crate::read::FieldId::new(1).unwrap(), DVal::Int(1));
        map.insert(crate::read::FieldId::new(2).unwrap(), DVal::Int(2));
    }
    if let DVal::Map(map) = &mut reversed {
        map.insert(crate::read::FieldId::new(2).unwrap(), DVal::Int(2));
        map.insert(crate::read::FieldId::new(1).unwrap(), DVal::Int(1));
    }
    assert_ne!(after(vec![first]), after(vec![reversed]));
}

#[test]
fn pagination_after_equality_does_not_allocate() {
    let left = after(vec![DVal::Int(7), DVal::String("value".into())]);
    let right = after(vec![DVal::Int(7), DVal::String("value".into())]);
    let (allocations, (forward, backward)) = count_allocations(|| (left == right, right == left));
    assert_eq!(allocations, 0, "comparison must not allocate");
    assert!(forward && backward);
}
