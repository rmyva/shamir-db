use super::{passing_staged, RecordId};

#[test]
fn passing_staged_preserves_vector_allocation() {
    let rows = vec![
        (RecordId([1; 16]), vec![1.0; 384]),
        (RecordId([2; 16]), vec![2.0; 384]),
    ];
    let second_ptr = rows[1].1.as_ptr();

    let rows = passing_staged(rows, |id| id == RecordId([2; 16]));

    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0, RecordId([2; 16]));
    assert_eq!(rows[0].1.as_ptr(), second_ptr);
}
