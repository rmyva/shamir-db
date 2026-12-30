use super::super::projection::binding_refusal;

/// Persisted transforms always come with a schema, whose own check answers
/// first, so the transform half of the rule is pinned here.
#[test]
fn bindings_and_transforms_are_each_refused_alone() {
    assert_eq!(binding_refusal(false, false), None);
    for (bindings, transforms) in [(true, false), (false, true), (true, true)] {
        assert_eq!(
            binding_refusal(bindings, transforms),
            Some("logical-export validator/FK/transform bindings are not implemented"),
            "bindings={bindings} transforms={transforms}"
        );
    }
}
