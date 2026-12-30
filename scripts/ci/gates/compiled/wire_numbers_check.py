#!/usr/bin/env python3
"""The numbers of wire-dictionary.json may only be appended.

A variant or member has the number in its ``id`` (or ``numeric_id``), else its
declaration position. A retired number is listed in the type's ``reserved``.
A numbered list that is gone entirely must be recorded in the top-level
``removed`` map (scope name -> the numbers the scope used); those numbers
are retired for good and the register row is kept forever.
Compared with the dictionary at ``--base``: a number that is gone, or that
now names something else, fails; so does a scope that is gone without a
register row, a register row that does not match the base, and a freed or
reused registered number.

While the protocol major (``CURRENT_QUERY_LANG_VERSION`` in db_message.rs) is
unchanged, every type reachable from ``TypedReplyDto`` that already existed at
the base may only gain OPTIONAL numbered members (serde ``default``) — in its
own fields and in every variant's fields.  Reachability includes generic
wrappers (``Option<Retention>``) and, because the hand-written numeric
receipts record their members in the register only in prose, the nested
payload types harvested from the receipt sources under
``RECEIPTS_DIR`` (``FieldRuleDto``, ``Retention``, ``BufferConfigDto``, ...).
A new major, or an unknown base, may change anything.

Exit codes: 0 pass, 1 findings, 2 usage or unreadable input.
"""

from __future__ import annotations

import argparse
import copy
import json
import re
import subprocess
import sys
from pathlib import Path
from typing import Optional

DICTIONARY = "docs/guide-docs/client-server-protocol-spec/wire-dictionary.json"
RUST_MAJOR_FILE = "crates/query/shamir-query-types/src/wire/db_message.rs"
# The hand-written numeric receipts record their members in the register only
# in prose; their nested payload types are harvested from these sources.
RECEIPTS_DIR = "crates/query/shamir-query-types/src/read/receipts"
# The hand-written ``DbResponse`` reply payloads (lane #2618 round 2): the
# batch, tx and admin-status reply carriers live beside the codec.
REPLY_PAYLOADS_DIR = "crates/query/shamir-query-types/src/wire/preflight/reply"
# Like ``STRUCT_FIELD_RE`` but also matches ``pub(super)``/``pub(crate)``
# fields (the payload structs of the hand-written codec use them).
VISIBILITY_STRUCT_FIELD_RE = re.compile(r"pub(?:\(\w+\))?\s+\w+\s*:\s*([^\n,]+)")
# Lane #2618: the query-reference types ride success replies inside the
# schema ``default`` expression (``FilterValue::QueryRef`` -> ``RefStep``
# -> ``NavStep``); their numbered members are recorded in prose only, so
# their declared type names are harvested from these sources.
NAVIGATION_SOURCES = (
    "crates/query/shamir-query-types/src/read/core/query_ref.rs",
)
DECLARATION_RE = re.compile(r"(?:pub(?:\(\w+\))?\s+)?(?:struct|enum)\s+(\w+)")
MAJOR_RE = re.compile(r"CURRENT_QUERY_LANG_VERSION\s*:\s*u32\s*=\s*(\d+)")
TYPE_RE = re.compile(r"\b[A-Z][A-Za-z0-9_]*\b")
STRUCT_FIELD_RE = re.compile(r"pub\s+\w+\s*:\s*([^\n,]+)")
TUPLE_VARIANT_RE = re.compile(r"^\s*[A-Z][A-Za-z0-9_]*\(([^)]*)\)", re.M)


HISTORICAL_AS_OF_VISIBILITY_TIMEOUT = {
    "name": "AsOfVisibilityTimeout",
    "id": 2,
    "wire": "as_of_visibility_timeout",
    "shape": "struct",
    "serde": [],
    "fields": [
        {"name": "code", "wire": "code", "type": "String", "serde": []},
        {"name": "message", "wire": "message", "type": "String", "serde": []},
        {"name": "requested", "wire": "requested", "type": "u64", "serde": []},
        {
            "name": "visible_through",
            "wire": "visible_through",
            "type": "u64",
            "serde": [],
        },
        {
            "name": "blocking_version",
            "wire": "blocking_version",
            "type": "u64",
            "serde": [],
        },
    ],
}
CORRECT_AS_OF_VISIBILITY_TIMEOUT = {
    "name": "AsOfVisibilityTimeout",
    "id": 2,
    "wire": "as_of_visibility_timeout",
    "shape": "struct",
    "serde": [],
    "fields": [
        {
            "name": "fault",
            "wire": "fault",
            "type": "Box<crate::wire::WireFault>",
            "serde": [],
        },
        {"name": "requested", "wire": "requested", "type": "u64", "serde": []},
        {
            "name": "visible_through",
            "wire": "visible_through",
            "type": "u64",
            "serde": [],
        },
        {
            "name": "blocking_version",
            "wire": "blocking_version",
            "type": "u64",
            "serde": [],
        },
    ],
    "wire_shape": {
        "kind": "numeric-member-map",
        "keys": "unsigned-positional",
        "members": {
            "0": "fault",
            "1": "requested",
            "2": "visible_through",
            "3": "blocking_version",
        },
    },
}
CORRECT_DB_RESPONSE_ERROR = {
    "name": "Error",
    "id": 14,
    "wire": "error",
    "shape": "struct",
    "serde": [],
    "fields": [
        {
            "name": "fault",
            "wire": "fault",
            "type": "Box<crate::wire::WireFault>",
            "serde": [],
        }
    ],
    "wire_shape": {
        "kind": "flat-value",
        "type": "WireFault",
        "member_id": 14,
    },
}
HISTORICAL_DB_RESPONSE_ERROR = {
    "name": "Error",
    "id": 14,
    "wire": "error",
    "shape": "struct",
    "serde": [],
    "fields": [
        {"name": "code", "wire": "code", "type": "String", "serde": []},
        {"name": "message", "wire": "message", "type": "String", "serde": []},
    ],
}


def _normalize_historical_as_of_visibility_timeout(dictionary):
    """Normalize only exact historical DbResponse descriptors."""
    types = dictionary.get("types", {})
    db_response = types.get("DbResponse") if isinstance(types, dict) else None
    variants = db_response.get("variants") if isinstance(db_response, dict) else None
    if not isinstance(variants, list):
        return dictionary
    historical_to_correct = {
        "AsOfVisibilityTimeout": (
            HISTORICAL_AS_OF_VISIBILITY_TIMEOUT,
            CORRECT_AS_OF_VISIBILITY_TIMEOUT,
        ),
        "Error": (HISTORICAL_DB_RESPONSE_ERROR, CORRECT_DB_RESPONSE_ERROR),
    }
    normalized = None
    for position, variant in enumerate(variants):
        descriptor = historical_to_correct.get(variant.get("name"))
        if descriptor is not None and variant == descriptor[0]:
            if normalized is None:
                normalized = copy.deepcopy(dictionary)
            normalized["types"]["DbResponse"]["variants"][position] = copy.deepcopy(
                descriptor[1]
            )
    return normalized if normalized is not None else dictionary


def scopes(dictionary):
    """(scope name, entries, reserved) of every numbered list.

    Lane #2618: a variant scope whose numbers are pinned by a ``removed``
    register row is retired — its row is checked like a gone list — but the
    variant itself may keep a single typed payload edge (the ``QueryRef``
    newtype edge to ``RefStep``), which the reply closure still follows; the
    edge carries no live number of its own.  A retired variant that comes
    back with anything but that edge is yielded again, so the numbering
    checks (and the ``removed`` register finding) see it.
    """
    retired = dictionary.get("removed", {})
    for name, entry in dictionary["types"].items():
        for key in ("variants", "fields"):
            if key in entry:
                yield name, entry[key], entry.get("reserved", [])
        for variant in entry.get("variants", []):
            if "fields" not in variant:
                continue
            scope = "%s::%s" % (name, variant["name"])
            if isinstance(retired, dict) and scope in retired and _is_payload_edge_only(
                variant
            ):
                continue
            yield (scope, variant["fields"], variant.get("reserved", []))


def numbers(entries):
    out = {}
    for position, item in enumerate(entries):
        out.setdefault(item.get("id", item.get("numeric_id", position)), []).append(
            item["name"]
        )
    return out


def self_findings(dictionary):
    findings = []
    db_response = dictionary.get("types", {}).get("DbResponse", {})
    for variant in db_response.get("variants", []):
        if variant.get("name") == "AsOfVisibilityTimeout" and 4 in variant.get(
            "reserved", []
        ):
            findings.append(
                "DbResponse::AsOfVisibilityTimeout: reserved number 4 is not allowed"
            )
    for scope, entries, reserved in scopes(dictionary):
        explicit = sum(1 for e in entries if "id" in e or "numeric_id" in e)
        if explicit not in (0, len(entries)):
            findings.append("%s: number every entry or none" % scope)
        for number, names in sorted(numbers(entries).items()):
            if len(names) > 1:
                findings.append(
                    "%s: number %d is used by %s" % (scope, number, ", ".join(names))
                )
            if number in reserved:
                findings.append(
                    "%s: retired number %d is used by %s" % (scope, number, names[0])
                )
    return findings


def query_major(text: str) -> Optional[int]:
    """The protocol major in ``db_message.rs`` text, else None."""
    found = MAJOR_RE.search(text)
    return int(found.group(1)) if found else None


def type_refs(type_text):
    """Every identifier in a field's ``type`` string that could name a
    dictionary type (``Vec<FieldRuleDto>`` yields ``Vec`` and
    ``FieldRuleDto``); the caller keeps the ones that are keys."""
    if not type_text:
        return []
    return TYPE_RE.findall(type_text)


def nested_reply_types(root, types):
    """Dictionary type names nested in the hand-written numeric replies.

    The numeric receipts (``SchemaGetReceipt``, ``BufferConfigReceipt`` and
    their siblings) carry strict payload types such as ``FieldRuleDto`` or
    ``Retention`` inside success replies, but the register lists their
    members only in prose.  Lane #2618 round 2: the hand-written
    ``DbResponse`` reply payloads under ``REPLY_PAYLOADS_DIR`` carry the
    batch reply (``BatchResponse``), the operator status
    (``OperatorStatus``/``StatusRepository``) and the tx replies
    (``TransactionInfo``, ``VisibilityState``) the same way, so their field
    sources are harvested too (``pub(super)`` fields included).  Lane #2618:
    the query-reference types (``RefStep``, ``NavStep``) nest the same way
    inside the schema ``default`` expression
    (``FilterValue::QueryRef`` -> ``RefStep`` -> ``NavStep``); their
    dictionary rows are harvested from ``NAVIGATION_SOURCES``.  Names that
    are dictionary keys join the reply closure (a rare false positive only
    widens the check).  Missing sources yield nothing; the tests pin the
    real harvest.
    """
    found = set()
    sources = list((root / RECEIPTS_DIR).rglob("*.rs"))
    sources.extend((root / REPLY_PAYLOADS_DIR).glob("*.rs"))
    for path in sources:
        text = path.read_text(encoding="utf-8")
        fragments = VISIBILITY_STRUCT_FIELD_RE.findall(text)
        fragments.extend(TUPLE_VARIANT_RE.findall(text))
        for fragment in fragments:
            found.update(n for n in TYPE_RE.findall(fragment) if n in types)
    for name in NAVIGATION_SOURCES:
        path = root / name
        if not path.exists():
            continue
        text = path.read_text(encoding="utf-8")
        found.update(n for n in DECLARATION_RE.findall(text) if n in types)
    return sorted(found)


def reply_type_closure(types, seeds=()):
    """Types reachable from ``TypedReplyDto`` through fields and variant
    fields, including generic wrappers (``Option<Retention>``) and the
    nested types harvested from the receipt sources (cycles guarded)."""
    out = set()
    # Lane #2618 round 2: every success-reply root starts the closure — the
    # typed receipts AND the batch and admin status reply payloads.
    pending = ["TypedReplyDto", "BatchResponse", "OperatorStatus"]
    pending.extend(seeds)
    while pending:
        name = pending.pop()
        if name in out:
            continue
        entry = types.get(name)
        if entry is None:
            continue
        out.add(name)
        fields = list(entry.get("fields", []))
        for variant in entry.get("variants", []):
            fields.extend(variant.get("fields", []))
        for field in fields:
            for ref in type_refs(field.get("type")):
                if ref not in out:
                    pending.append(ref)
    return out


def reply_optionality_findings(base, head, base_major, head_major, seeds=()):
    """#2618: inside one query-version major a SUCCESS reply only gains
    OPTIONAL members. The dictionary marks optionality with `default` in the
    field's serde array; every type reachable from `TypedReplyDto` that
    existed at the base revision may not gain a required numbered member
    while the major is unchanged — in the type's own fields or in any
    variant's fields (variant numbers live in their own scope). A brand-new
    reply type, a new major or an unknown base major stays allowed."""
    findings = []
    if base_major is None or head_major is None or base_major != head_major:
        return findings
    base_types = base.get("types", {})
    head_types = head.get("types", {})
    for scope in sorted(reply_type_closure(head_types, seeds)):
        entry = head_types.get(scope)
        old = base_types.get(scope)
        if entry is None or old is None:
            continue
        checks = []
        if "fields" in entry and "fields" in old:
            checks.append((scope, entry["fields"], old["fields"]))
        base_variants = {v.get("name"): v for v in old.get("variants", [])}
        for variant in entry.get("variants", []):
            base_variant = base_variants.get(variant.get("name"))
            if base_variant is None:
                continue
            if "fields" in variant and "fields" in base_variant:
                checks.append(
                    (
                        "%s::%s" % (scope, variant["name"]),
                        variant["fields"],
                        base_variant["fields"],
                    )
                )
        for label, head_fields, base_fields in checks:
            base_numbers = numbers(base_fields)
            for position, field in enumerate(head_fields):
                number = field.get("id", field.get("numeric_id", position))
                if number in base_numbers:
                    continue
                serde = field.get("serde") or []
                if not any(attr.get("name") == "default" for attr in serde):
                    findings.append(
                        "%s: new reply member %d (%s) is required — a success "
                        "reply inside one query-version major only gains "
                        "optional members; give it a default or take a new "
                        "query_version" % (label, number, field.get("name"))
                    )
    return findings


def _is_payload_edge_only(variant):
    """True for the single newtype payload edge a retired variant may keep
    — the ``FilterValue::QueryRef`` -> ``RefStep`` edge.

    The variant must declare ``shape: "newtype"`` and carry exactly one
    UNTAGGED field: named ``0``, carrying a type, and without an explicit
    ``id``/``numeric_id``.  Anything else (another shape, a second field, a
    different name, no type, an explicit number) means the numbered list is
    coming back and must not be exempted.
    """
    if variant.get("shape") != "newtype":
        return False
    fields = variant.get("fields") or []
    if len(fields) != 1:
        return False
    field = fields[0]
    return (
        field.get("name") == "0"
        and bool(field.get("type"))
        and "id" not in field
        and "numeric_id" not in field
    )


def removal_findings(dictionary):
    """Structural findings on the top-level ``removed`` register."""
    registered = dictionary.get("removed", {})
    if not isinstance(registered, dict):
        return ["removed: must be an object of scope -> number list"]
    findings = []
    live = {name for name in dictionary["types"]}
    for name, entry in dictionary["types"].items():
        for variant in entry.get("variants", []):
            if "fields" not in variant:
                continue
            scope = "%s::%s" % (name, variant["name"])
            if scope in registered and _is_payload_edge_only(variant):
                # Lane #2618: a retired variant keeps its single typed
                # newtype payload edge (``QueryRef`` -> ``RefStep``); that
                # is not the numbered list coming back.
                continue
            live.add(scope)
    for scope, row in registered.items():
        if not isinstance(row, list) or not all(
            isinstance(number, int) and not isinstance(number, bool)
            for number in row
        ):
            findings.append("%s: removed register row must list numbers" % scope)
        elif scope in live:
            findings.append(
                "%s: registered as removed but the numbered list is present" % scope
            )
    return findings


def removed_scope_findings(scope, entries, reserved, row):
    """A base scope is gone: its register row must pin every number.

    The expected set is the union of the base live numbers and the base
    ``reserved`` numbers: a row that omits either is incomplete, one that
    lists anything else invented a number the scope never had.
    """
    findings = []
    gone = dict(numbers(entries))
    for number in reserved:
        gone.setdefault(number, ["reserved"])
    kept = {n for n in row if isinstance(n, int) and not isinstance(n, bool)}
    for number, names in sorted(gone.items()):
        if number not in kept:
            findings.append(
                "%s: number %d (%s) was removed" % (scope, number, names[0])
            )
    for number in sorted(kept - set(gone)):
        findings.append(
            "%s: removed register row lists number %d, which the scope "
            "never used" % (scope, number)
        )
    return findings


def compare(base, head, base_major=None, head_major=None, seeds=()):
    base = _normalize_historical_as_of_visibility_timeout(base)
    findings = self_findings(head) + removal_findings(head)
    if "numbering" not in base:
        return findings
    findings.extend(
        reply_optionality_findings(base, head, base_major, head_major, seeds)
    )
    now = {scope: (numbers(e), set(r)) for scope, e, r in scopes(head)}
    registered = head.get("removed", {})
    if not isinstance(registered, dict):
        registered = {}
    base_removed = base.get("removed", {})
    if not isinstance(base_removed, dict):
        base_removed = {}
    for scope, entries, reserved in scopes(base):
        target = now.get(scope)
        if target is None:
            # The whole list is gone: only legitimate with a register row
            # that pins every number the scope used.
            row = registered.get(scope)
            if not isinstance(row, list):
                findings.append("%s: the whole numbered list was removed" % scope)
            else:
                findings.extend(
                    removed_scope_findings(scope, entries, reserved, row)
                )
            continue
        live, retired = target
        for number, names in sorted(numbers(entries).items()):
            if number in retired:
                continue
            if number not in live:
                findings.append(
                    "%s: number %d (%s) was removed" % (scope, number, names[0])
                )
            elif live[number][0] != names[0]:
                findings.append(
                    "%s: number %d was %s and now is %s"
                    % (scope, number, names[0], live[number][0])
                )
        for number in sorted(set(reserved) - retired):
            findings.append("%s: retired number %d was freed" % (scope, number))
    for scope, row in sorted(base_removed.items()):
        if not isinstance(row, list):
            findings.append("%s: removed register row was dropped" % scope)
            continue
        kept = {
            n for n in row if isinstance(n, int) and not isinstance(n, bool)
        }
        head_row = registered.get(scope)
        if not isinstance(head_row, list):
            findings.append("%s: removed register row was dropped" % scope)
            continue
        head_kept = {
            n for n in head_row if isinstance(n, int) and not isinstance(n, bool)
        }
        for number in sorted(kept - head_kept):
            findings.append(
                "%s: removed register row lost number %d" % (scope, number)
            )
        for number in sorted(head_kept - kept):
            findings.append(
                "%s: removed register row gained number %d" % (scope, number)
            )
    return findings


def git_text(root, rev, path):
    """The file at ``rev``; None where it did not exist."""
    listed = subprocess.run(
        ["git", "-C", str(root), "ls-tree", "--name-only", rev, "--", path],
        capture_output=True,
        check=True,
    )
    if not listed.stdout.strip():
        return None
    shown = subprocess.run(
        ["git", "-C", str(root), "show", "%s:%s" % (rev, path)],
        capture_output=True,
        check=True,
    )
    return shown.stdout.decode("utf-8")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--base", required=True, help="base revision")
    args = parser.parse_args(argv)
    root = Path(__file__).resolve().parents[4]
    try:
        head = json.loads((root / DICTIONARY).read_text(encoding="utf-8"))
        head_major = query_major(
            (root / RUST_MAJOR_FILE).read_text(encoding="utf-8")
        )
        old = git_text(root, args.base, DICTIONARY)
        rust = git_text(root, args.base, RUST_MAJOR_FILE)
        base_major = query_major(rust) if rust is not None else None
        seeds = nested_reply_types(root, head.get("types", {}))
        findings = compare(
            json.loads(old) if old else {}, head, base_major, head_major, seeds
        )
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError) as exc:
        print("wire_numbers_check.py: %s" % exc, file=sys.stderr)
        return 2
    for finding in findings:
        print("::error file=%s::%s" % (DICTIONARY, finding))
    print("wire numbers: %d problem(s)" % len(findings))
    return 1 if findings else 0


if __name__ == "__main__":
    sys.exit(main())
