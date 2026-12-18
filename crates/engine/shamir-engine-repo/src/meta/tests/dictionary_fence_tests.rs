use crate::changelog_store::write_domain::RepoWriteDomain;
use crate::meta::repo_identity::{DictionaryFence, RepoIdentity};

#[test]
fn fence_tracks_live_domain_and_durable_identity() {
    let identity = RepoIdentity {
        lineage_id: [7; 16],
        history_epoch: 3,
    };
    let domain = RepoWriteDomain::new("same-name");
    let same_domain = domain.clone();
    let original_token = domain.dictionary_incarnation(identity).unwrap();
    assert_eq!(
        original_token,
        same_domain.dictionary_incarnation(identity).unwrap()
    );
    assert_eq!(
        DictionaryFence::new(identity, original_token),
        DictionaryFence::new(
            identity,
            same_domain.dictionary_incarnation(identity).unwrap()
        )
    );

    let changed_epoch = RepoIdentity {
        history_epoch: 4,
        ..identity
    };
    let changed_token = domain.dictionary_incarnation(changed_epoch).unwrap();
    assert_ne!(original_token, changed_token);
    assert_eq!(
        changed_token,
        domain.dictionary_incarnation(changed_epoch).unwrap()
    );

    let replacement = RepoWriteDomain::new("same-name");
    assert_ne!(
        changed_token,
        replacement.dictionary_incarnation(changed_epoch).unwrap()
    );
}

#[test]
fn fence_rotates_when_lineage_changes() {
    let domain = RepoWriteDomain::new("lineage");
    let identity = RepoIdentity {
        lineage_id: [1; 16],
        history_epoch: 0,
    };
    let original = domain.dictionary_incarnation(identity).unwrap();
    let recreated = RepoIdentity {
        lineage_id: [2; 16],
        ..identity
    };
    assert_ne!(original, domain.dictionary_incarnation(recreated).unwrap());
}
