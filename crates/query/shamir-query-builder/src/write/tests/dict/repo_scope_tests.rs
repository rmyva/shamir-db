//! FK1-D §4/§2: builder-side repo dictionary scope + touch-retry lowering.

use std::cell::RefCell;

use shamir_query_types::read::{FieldId, ScopeTable};

use crate::write::dict::repo_scope::{
    lower_with_touch_retry, DictionaryTouch, RepoDictionaryScope,
};
use crate::write::field_dictionary::{DictError, FieldResolver};

fn fid(value: u64) -> FieldId {
    FieldId::new(value).unwrap()
}

const INC: [u8; 16] = [7; 16];

/// Records every touch call; replays a scripted reply.
struct ScriptedTouch {
    replies: Vec<Vec<(String, FieldId)>>,
    calls: RefCell<Vec<Vec<String>>>,
}

impl ScriptedTouch {
    fn new(replies: Vec<Vec<(String, FieldId)>>) -> Self {
        ScriptedTouch {
            replies,
            calls: RefCell::new(Vec::new()),
        }
    }
}

impl DictionaryTouch for ScriptedTouch {
    fn touch(&self, names: &[String]) -> Result<Vec<(String, FieldId)>, DictError> {
        self.calls.borrow_mut().push(names.to_vec());
        Ok(self.replies.first().cloned().unwrap_or_default())
    }
}

fn scope<'a>(entries: impl IntoIterator<Item = (u64, &'a str)>) -> RepoDictionaryScope {
    let owned: Vec<(u64, String)> = entries
        .into_iter()
        .map(|(id, name)| (id, name.to_owned()))
        .collect();
    RepoDictionaryScope::from_entries("repo", INC, &owned).unwrap()
}

#[test]
fn scope_tables_shape_is_exactly_one_repo_inc() {
    let s = scope([(1, "a")]);
    let tables: Vec<ScopeTable> = s.scope_tables();
    assert_eq!(tables.len(), 1);
    assert_eq!(tables[0].repo, "repo");
    assert_eq!(tables[0].incarnation, INC.to_vec());
    // An empty dictionary still projects its repo table — never a
    // placeholder-free empty set.
    let empty = RepoDictionaryScope::from_entries("repo", INC, &[] as &[(u64, &str)]).unwrap();
    assert_eq!(empty.scope_tables().len(), 1);
}

#[test]
fn field_resolver_lowers_known_and_refuses_unknown() {
    let s = scope([(1, "a"), (2, "b")]);
    assert_eq!(s.field("a"), Ok(fid(1)));
    assert_eq!(s.field("b"), Ok(fid(2)));
    assert_eq!(
        s.field("zzz"),
        Err(DictError::UnknownField("zzz".to_owned()))
    );
    assert_eq!(s.incarnation(), INC);
    assert_eq!(s.repo(), "repo");
    assert_eq!(s.watermark(), 0);
    assert_eq!(s.inner().len(), 2);
}

#[test]
fn lower_with_touch_retry_touches_once_and_succeeds() {
    let mut s = scope([(1, "a")]);
    let hook = ScriptedTouch::new(vec![vec![("b".to_owned(), fid(2))]]);
    let result = lower_with_touch_retry(&mut s, &["b"], &hook, |resolver| {
        let a = resolver.field("a")?;
        let b = resolver.field("b")?;
        Ok((a, b))
    })
    .unwrap();
    assert_eq!(result, (fid(1), fid(2)));
    // Exactly one touch, with exactly the missing set.
    let calls = hook.calls.borrow();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0], vec!["b".to_owned()]);
}

#[test]
fn second_miss_fails_closed_after_one_touch() {
    let mut s = scope([(1, "a")]);
    // The hook supplies nothing: the retry misses again and fails closed.
    let hook = ScriptedTouch::new(vec![vec![]]);
    let err = lower_with_touch_retry(&mut s, &["b", "c"], &hook, |resolver| {
        let a = resolver.field("a")?;
        let b = resolver.field("b")?;
        let _ = resolver.field("c")?;
        Ok((a, b))
    })
    .unwrap_err();
    assert_eq!(err, DictError::UnknownField("b".to_owned()));
    let calls = hook.calls.borrow();
    assert_eq!(calls.len(), 1);
    // Both requested spellings were touched in one roundtrip.
    assert_eq!(calls[0], vec!["b".to_owned(), "c".to_owned()]);
}

#[test]
fn other_errors_propagate_without_touch() {
    let mut s = scope([(1, "a")]);
    let hook = ScriptedTouch::new(vec![vec![("b".to_owned(), fid(2))]]);
    let err =
        lower_with_touch_retry::<()>(&mut s, &["b"], &hook, |_| Err(DictError::InvalidFieldId(9)))
            .unwrap_err();
    assert_eq!(err, DictError::InvalidFieldId(9));
    assert!(hook.calls.borrow().is_empty());
}

#[test]
fn from_entries_preserves_bijection() {
    let err = RepoDictionaryScope::from_entries("repo", INC, &[(1, "a"), (1, "b")]).unwrap_err();
    assert_eq!(err, DictError::DuplicateId(1));
    let err = RepoDictionaryScope::from_entries("repo", INC, &[(0, "a")]).unwrap_err();
    assert_eq!(err, DictError::InvalidFieldId(0));
    // Conflicting mapping for the same spelling is also refused.
    let err = RepoDictionaryScope::from_entries("repo", INC, &[(1, "a"), (2, "a")]).unwrap_err();
    assert_eq!(err, DictError::ConflictingMapping("a".to_owned()));
    // The typed-pairs constructor round-trips.
    let s = RepoDictionaryScope::from_pairs(
        "repo",
        INC,
        vec![("a".to_owned(), fid(1)), ("b".to_owned(), fid(2))],
    )
    .unwrap();
    assert_eq!(s.field("b"), Ok(fid(2)));
    // Sparse touch keeps the watermark (0) and resolves both spellings;
    // still-unresolved spellings form the fail-closed set.
    let mut s = scope([(1, "a")]);
    s.apply_touch(&[("b".to_owned(), fid(2))]).unwrap();
    assert_eq!(s.watermark(), 0);
    assert_eq!(s.field("b"), Ok(fid(2)));
    assert_eq!(
        s.missing_after_touch(&["a".to_owned(), "b".to_owned(), "c".to_owned()]),
        vec!["c".to_owned()]
    );
}
