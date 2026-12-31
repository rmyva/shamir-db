//! The tables against the dictionary and the Rust types, and the coverage of
//! the cases.

use std::collections::VecDeque;
use std::fs::read_to_string;

use serde_json::Value;
use shamir_collections::{TFxSet, TMap};
use shamir_query_types::admin::{FkAction, ReplDirection, ReplMode};
use shamir_query_types::batch::BatchTreeVisitor;
use shamir_query_types::read::{OrderDirection, Pagination, Temporal};
use shamir_query_types::subscribe::{DeliverMode, EventMask};
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::wire::preflight::decode_db_request;
use shamir_query_types::wire::DbRequest;
use shamir_query_types::write::UpdateReturnMode;

use crate::tables::{
    parse_member, parse_text, tables, Change, EnumForm, Fallback, Field, Shape, Tables, Ty,
    TypeDef, OVERRIDES, WIRE_TEXT,
};
use crate::tests::cases::{
    admin, batches, ddl, filters, migrations, reads, request_of, roots, streams, writes, Case,
};

/// Operations, roots and other variants without a positive case, each with the
/// reason. Nothing is missing.
const NOT_YET: &[(&str, &str)] = &[];

pub(super) fn dictionary() -> Value {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../docs/guide-docs/client-server-protocol-spec/wire-dictionary.json"
    );
    serde_json::from_str(&read_to_string(path).unwrap()).unwrap()
}

/// The generated text is what `generate_tables.py` makes of the dictionary
/// now: this is the same translation, written a second time.
#[test]
fn the_text_is_that_of_the_dictionary() {
    let dictionary = dictionary();
    let types = &dictionary["types"];
    let mut lines = vec![WIRE_TEXT.lines().next().unwrap().to_owned()];
    for name in reachable(types, &["DbRequest", "DbResponse", "TypedReplyDto"]) {
        let entry = &types[name.as_str()];
        let kind = entry["kind"].as_str().unwrap();
        match kind {
            "struct" | "newtype" => lines.push(format!("{kind} {name}{}", members(entry))),
            "enum" => {
                lines.push(format!("enum {name}{}", form(entry)));
                for (index, variant) in list(entry, "variants").iter().enumerate() {
                    let id = variant["id"].as_u64().unwrap_or(index as u64);
                    let (wire, shape) = (text(variant, "wire"), text(variant, "shape"));
                    lines.push(format!("- {id} {wire} {shape}{}", members(variant)));
                }
            }
            _ => {}
        }
    }
    for (line, generated) in lines.iter().zip(WIRE_TEXT.lines()) {
        assert_eq!(generated, line, "run scripts/generate_tables.py");
    }
    assert_eq!(WIRE_TEXT.lines().count(), lines.len());
}

/// Type names in the order the script visits them.
fn reachable(types: &Value, roots: &[&str]) -> Vec<String> {
    let mut order: Vec<String> = Vec::new();
    let mut pending: VecDeque<String> = roots.iter().map(|root| (*root).to_owned()).collect();
    while let Some(name) = pending.pop_front() {
        let entry = &types[name.as_str()];
        if entry.is_null() || order.contains(&name) {
            continue;
        }
        order.push(name);
        let owners = std::iter::once(entry).chain(list(entry, "variants"));
        for field in owners.flat_map(|owner| list(owner, "fields")) {
            let ty = text(field, "type");
            if !ty.starts_with("tombstone") {
                let words = ty.split(|c: char| !c.is_alphanumeric() && c != '_');
                pending.extend(words.filter(|word| !word.is_empty()).map(str::to_owned));
            }
        }
    }
    order
}

pub(super) fn list<'v>(value: &'v Value, member: &str) -> &'v [Value] {
    value[member].as_array().map_or(&[], Vec::as_slice)
}

fn text<'v>(value: &'v Value, member: &str) -> &'v str {
    value[member].as_str().unwrap()
}

fn members(owner: &Value) -> String {
    let mut numbered = Vec::new();
    for (index, field) in list(owner, "fields").iter().enumerate() {
        let id = ["numeric_id", "id"]
            .iter()
            .find_map(|name| field[name].as_u64());
        numbered.push((id.unwrap_or(index as u64), field));
    }
    numbered.sort_by_key(|(id, _)| *id);
    let mut out = String::new();
    for (id, field) in numbered {
        let name = field["wire"]
            .as_str()
            .unwrap_or_else(|| text(field, "name"));
        let ty = text(field, "type");
        let ty = if ty.starts_with("tombstone") {
            "tombstone".to_owned()
        } else {
            ty.replace(' ', "")
        };
        out.push_str(&format!(" | {id} {name} {ty}"));
        let facts: Vec<String> = list(field, "serde").iter().filter_map(fact).collect();
        if !facts.is_empty() {
            out.push_str(&format!(" {}", facts.join(";")));
        }
    }
    out
}

fn fact(fact: &Value) -> Option<String> {
    let name = match text(fact, "name") {
        "default" => "default",
        "skip_serializing_if" => "skip",
        "with" => "with",
        _ => return None,
    };
    Some(match fact["value"].as_str() {
        Some(value) => format!("{name}={value}"),
        None => name.to_owned(),
    })
}

fn form(entry: &Value) -> String {
    let facts = list(entry, "serde");
    let value_of = |name: &str| facts.iter().find(|fact| fact["name"] == name);
    if value_of("untagged").is_some() {
        return " untagged".to_owned();
    }
    ["tag", "content"]
        .iter()
        .filter_map(|name| Some(format!(" {name}={}", text(value_of(name)?, "value"))))
        .collect()
}

fn fields_of<'t>(tables: &'t Tables, owner: &str) -> &'t [Field] {
    match owner.split_once("::") {
        None => tables.fields(owner).unwrap(),
        Some((name, variant)) => {
            &tables
                .enumeration(name)
                .unwrap()
                .variant(variant)
                .unwrap()
                .fields
        }
    }
}

/// An override that says what the dictionary says already has to go.
#[test]
fn every_override_still_corrects_the_dictionary() {
    let plain = parse_text(WIRE_TEXT).unwrap();
    for entry in OVERRIDES {
        let owner = entry.owner;
        let up_to_date = match &entry.change {
            Change::Set(member) => {
                let member = parse_member(member).unwrap();
                !fields_of(&plain, owner).contains(&member)
            }
            Change::Drop(id) => fields_of(&plain, owner).iter().any(|field| field.id == *id),
            Change::Flatten { from, .. } => fields_of(&plain, owner)
                .iter()
                .any(|field| field.ty == Ty::Named(from)),
            Change::Tag(tag) => plain.enumeration(owner).unwrap().form != EnumForm::Tagged(tag),
        };
        assert!(up_to_date, "{owner} needs no override: {}", entry.reason);
    }
}

/// The variants the tables take for `#[default]` are those of the Rust types.
#[test]
fn default_variants_are_those_of_the_rust_types() {
    let expected = [
        ("DeliverMode", wire_encode(&DeliverMode::default())),
        ("EventMask", wire_encode(&EventMask::default())),
        ("FkAction", wire_encode(&FkAction::default())),
        ("OrderDirection", wire_encode(&OrderDirection::default())),
        ("Pagination", wire_encode(&Pagination::default())),
        ("ReplDirection", wire_encode(&ReplDirection::default())),
        ("ReplMode", wire_encode(&ReplMode::default())),
        ("Temporal", wire_encode(&Temporal::default())),
        (
            "UpdateReturnMode",
            wire_encode(&UpdateReturnMode::default()),
        ),
    ];
    let mut checked = TFxSet::default();
    let plain = parse_text(WIRE_TEXT).unwrap();
    let structs = plain.types.values().filter_map(|def| match def {
        TypeDef::Struct(fields) => Some(fields.iter()),
        _ => None,
    });
    let variants = plain.types.values().filter_map(|def| match def {
        TypeDef::Enum(def) => Some(def.variants.iter().flat_map(|variant| &variant.fields)),
        _ => None,
    });
    for field in structs.flatten().chain(variants.flatten()) {
        let (Ty::Named(name), Some(Fallback::Value(value))) = (&field.ty, &field.default) else {
            continue;
        };
        let Some((_, bytes)) = expected.iter().find(|(known, _)| known == name) else {
            continue;
        };
        let encoded = crate::request::encode(value).unwrap();
        assert_eq!(&encoded, bytes.as_ref().unwrap(), "default of {name}");
        checked.insert(*name);
    }
    assert_eq!(checked.len(), expected.len(), "{checked:?}");
}

/// Types with a rule and without a table: of `Lowering` (`engine/types.rs`), of
/// the replies (`walk/engine/types.rs`), and the map of the bindings, which the
/// rule of its struct reads.
const RULED: [&str; 25] = [
    "CallerId",
    "DictionaryEntry",
    "Edges",
    "FaultLabel",
    "FieldName",
    "InsertRow",
    "Leaf",
    "Mappings",
    "OpAlias",
    "OpTable",
    "OutputSlots",
    "PackedRecord",
    "PackedValue",
    "Queries",
    "RecordKey",
    "ReplyFault",
    "RequestId",
    "ResultValue",
    "Results",
    "Retired",
    "ReturningField",
    "Scopes",
    "TMap",
    "Unsaid",
    "WriteDVal",
];

/// Types of the dictionary the tables name and nothing reads: values of the
/// wire, which have a rule each, and members that take another type here.
const UNREAD: [&str; 5] = [
    "DVal",
    "DictionaryDumpReceipt",
    "FieldTarget",
    "QueryResultValue",
    "QueryValue",
];

pub(super) fn type_names(ty: &Ty, out: &mut Vec<&'static str>) {
    match ty {
        Ty::Named(name) => out.push(name),
        Ty::Option(inner) | Ty::List(inner) | Ty::Fixed(_, inner) => type_names(inner, out),
        _ => {}
    }
}

/// Each type the tables mention is described or has a rule of its own.
#[test]
fn the_tables_read_and_name_only_known_types() {
    let tables = tables().unwrap();
    assert!(tables.types.len() > 150, "{}", tables.types.len());
    assert_eq!(tables.enumeration("BatchOp").unwrap().variants.len(), 94);
    assert_eq!(tables.enumeration("DbRequest").unwrap().variants.len(), 27);
    assert_eq!(tables.enumeration("DbResponse").unwrap().variants.len(), 34);

    let mut unknown = Vec::new();
    for (owner, def) in &tables.types {
        if UNREAD.contains(owner) {
            continue;
        }
        let mut names = Vec::new();
        match def {
            TypeDef::Struct(fields) => {
                fields
                    .iter()
                    .for_each(|field| type_names(&field.ty, &mut names));
            }
            TypeDef::Enum(def) => def
                .variants
                .iter()
                .flat_map(|variant| &variant.fields)
                .for_each(|field| type_names(&field.ty, &mut names)),
            TypeDef::Newtype(inner) => type_names(inner, &mut names),
        }
        names.retain(|name| !tables.types.contains_key(name) && !RULED.contains(name));
        unknown.extend(names.iter().map(|name| format!("{owner}: {name}")));
    }
    assert!(unknown.is_empty(), "{unknown:?}");
}

/// The codecs write the members of a map ascending by number, and a request is
/// written in the order of the tables: another one would be other bytes.
#[test]
fn members_stand_in_the_order_of_their_numbers() {
    let mut wrong = Vec::new();
    for (owner, def) in &tables().unwrap().types {
        let groups: Vec<&[Field]> = match def {
            TypeDef::Struct(fields) => vec![fields],
            TypeDef::Enum(def) => {
                let variants = def.variants.iter();
                variants.map(|variant| variant.fields.as_slice()).collect()
            }
            TypeDef::Newtype(_) => continue,
        };
        for fields in groups {
            if !fields.windows(2).all(|pair| pair[0].id < pair[1].id) {
                let names: Vec<_> = fields.iter().map(|field| (field.id, field.name)).collect();
                wrong.push(format!("{owner}: {names:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}

/// The members of every struct and of every variant that has some, of those a
/// request can hold.
fn request_members(tables: &Tables) -> Vec<(String, &[Field])> {
    let of_requests = reachable(&dictionary()["types"], &["DbRequest"]);
    let mut out = Vec::new();
    for (owner, def) in &tables.types {
        if !of_requests.iter().any(|name| name == owner) {
            continue;
        }
        match def {
            TypeDef::Struct(fields) => out.push(((*owner).to_owned(), fields.as_slice())),
            TypeDef::Enum(def) => {
                let variants = def.variants.iter();
                let structs = variants.filter(|variant| variant.shape == Shape::Struct);
                out.extend(structs.map(|variant| {
                    let name = format!("{owner}::{}", variant.name);
                    (name, variant.fields.as_slice())
                }));
            }
            TypeDef::Newtype(_) => {}
        }
    }
    out
}

/// Options the codec has no default for and that may still be left out, with
/// what that means. Both narrow the request, or change nothing.
const MAY_BE_LEFT_OUT: [(&str, &str); 2] = [
    ("for_user", "the user of the session"),
    ("hmac", "not confirmed: the server refuses what needs it"),
];

/// A new option without a default needs a decision: does leaving it out do
/// more than the author may have meant?
#[test]
fn an_option_without_a_default_is_ruled_on() {
    let mut open = Vec::new();
    let mut required = Vec::new();
    for (owner, fields) in request_members(tables().unwrap()) {
        for field in fields {
            let name = format!("{owner}.{}", field.name);
            if field.required {
                required.push(name);
            } else if matches!(field.ty, Ty::Option(_))
                && field.default.is_none()
                && !MAY_BE_LEFT_OUT
                    .iter()
                    .any(|(known, _)| *known == field.name)
            {
                open.push(name);
            }
        }
    }
    assert!(open.is_empty(), "{open:?}");
    assert_eq!(
        required,
        ["DbRequest::kick_sessions.session", "ChgrpOp.group"]
    );
}

/// Members that are no part of the form: the walk writes them, or their value
/// has a form of its own (`$query`, an inserted row).
const NOT_IN_THE_FORM: [&str; 4] = ["bytes", "output_slots", "scopes", "steps"];

/// Every member is set by a case, as far as its name tells: two types may share
/// one, and a field of a record may have it too.
#[test]
fn every_member_name_has_a_case() {
    let mut named = TFxSet::default();
    for case in all() {
        collect_names(&serde_json::from_str(&case.named).unwrap(), &mut named);
    }
    let mut missing = Vec::new();
    for (owner, fields) in request_members(tables().unwrap()) {
        for field in fields {
            if !named.contains(field.name) && !NOT_IN_THE_FORM.contains(&field.name) {
                missing.push(format!("{owner}.{}", field.name));
            }
        }
    }
    assert!(missing.is_empty(), "{missing:?}");
}

fn collect_names(value: &Value, out: &mut TFxSet<String>) {
    match value {
        Value::Object(members) => {
            for (name, value) in members {
                out.insert(name.clone());
                collect_names(value, out);
            }
        }
        Value::Array(items) => items.iter().for_each(|item| collect_names(item, out)),
        _ => {}
    }
}

/// Every positive case.
fn all() -> Vec<Case> {
    [
        ddl(),
        admin(),
        migrations(),
        filters(),
        reads(),
        writes(),
        batches(),
        streams(),
        roots(),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// The operations of a request at any depth, by their wire numbers.
fn operations_of(request: &DbRequest) -> Vec<u64> {
    let batch = match request {
        DbRequest::Execute { batch, .. } | DbRequest::TxExecute { batch, .. } => batch,
        _ => return Vec::new(),
    };
    BatchTreeVisitor::new(&batch.queries)
        .map(|visit| u64::from(wire_encode(&visit.entry.op).unwrap()[1]))
        .collect()
}

/// Every operation and every request root has a positive case.
#[test]
fn every_operation_and_every_root_has_a_case() {
    let mut roots = TFxSet::default();
    let mut operations = TFxSet::default();
    for case in all() {
        let bytes = case.encode();
        // A unit root is its bare number, any other a map with one key.
        let root = if bytes[0] == 0x81 { bytes[1] } else { bytes[0] };
        roots.insert(u64::from(root));
        operations.extend(operations_of(&decode_db_request(&bytes).unwrap()));
    }
    let tables = tables().unwrap();
    for (name, covered) in [("DbRequest", roots), ("BatchOp", operations)] {
        for variant in &tables.enumeration(name).unwrap().variants {
            let excused = NOT_YET.iter().any(|(known, _)| *known == variant.name);
            assert_ne!(
                covered.contains(&variant.id),
                excused,
                "{name}::{} needs a case, or no longer an excuse",
                variant.name
            );
        }
    }
}

/// Every variant a named value names in a text has a case: filters, select
/// items, expressions, pages, times, lists and the plain enums.
#[test]
fn every_named_variant_has_a_case() {
    let mut texts: TMap<String, TFxSet<String>> = TMap::default();
    for case in all() {
        let named: Value = serde_json::from_str(&case.named).unwrap();
        collect_texts(&named, &mut texts);
    }
    let tables = tables().unwrap();
    for (name, member) in [
        ("Filter", "op"),
        ("SelectExpr", "op"),
        ("SelectItem", "type"),
        ("AggFunc", "func"),
        ("Pagination", "mode"),
        ("Temporal", "kind"),
        ("EventMask", "events"),
        ("ReplRequest", "variant"),
        ("VisibilityWait", "mode"),
    ] {
        for variant in &tables.enumeration(name).unwrap().variants {
            assert!(
                texts[member].contains(variant.name),
                "{name}::{} has no case",
                variant.name
            );
        }
    }
}

fn collect_texts(value: &Value, out: &mut TMap<String, TFxSet<String>>) {
    match value {
        Value::Object(members) => {
            for (name, value) in members {
                if let Some(text) = value.as_str() {
                    out.entry(name.clone()).or_default().insert(text.to_owned());
                }
                collect_texts(value, out);
            }
        }
        Value::Array(items) => items.iter().for_each(|item| collect_texts(item, out)),
        _ => {}
    }
}

/// The helper of the refusal tests builds requests that are fine themselves.
#[test]
fn the_empty_request_is_accepted() {
    let request = crate::parse(request_of("{}").as_bytes()).unwrap();
    assert_eq!((request.op(), request.db()), ("execute", Some("app")));
}
