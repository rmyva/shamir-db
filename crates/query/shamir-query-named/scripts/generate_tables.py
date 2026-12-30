#!/usr/bin/env python3
"""Generate compact Rust wire tables from the checked-in protocol dictionary."""
from __future__ import annotations
import json
from pathlib import Path

ROOT = Path(__file__).resolve().parents[4]
SOURCE = ROOT / "docs/guide-docs/client-server-protocol-spec/wire-dictionary.json"
DEST = ROOT / "crates/query/shamir-query-named/src/tables/generated.rs"

# Explicit contract exceptions are kept adjacent to the generated output, not
# inferred at runtime. BatchRequest has tombstoned fields and reordered numeric
# members; QueryEntry has custom flattened serde; BatchOp discriminants use ids.
OVERRIDES = {
    "BatchRequest": "#2832: numeric member schedule 0,2-10,13; 1/11/12 tombstones",
    "QueryEntry": "#2832: explicit numeric members 0..4; public op is flattened",
    "BatchOp": "#2832: explicit numeric variant ids; 22..25 reserved tombstones",
    "SelectItem": "#2832: numeric enum uses bare unit id then one-entry payload map",
    "DVal": "#2832: hand-written numeric encoding and write-slot EXT semantics",
}


def rust(s: str) -> str:
    return json.dumps(s, ensure_ascii=False)


def main() -> None:
    source = json.loads(SOURCE.read_text(encoding="utf-8"))
    rows = []
    for name, ty in source["types"].items():
        fields = []
        for index, field in enumerate(ty.get("fields", [])):
            wire = field.get("wire", field["name"])
            fields.append(f"Field {{ name: {rust(wire)}, ty: {rust(field['type'])}, index: {index} }}")
        variants = []
        for ordinal, variant in enumerate(ty.get("variants", [])):
            members = []
            for index, field in enumerate(variant.get("fields", [])):
                wire = field.get("wire", field["name"])
                members.append(f"Field {{ name: {rust(wire)}, ty: {rust(field['type'])}, index: {index} }}")
            vid = variant.get("id", ordinal)
            variants.append("Variant { name: %s, id: %d, shape: %s, fields: &[ %s ] }" % (
                rust(variant["wire"]), vid, rust(variant["shape"]), ", ".join(members)))
        override = OVERRIDES.get(name)
        if override:
            rows.append(f"// {override}")
        rows.append("Type { name: %s, kind: %s, fields: &[ %s ], variants: &[ %s ] }," % (
            rust(name), rust(ty["kind"]), ", ".join(fields), ", ".join(variants)))
    body = "//! Generated from wire-dictionary.json; do not hand-edit.\n\n" \
        "#[derive(Clone, Copy, Debug)]\n" \
        "pub struct Field { pub name: &'static str, pub ty: &'static str, pub index: u16 }\n" \
        "#[derive(Clone, Copy, Debug)]\n" \
        "pub struct Variant { pub name: &'static str, pub id: u16, pub shape: &'static str, pub fields: &'static [Field] }\n" \
        "#[derive(Clone, Copy, Debug)]\n" \
        "pub struct Type { pub name: &'static str, pub kind: &'static str, pub fields: &'static [Field], pub variants: &'static [Variant] }\n\n" \
        "pub static TYPES: &[Type] = &[\n" + "\n".join(rows) + "\n];\n\n" \
        "pub fn ty(name: &str) -> Option<&'static Type> { TYPES.iter().find(|row| row.name == name) }\n" \
        "pub fn field(type_name: &str, name: &str) -> Option<&'static Field> { ty(type_name)?.fields.iter().find(|row| row.name == name) }\n" \
        "pub fn variant(type_name: &str, name: &str) -> Option<&'static Variant> { ty(type_name)?.variants.iter().find(|row| row.name == name) }\n"
    DEST.write_text(body, encoding="utf-8")

if __name__ == "__main__":
    main()
