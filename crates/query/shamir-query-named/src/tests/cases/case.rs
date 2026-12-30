//! One named request, its fixed dictionaries and the check of its bytes.

use std::fs::read_to_string;
use std::rc::Rc;
use std::sync::LazyLock;

use serde_json::Value;
use shamir_query_builder::dict::{DictError, FieldResolver};
use shamir_query_types::batch::{BatchOp, BatchRequest, QueryEntry};
use shamir_query_types::read::{FieldId, OpSlot, ScopeTable};
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::wire::preflight::decode_db_request;
use shamir_query_types::wire::DbRequest;

use crate::{parse, NamedRequest, Names, RepoNames, Wanted};

/// The second repository of the fixed dictionaries, beside `main`.
pub(in crate::tests) const SECOND: &str = "second";

/// Field names of `main` and their ids, of every width a storage key has.
const FIELDS: [(&str, u64); 20] = [
    ("id", 1),
    ("name", 2),
    ("age", 3),
    ("email", 4),
    ("address", 5),
    ("tags", 6),
    ("total", 7),
    ("body", 8),
    ("$fn", 9),
    ("$i64", 10),
    ("_version", 11),
    ("_ts", 12),
    ("records", 13),
    ("count", 14),
    ("_id", 15),
    ("$query", 16),
    ("path", 17),
    ("note", 18),
    ("city", 300),
    ("zip", 70_000),
];

/// The ids of the second repository are those of `main` plus this.
const SECOND_OFFSET: u64 = 1 << 33;

/// A dictionary the builder resolves names with.
#[derive(Clone, Copy)]
pub(in crate::tests) struct Dictionary(&'static str);

pub(in crate::tests) const MAIN_NAMES: Dictionary = Dictionary("main");
pub(in crate::tests) const SECOND_NAMES: Dictionary = Dictionary(SECOND);

impl Dictionary {
    /// The dictionary of a repository, if it has one.
    pub(in crate::tests) fn of(repo: &str) -> Option<Dictionary> {
        match repo {
            "main" => Some(MAIN_NAMES),
            SECOND => Some(SECOND_NAMES),
            _ => None,
        }
    }

    /// The name of a field id.
    pub(in crate::tests) fn name(self, id: u64) -> Option<&'static str> {
        let mut names = FIELDS.iter().map(|(name, _)| *name);
        names.find(|name| self.id(name) == Some(id))
    }

    pub(in crate::tests) fn id(self, name: &str) -> Option<u64> {
        let (_, id) = FIELDS.iter().find(|(known, _)| *known == name)?;
        match self.0 {
            "main" => Some(*id),
            SECOND => Some(*id + SECOND_OFFSET),
            _ => None,
        }
    }

    pub(in crate::tests) fn field(self, name: &str) -> FieldId {
        self.id(name).and_then(FieldId::new).unwrap()
    }

    pub(in crate::tests) fn incarnation(self) -> [u8; 16] {
        [if self.0 == SECOND { 9 } else { 7 }; 16]
    }

    pub(in crate::tests) fn rc(self) -> Rc<dyn FieldResolver> {
        Rc::new(self)
    }

    pub(in crate::tests) fn scope(self) -> ScopeTable {
        ScopeTable {
            repo: self.0.to_owned(),
            incarnation: self.incarnation().to_vec(),
        }
    }
}

impl FieldResolver for Dictionary {
    fn field(&self, name: &str) -> Result<FieldId, DictError> {
        self.id(name)
            .and_then(FieldId::new)
            .ok_or_else(|| DictError::UnknownField(name.to_owned()))
    }
}

/// What the caller of the crate does between the two steps: ids for exactly
/// the names that were asked for, and no others.
pub(in crate::tests) fn names_for(wanted: &Wanted) -> Names {
    let mut names = Names::new();
    for (repo, fields) in &wanted.repos {
        let Some(dictionary) = Dictionary::of(repo) else {
            continue;
        };
        let ids = fields
            .keys()
            .filter_map(|name| Some((name.clone(), dictionary.id(name)?)));
        names.insert(repo.clone(), RepoNames::new(dictionary.incarnation(), ids));
    }
    names
}

#[derive(Debug)]
pub(in crate::tests) enum Expected {
    /// What the builder makes of the same request.
    Request(Box<DbRequest>),
    /// The bytes of a shared vector of the wire dictionary.
    Vector(&'static str),
}

#[derive(Debug)]
pub(in crate::tests) struct Case {
    pub(in crate::tests) name: &'static str,
    pub(in crate::tests) named: String,
    pub(in crate::tests) expected: Expected,
}

impl Case {
    pub(in crate::tests) fn request(name: &'static str, named: &str, expected: DbRequest) -> Self {
        Self {
            name,
            named: named.to_owned(),
            expected: Expected::Request(Box::new(expected)),
        }
    }

    /// A request whose bytes are the vector `name`.
    pub(in crate::tests) fn vector(name: &'static str, named: &str) -> Self {
        Self {
            name,
            named: named.to_owned(),
            expected: Expected::Vector(name),
        }
    }

    /// `queries` in an `execute` request, against a batch of the builder that
    /// declares `scopes`.
    pub(in crate::tests) fn batch(
        name: &'static str,
        queries: &str,
        scopes: &[Dictionary],
        batch: BatchRequest,
    ) -> Self {
        let scopes = scopes.iter().map(|dictionary| dictionary.scope()).collect();
        Self::request(
            name,
            &request_of(queries),
            DbRequest::Execute {
                query_version: 5,
                db: "app".to_owned(),
                batch: batch.with_scopes(scopes),
            },
        )
    }

    /// One operation alone in a batch.
    pub(in crate::tests) fn operation(
        name: &'static str,
        entry: &str,
        scopes: &[Dictionary],
        op: BatchOp,
    ) -> Self {
        let entry_of = QueryEntry {
            op,
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        };
        let batch = BatchRequest::default()
            .with_id(1)
            .with_query(OpSlot(0), entry_of);
        Self::batch(name, &format!("{{\"a\": {entry}}}"), scopes, batch)
    }

    pub(in crate::tests) fn parse(&self) -> NamedRequest {
        parse(self.named.as_bytes()).unwrap_or_else(|error| panic!("{}: {error}", self.name))
    }

    pub(in crate::tests) fn encode(&self) -> Vec<u8> {
        let request = self.parse();
        request
            .encode(&names_for(request.wanted()))
            .unwrap_or_else(|error| panic!("{}: {error}", self.name))
    }

    /// The bytes are those of the builder, the server accepts them, and they
    /// are the form the Rust codec writes itself.
    pub(in crate::tests) fn check(&self) {
        let bytes = self.encode();
        let expected = match &self.expected {
            Expected::Request(request) => hex(&wire_encode(request).unwrap()),
            Expected::Vector(name) => vector_hex(name).to_owned(),
        };
        assert_eq!(hex(&bytes), expected, "{}: other bytes", self.name);
        let decoded = decode_db_request(&bytes)
            .unwrap_or_else(|error| panic!("{}: the server refuses it: {error}", self.name));
        let again = wire_encode(&decoded).unwrap();
        assert_eq!(hex(&bytes), hex(&again), "{}: not canonical", self.name);
    }
}

/// An `execute` request on `app` with the given `queries` object. It returns
/// every result, as the batch of the Rust builder does.
pub(in crate::tests) fn request_of(queries: &str) -> String {
    format!(
        r#"{{
            "op": "execute",
            "query_version": 5,
            "db": "app",
            "batch": {{
                "id": 1,
                "return_all": true,
                "queries": {queries}
            }}
        }}"#
    )
}

pub(in crate::tests) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Read once: the file is large, and most cases take their bytes from it.
static VECTORS: LazyLock<Vec<Value>> = LazyLock::new(|| {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json"
    );
    serde_json::from_str(&read_to_string(path).unwrap()).unwrap()
});

/// The vectors the Rust codec, TypeScript and Node share.
pub(in crate::tests) fn vectors() -> &'static [Value] {
    &VECTORS
}

/// The bytes of one of them.
pub(in crate::tests) fn vector_hex(name: &str) -> &'static str {
    vectors()
        .iter()
        .find(|vector| vector["name"] == name && vector["kind"] == "accept")
        .and_then(|vector| vector["hex"].as_str())
        .unwrap_or_else(|| panic!("there is no vector {name}"))
}
