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

The only exceptions are the numberings in ``HISTORICAL_CORRECTIONS``: the
dictionary described another numbering than its codec there (#2832), and
exactly the recorded former numbering may turn into exactly the recorded one
of the codec.

A ``wire_shape`` says where the ordinary rule does not describe the bytes: an
extension type, a tag, the first number of a flattened struct.  It is compared
with the base as well: what a type, a member or a variant had there stays, and
one that had none does not get one.  ``only_in`` is left out, it says where a
variant is accepted and not how it is written.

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


# Numberings that never matched their codec (#2832): scope -> (the names the
# dictionary had under its numbers, the names the codec has, its retired
# numbers).  A correction holds only while the base has exactly the former
# numbering and the head exactly the latter; it is inert once the corrected
# dictionary is the base.  Nothing may be added here to renumber a codec.
HISTORICAL_CORRECTIONS = {
    "DbResponse::AsOfVisibilityTimeout": (
        ["code", "message", "requested", "visible_through", "blocking_version"],
        {0: "fault", 1: "requested", 2: "visible_through", 3: "blocking_version"},
        [],
    ),
    "DbResponse::Error": (["code", "message"], {0: "0"}, []),
    # Every value of these is written as plain MessagePack, without a number.
    "DVal": (
        [
            "Null", "Bool", "Int", "Uint", "Float", "Binary", "String",
            "Array", "Map", "Executable", "ReflectiveKey",
        ],
        {},
        [],
    ),
    "QueryValue": (
        [
            "Null", "Bool", "Int", "F64", "Dec", "Big", "Str", "Bin",
            "List", "Set", "Map",
        ],
        {},
        [],
    ),
    "QueryResultValue": (
        ["Unresolved", "UnresolvedRaw", "Call", "SubBatch", "Loop", "Grant"],
        {},
        [],
    ),
    "FieldRuleDto": (
        ["path", "type", "constraints", "keyset_safe"],
        {0: "path", 1: "type", 2: "keyset_safe", 3: "constraints"},
        [],
    ),
    "FieldTarget": (
        ["Source", "Output", "RecordIdentity"],
        {0: "Output", 1: "RecordIdentity"},
        [],
    ),
    "FilterValue::Param": (["name"], {0: "slot"}, []),
    # A request member the dictionary lacked, not a new one.
    "GroupBy": (
        ["fields", "having"],
        {0: "fields", 1: "having", 2: "output_slots"},
        [],
    ),
    "NavStep": (
        [
            "Field", "Index", "IndexFromEnd", "All", "Count",
            "ProjectedColumn", "Identity", "NestedResult",
        ],
        {
            0: "Field", 1: "Index", 2: "All", 3: "Count",
            4: "ProjectedColumn", 5: "Identity", 6: "NestedResult",
        },
        [],
    ),
    "QueryRecord": (
        ["Direct", "Inserted", "IdBytes"],
        {22: "Full", 23: "Projection", 24: "Result"},
        [],
    ),
    # Its codes count from 1.
    "SchemaMigrationOperationKind": (
        [
            "CreateTable", "DropTable", "RenameTable", "CreateIndex",
            "DropIndex", "RenameIndex", "SetTableSchema", "AddSchemaRule",
            "RemoveSchemaRule", "CreateFunction", "DropFunction",
            "RenameFunction", "CheckFunction", "AlterFunction",
            "CreateValidator", "DropValidator", "RenameValidator",
            "BindValidator", "UnbindValidator",
        ],
        {
            1: "CreateTable", 2: "DropTable", 3: "RenameTable",
            4: "CreateIndex", 5: "DropIndex", 6: "RenameIndex",
            7: "SetTableSchema", 8: "AddSchemaRule", 9: "RemoveSchemaRule",
            10: "CreateFunction", 11: "DropFunction", 12: "RenameFunction",
            13: "CheckFunction", 14: "AlterFunction", 15: "CreateValidator",
            16: "DropValidator", 17: "RenameValidator", 18: "BindValidator",
            19: "UnbindValidator",
        },
        [],
    ),
    "TypedReplyDto": (
        [
            "ExportStartReceipt", "ExportStatusReceipt", "ExportCancelReceipt",
            "ChangesSinceResponse", "SchemaMigrationApplyResult",
            "SchemaMigrationPlanResult", "SchemaMigrationStatusResult",
            "SeedRepositoryStatusLive",
        ],
        {
            0: "ExportStartReceipt", 1: "ExportStatusReceipt",
            2: "ExportCancelReceipt", 4: "ChangesSinceResponse",
            5: "SchemaMigrationApplyResult", 6: "SchemaMigrationPlanResult",
            7: "SchemaMigrationStatusResult", 8: "SeedRepositoryStatusLive",
            11: "ListSubscriptions", 12: "ListPublications", 13: "ListIndexes",
            15: "RepoReceipt", 16: "AccessTree",
            17: "FunctionValidatorReceipt", 18: "SchemaReceipt",
            20: "BufferConfig", 21: "DictionaryReceipt", 25: "DescribeTable",
            26: "ListDirectory", 27: "BackupReceipt",
        },
        [3, 14, 19],
    ),
}


def corrected_scopes(base, head):
    """The scopes whose recorded historical correction is exactly what
    happened between ``base`` and ``head``."""
    numbering = [
        {
            scope: ({n: names for n, names in numbers(entries).items()}, reserved)
            for scope, entries, reserved in scopes(dictionary)
        }
        for dictionary in (base, head)
    ]
    out = set()
    for scope, (was, now, retired) in HISTORICAL_CORRECTIONS.items():
        former = ({number: [name] for number, name in enumerate(was)}, [])
        latter = ({number: [name] for number, name in now.items()}, retired)
        found = numbering[0].get(scope), numbering[1].get(scope, ({}, []))
        if found == (former, latter):
            out.add(scope)
    return out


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


def shapes(dictionary):
    """(place, the ``wire_shape`` there or {}) of every type and member."""
    for name, entry in dictionary["types"].items():
        yield name, entry.get("wire_shape", {})
        owners = [(name, entry)]
        owners.extend(
            ("%s::%s" % (name, variant["name"]), variant)
            for variant in entry.get("variants", [])
        )
        for owner, holder in owners:
            for member in holder.get("fields", []):
                yield "%s.%s" % (owner, member["name"]), member.get("wire_shape", {})


def forms(texts):
    """The wire types of a variant or of a type: one, or a list."""
    return [texts] if isinstance(texts, str) else list(texts)


def shape_findings(base, head):
    """What is written in another way than at ``base``."""
    before = dict(shapes(base))
    if not any(before.values()):
        return []  # a dictionary from before the vocabulary
    findings = []
    for place, now in shapes(head):
        was = before.get(place)
        if was is None:
            continue
        for key in ("as", "flatten", "tagged"):
            if was.get(key) != now.get(key):
                findings.append(
                    "%s: `%s` was %s and now is %s"
                    % (place, key, was.get(key), now.get(key))
                )
        # A further form may follow the ones that are there.
        old, new = forms(was.get("one_of", [])), forms(now.get("one_of", []))
        if new[: len(old)] != old or (new and not old):
            findings.append("%s: `one_of` was %s and now is %s" % (place, old, new))
        for key in ("bare", "shared", "split"):
            old, new = was.get(key, {}), now.get(key, {})
            for variant, how in old.items():
                if variant not in new:
                    findings.append("%s: `%s` lost %s" % (place, key, variant))
                    continue
                kept, written = forms(how), forms(new[variant])
                same = written[: len(kept)] == kept
                if key == "shared":
                    same = written == kept
                if not same:
                    findings.append(
                        "%s: `%s` had %s as %s and now has it as %s"
                        % (place, key, variant, kept, written)
                    )
    return findings


def self_findings(dictionary):
    findings = []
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
    findings = self_findings(head) + removal_findings(head)
    if "numbering" not in base:
        return findings
    findings.extend(shape_findings(base, head))
    corrected = corrected_scopes(base, head)
    findings.extend(
        finding
        for finding in reply_optionality_findings(
            base, head, base_major, head_major, seeds
        )
        if finding.split(": ", 1)[0] not in corrected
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
        owner, _, variant = scope.partition("::")
        # The payload list of a variant a correction took away goes with it.
        gone = owner in corrected and variant not in (
            HISTORICAL_CORRECTIONS[owner][1].values()
        )
        if scope in corrected or (target is None and gone):
            continue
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
