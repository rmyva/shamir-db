//! The members and variants a type with a handwritten codec has in Rust,
//! against those of the dictionary. CHECK 1 compares the derived types, whose
//! declaration is the wire; here the dictionary has to account for every
//! declared name, also for those that are never written. That the numbers and
//! the bytes are right is proven on the bytes (`vectors/truth`).

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde_json::{Map, Value};

use super::super::wire_dictionary_scan_authorization::snapshot_json;
use super::super::wire_dictionary_scan_source::{Member, ScanEntry};
use super::super::wire_dictionary_scan_tests::corpus;
use super::super::wire_dictionary_scan_typegraph::{
    scan_definition_at, snapshot_pinned_path_result, source_impl_kind_at,
};

/// Integer constants of a source file, for the lengths of arrays.
type Constants = BTreeMap<String, String>;

/// Members the handwritten codec of a type leaves out on both ways: they are
/// of the process and no part of the protocol.
const LOCAL_MEMBERS: [(&str, &str); 1] = [("IdPath", "1")];

fn dictionary() -> Map<String, Value> {
    let json = snapshot_json().expect("the dictionary parses");
    json["types"].as_object().expect("the types").clone()
}

fn wrong_members(types: &Map<String, Value>) -> Vec<String> {
    let corpus = corpus();
    let mut wrong = Vec::new();
    let mut checked = 0;
    for (name, snapshot) in &corpus.snapshot.types {
        let Some(paths) = corpus.defining.get(name) else {
            continue;
        };
        let Ok(path) = snapshot_pinned_path_result(name, snapshot, paths) else {
            continue; // reported by CHECK 1
        };
        if source_impl_kind_at(path, name).is_ok_and(|kind| kind.pins_declaration_order()) {
            continue; // compared in full by CHECK 1
        }
        let (entry, _) = scan_definition_at(path, name).expect("the pinned file scans");
        let mut entry = entry.unwrap_or_else(|| panic!("{name} is not declared in {path:?}"));
        for (_, local) in LOCAL_MEMBERS.iter().filter(|(of, _)| of == name) {
            let count = entry.fields.len();
            entry.fields.retain(|field| field.name != *local);
            assert_eq!(entry.fields.len() + 1, count, "{name} has no `{local}`");
        }
        let of_type = wrong_names(&entry, &types[name], &constants(path));
        wrong.extend(of_type.into_iter().map(|error| format!("{name}: {error}")));
        checked += 1;
    }
    assert!(checked > 80, "only {checked} handwritten codecs were found");
    wrong
}

fn wrong_names(entry: &ScanEntry, described: &Value, constants: &Constants) -> Vec<String> {
    let shape = &described["wire_shape"];
    let mut unnumbered: Vec<&str> = names_of(&shape["never"]);
    for key in ["bare", "shared", "split"] {
        unnumbered.extend(keys_of(&shape[key]));
    }
    let split = shape["split"].as_object().into_iter().flat_map(Map::values);
    let parts: Vec<&str> = split.flat_map(names_of).collect();

    let declared: Vec<(&str, Vec<String>)> = if entry.kind == "enum" {
        let variants = entry.variants.iter();
        let types = |members: &[Member]| members.iter().map(|m| plain(&m.ty, constants)).collect();
        variants
            .map(|variant| (variant.name.as_str(), types(&variant.fields)))
            .collect()
    } else {
        let fields = entry.fields.iter();
        fields
            .map(|field| (field.name.as_str(), vec![plain(&field.ty, constants)]))
            .collect()
    };
    let list = if entry.kind == "enum" {
        "variants"
    } else {
        "fields"
    };
    let listed = described[list].as_array().map_or(&[][..], Vec::as_slice);

    let mut wrong = Vec::new();
    for (name, types) in &declared {
        if unnumbered.contains(name) {
            continue;
        }
        let Some(own) = listed.iter().find(|own| own["name"] == **name) else {
            wrong.push(format!("`{name}` is not in the dictionary"));
            continue;
        };
        let described = types_of(own, constants);
        if described != *types {
            wrong.push(format!(
                "`{name}` is {types:?} in Rust, {described:?} in the dictionary"
            ));
        }
    }
    let known = |name: &str| declared.iter().any(|(own, _)| *own == name);
    let listed = listed.iter().filter_map(|own| own["name"].as_str());
    let listed = listed.filter(|name| !parts.contains(name));
    for name in listed.chain(unnumbered.iter().copied()) {
        if !known(name) {
            wrong.push(format!("`{name}` is not declared in Rust"));
        }
    }
    wrong
}

/// The payload of a variant or the type of a member; `()` is no payload.
fn types_of(described: &Value, constants: &Constants) -> Vec<String> {
    let own = described["type"].as_str().into_iter();
    let members = described["fields"].as_array().into_iter().flatten();
    let types = own.chain(members.filter_map(|member| member["type"].as_str()));
    let types = types.filter(|text| *text != "()");
    types.map(|text| plain(text, constants)).collect()
}

fn names_of(list: &Value) -> Vec<&str> {
    let list = list.as_array().into_iter().flatten();
    list.filter_map(Value::as_str).collect()
}

fn keys_of(map: &Value) -> Vec<&str> {
    let map = map.as_object().into_iter().flat_map(Map::keys);
    map.map(String::as_str).collect()
}

/// A type without what the wire does not show: module paths, `Box`, the names
/// of constants.
fn plain(text: &str, constants: &Constants) -> String {
    let parsed: syn::Type = syn::parse_str(text).unwrap_or_else(|e| panic!("type `{text}`: {e}"));
    plain_type(&parsed, constants)
}

fn plain_type(ty: &syn::Type, constants: &Constants) -> String {
    let join = |types: Vec<String>| types.join(", ");
    match ty {
        syn::Type::Tuple(tuple) => {
            let items = tuple.elems.iter().map(|ty| plain_type(ty, constants));
            format!("({})", join(items.collect()))
        }
        syn::Type::Array(array) => {
            let len = match &array.len {
                syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Int(len),
                    ..
                }) => len.base10_digits().to_owned(),
                syn::Expr::Path(path) => path
                    .path
                    .get_ident()
                    .and_then(|name| constants.get(&name.to_string()))
                    .expect("the length of an array is a constant of its file")
                    .clone(),
                _ => panic!("the length of an array is a number"),
            };
            format!("[{}; {len}]", plain_type(&array.elem, constants))
        }
        syn::Type::Path(path) => {
            let last = path.path.segments.last().expect("a path has a name");
            let syn::PathArguments::AngleBracketed(list) = &last.arguments else {
                return last.ident.to_string();
            };
            let arguments = list.args.iter().filter_map(|argument| match argument {
                syn::GenericArgument::Type(ty) => Some(plain_type(ty, constants)),
                _ => None,
            });
            let arguments = join(arguments.collect());
            if last.ident == "Box" {
                arguments
            } else {
                format!("{}<{arguments}>", last.ident)
            }
        }
        _ => panic!("a member has a type of another form"),
    }
}

fn constants(path: &Path) -> Constants {
    let source = fs::read_to_string(path).expect("the pinned file reads");
    let file = syn::parse_file(&source).expect("the pinned file parses");
    let numbers = file.items.into_iter().filter_map(|item| match item {
        syn::Item::Const(item) => match *item.expr {
            syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Int(value),
                ..
            }) => Some((item.ident.to_string(), value.base10_digits().to_owned())),
            _ => None,
        },
        _ => None,
    });
    numbers.collect()
}

#[test]
fn the_dictionary_accounts_for_every_member_of_a_handwritten_codec() {
    let wrong = wrong_members(&dictionary());
    assert!(wrong.is_empty(), "wrong members:\n{}", wrong.join("\n"));
}

#[test]
fn a_forgotten_invented_or_retyped_member_is_reported() {
    let mut types = dictionary();
    let fields = |entry: &mut Value| entry["fields"].as_array_mut().expect("fields").pop();
    fields(&mut types["GroupBy"]).expect("the output slots");
    let variants = types["FilterValue"]["variants"].as_array_mut();
    variants.expect("variants").pop().expect("the last variant");
    types["OrderByItem"]["fields"][0]["type"] = "FieldPath".into();
    types["SelectExpr"]["variants"][4]["name"] = "Path".into();
    types["QueryRecord"]["wire_shape"]["never"] = Vec::<String>::new().into();

    let wrong = wrong_members(&types);
    let expected = [
        "FilterValue: `Reactive` is not in the dictionary",
        "GroupBy: `output_slots` is not in the dictionary",
        r#"OrderByItem: `field` is ["FieldTarget"] in Rust, ["FieldPath"] in the dictionary"#,
        "QueryRecord: `Direct` is not in the dictionary",
        "QueryRecord: `Inserted` is not in the dictionary",
        "QueryRecord: `IdBytes` is not in the dictionary",
        "SelectExpr: `Field` is not in the dictionary",
        "SelectExpr: `Path` is not declared in Rust",
    ];
    assert_eq!(wrong, expected);
}
