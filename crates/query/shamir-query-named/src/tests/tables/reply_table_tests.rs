//! The tables of the replies written by hand, against the dictionary and the
//! Rust types, and the coverage of the cases.

use serde_json::Value;
use shamir_collections::{TFxMap, TFxSet, TMap};
use shamir_query_types::admin::types::{
    SchemaMigrationOperationKind, SchemaMigrationRecoveryAdvice,
};
use shamir_query_types::batch::TransactionStatus;
use shamir_query_types::read::receipts::{
    FunctionTierKind, FunctionTierMode, FunctionUpgradeState, RepoReplicationServe,
    RepoRetentionOverflow, RepoWalCommit,
};

use super::table_tests::{dictionary, list, type_names};
use crate::reply::named_structs;
use crate::tables::{parse_text, tables, Field, Ty, TypeDef, REPLY_TEXT, WIRE_TEXT};
use crate::tests::replies::{roots, typed};

/// The lines of each type of a text.
fn described(text: &'static str) -> TMap<&'static str, Vec<&'static str>> {
    let mut types: TMap<&str, Vec<&str>> = TMap::default();
    let mut current = "";
    for line in text.lines() {
        match line.split(' ').take(2).collect::<Vec<_>>()[..] {
            ["struct" | "newtype" | "enum", name] => current = name,
            ["-", _] => {}
            _ => continue,
        }
        types.entry(current).or_default().push(line);
    }
    types
}

/// What the dictionary says by now needs no second description.
#[test]
fn every_type_still_corrects_the_dictionary() {
    let generated = described(WIRE_TEXT);
    let written = described(REPLY_TEXT);
    assert_eq!(written.len(), parse_text(REPLY_TEXT).unwrap().types.len());
    let same: Vec<_> = written
        .iter()
        .filter(|(name, lines)| generated.get(*name) == Some(lines))
        .map(|(name, _)| name)
        .collect();
    assert!(same.is_empty(), "the dictionary has them now: {same:?}");
}

/// A member the dictionary knows has its line here: without one the reply
/// would lose it in silence.
#[test]
fn no_member_of_the_dictionary_is_missing() {
    let dictionary = dictionary();
    let mut missing = Vec::new();
    for (name, def) in &parse_text(REPLY_TEXT).unwrap().types {
        let TypeDef::Struct(fields) = def else {
            continue;
        };
        for (index, field) in list(&dictionary["types"][*name], "fields")
            .iter()
            .enumerate()
        {
            let id = ["numeric_id", "id"]
                .iter()
                .find_map(|key| field[key].as_u64())
                .unwrap_or(index as u64);
            if !fields.iter().any(|field| field.id == id) {
                missing.push(format!("{name}: {id} {}", field["name"]));
            }
        }
    }
    assert!(missing.is_empty(), "{missing:?}");
}

/// The numbers and the names of an enum of the codec.
macro_rules! words {
    ($name:ident: $($variant:ident),+) => {
        (
            stringify!($name),
            vec![$(($name::$variant as u64, stringify!($variant))),+],
        )
    };
}

fn snake_case(name: &str) -> String {
    let mut out = String::new();
    for letter in name.chars() {
        if letter.is_ascii_uppercase() && !out.is_empty() {
            out.push('_');
        }
        out.push(letter.to_ascii_lowercase());
    }
    out
}

/// The wire has only the number of these; a word is the name of the variant.
#[test]
fn the_words_are_those_of_the_rust_types() {
    for (name, expected) in [
        words!(TransactionStatus: Committed, Aborted, Indeterminate),
        words!(SchemaMigrationOperationKind: CreateTable, DropTable, RenameTable, CreateIndex,
            DropIndex, RenameIndex, SetTableSchema, AddSchemaRule, RemoveSchemaRule,
            CreateFunction, DropFunction, RenameFunction, CheckFunction, AlterFunction,
            CreateValidator, DropValidator, RenameValidator, BindValidator, UnbindValidator),
        words!(SchemaMigrationRecoveryAdvice: ResumeUnderNewFence, Reconcile, Restore,
            UnresolvedDependencies, ReviewDeclaredDependencies),
        words!(RepoWalCommit: Buffered, Synced),
        words!(RepoRetentionOverflow: RefuseWrites, DeclareGap),
        words!(RepoReplicationServe: Durable, CompletedReseed),
        words!(FunctionTierKind: Fast, Optimized),
        words!(FunctionTierMode: Auto, Now, Never),
        words!(FunctionUpgradeState: Idle, Scheduled, Failed, Done, Exhausted),
    ] {
        let variants = &tables().unwrap().enumeration(name).unwrap().variants;
        let known: Vec<_> = variants
            .iter()
            .map(|variant| (variant.id, variant.name.to_owned()))
            .collect();
        let expected: Vec<_> = expected
            .into_iter()
            .map(|(number, variant)| (number, snake_case(variant)))
            .collect();
        assert_eq!(known, expected, "{name}");
    }
}

/// The walk names the owners of some members, structs and enums; a renamed one
/// would lose its rule in silence.
#[test]
fn the_types_with_a_rule_exist() {
    let tables = tables().unwrap();
    for name in named_structs() {
        assert!(tables.types.contains_key(name), "{name} is no type");
    }
}

/// Types with a rule of their own below these are not looked into.
const RULED: [&str; 7] = [
    "DVal",
    "FilterValue",
    "InternerDelta",
    "QueryRecord",
    "QueryResultValue",
    "QueryValue",
    "WireFault",
];

/// The members of every type a reply can have, by their owners.
fn members() -> TFxMap<&'static str, Vec<&'static Field>> {
    let tables = tables().unwrap();
    let mut found: TFxMap<&str, Vec<&Field>> = TFxMap::default();
    let mut pending = vec![
        "DbResponse",
        "TypedReplyDto",
        "AsOfVisibilityTimeout",
        "QueryResult",
        "SubscriptionResultValue",
    ];
    while let Some(name) = pending.pop() {
        if found.contains_key(name) || RULED.contains(&name) {
            continue;
        }
        let fields: Vec<&Field> = match tables.types.get(name) {
            None => continue,
            Some(TypeDef::Newtype(inner)) => {
                type_names(inner, &mut pending);
                continue;
            }
            Some(TypeDef::Struct(fields)) => fields.iter().collect(),
            Some(TypeDef::Enum(def)) => {
                let variants = def.variants.iter();
                variants.flat_map(|variant| &variant.fields).collect()
            }
        };
        for field in &fields {
            type_names(&field.ty, &mut pending);
        }
        found.insert(name, fields);
    }
    found
}

fn collect_keys(value: &Value, out: &mut TFxSet<String>) {
    match value {
        Value::Object(members) => {
            for (name, value) in members {
                out.insert(name.clone());
                collect_keys(value, out);
            }
        }
        Value::Array(items) => items.iter().for_each(|item| collect_keys(item, out)),
        _ => {}
    }
}

/// Every member of a reply stands in the expectation of some case, by its name.
#[test]
fn every_member_of_a_reply_has_a_case() {
    let mut keys = TFxSet::default();
    for answer in roots() {
        collect_keys(&answer.expected, &mut keys);
    }
    for typed in typed() {
        collect_keys(&serde_json::from_str(typed.expected).unwrap(), &mut keys);
    }
    let members = members();
    assert!(members.len() > 100, "{} types", members.len());
    let mut missing = Vec::new();
    for (owner, fields) in members {
        for field in fields {
            // The payload of a newtype has no name, and these are not told.
            let unnamed = field.name == "0"
                || [Ty::Named("Unsaid"), Ty::Named("Retired")].contains(&field.ty);
            if !unnamed && !keys.contains(field.name) {
                missing.push(format!("{owner}: {}", field.name));
            }
        }
    }
    assert!(missing.is_empty(), "{missing:?}");
}
