import copy
import json
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[5]
sys.path.insert(0, str(ROOT / "scripts" / "ci" / "gates" / "compiled"))

import wire_numbers_check as check  # noqa: E402


def dictionary(variants, reserved=None):
    entry = {"variants": [{"name": n} if i is None else {"name": n, "id": i} for n, i in variants]}
    if reserved is not None:
        entry["reserved"] = reserved
    return {"numbering": 1, "types": {"Op": entry}}


BASE = dictionary([("A", None), ("B", None)])


def removed_dictionary(rows):
    head = dictionary([("A", 0)])
    head["types"] = {}
    head["removed"] = rows
    return head


class WireNumbers(unittest.TestCase):
    def test_appending_passes(self):
        head = dictionary([("A", None), ("B", None), ("C", None)])
        self.assertEqual(check.compare(BASE, head), [])

    def test_removal_is_named(self):
        found = check.compare(BASE, dictionary([("A", None)]))
        self.assertEqual(found, ["Op: number 1 (B) was removed"])

    def test_insertion_reuses_a_number(self):
        head = dictionary([("A", None), ("C", None), ("B", None)])
        self.assertEqual(check.compare(BASE, head), ["Op: number 1 was B and now is C"])

    def test_retiring_passes_and_reuse_of_retired_fails(self):
        retired = dictionary([("A", 0)], [1])
        self.assertEqual(check.compare(BASE, retired), [])
        found = check.compare(retired, dictionary([("A", 0), ("C", 1)]))
        self.assertIn("Op: retired number 1 was freed", found)

    def test_base_without_numbering_checks_head_only(self):
        head = dictionary([("A", 3), ("B", 3)])
        self.assertEqual(check.compare({}, head), ["Op: number 3 is used by A, B"])

    def test_whole_scope_gone_without_register_fails(self):
        head = dictionary([("A", 0)])
        del head["types"]["Op"]
        self.assertEqual(
            check.compare(BASE, head), ["Op: the whole numbered list was removed"]
        )

    def test_whole_scope_gone_with_register_passes(self):
        head = removed_dictionary({"Op": [0, 1]})
        self.assertEqual(check.compare(BASE, head), [])

    def test_register_row_must_pin_every_removed_number(self):
        head = removed_dictionary({"Op": [1]})
        self.assertEqual(
            check.compare(BASE, head), ["Op: number 0 (A) was removed"]
        )

    def test_register_row_lists_unknown_number(self):
        head = removed_dictionary({"Op": [0, 1, 7]})
        self.assertEqual(
            check.compare(BASE, head),
            ["Op: removed register row lists number 7, which the scope never used"],
        )

    def test_registered_scope_coming_back_fails(self):
        head = removed_dictionary({"Op": [0, 1]})
        found = check.compare(BASE, head)
        self.assertEqual(found, [])
        reused = removed_dictionary({"Op": [0, 1]})
        reused["types"]["Op"] = BASE["types"]["Op"]
        self.assertEqual(
            check.compare(BASE, reused),
            ["Op: registered as removed but the numbered list is present"],
        )

    def test_freed_register_number_fails(self):
        head = removed_dictionary({"Op": [0, 1]})
        self.assertEqual(check.compare(BASE, head), [])
        freed = removed_dictionary({"Op": [1]})
        self.assertEqual(
            check.compare(head, freed), ["Op: removed register row lost number 0"]
        )

    def test_register_row_must_cover_base_reserved_numbers(self):
        base = dictionary([("A", 0)], [1])
        head = removed_dictionary({"Op": [0, 1]})
        head["types"] = {}
        self.assertEqual(check.compare(base, head), [])
        head["removed"] = {"Op": [0]}
        self.assertEqual(
            check.compare(base, head), ["Op: number 1 (reserved) was removed"]
        )

    def test_historical_row_may_not_expand(self):
        head = removed_dictionary({"Op": [0, 1]})
        self.assertEqual(check.compare(BASE, head), [])
        grown = removed_dictionary({"Op": [0, 1, 2]})
        self.assertEqual(
            check.compare(head, grown), ["Op: removed register row gained number 2"]
        )

    def test_dropped_empty_register_row_fails(self):
        head = removed_dictionary({"Op": []})
        head["types"] = {}
        self.assertEqual(
            check.compare(BASE, head),
            ["Op: number 0 (A) was removed", "Op: number 1 (B) was removed"],
        )
        gone = removed_dictionary({})
        self.assertEqual(
            check.compare(head, gone), ["Op: removed register row was dropped"]
        )

    def test_malformed_historical_row_does_not_crash_compare(self):
        head = removed_dictionary({"Op": [0, 1]})
        self.assertEqual(check.compare(BASE, head), [])
        broken = removed_dictionary({"Op": 5})
        self.assertEqual(
            check.compare(head, broken),
            [
                "Op: removed register row must list numbers",
                "Op: removed register row was dropped",
            ],
        )

    def test_malformed_register_row_is_named(self):
        head = removed_dictionary({"Op": "gone"})
        self.assertEqual(
            check.compare({}, head), ["Op: removed register row must list numbers"]
        )
        head = removed_dictionary({"removed": 5})
        head["removed"] = 5
        self.assertEqual(
            check.compare({}, head),
            ["removed: must be an object of scope -> number list"],
        )

    def test_variant_scope_gone_with_register_row_passes(self):
        """#2618: a variant's numbered list (``FilterValue::QueryRef``) can
        be retired like a type's: only with a register row that pins every
        number; the row must not survive the list coming back."""
        base = dictionary([("A", None)])
        base["types"]["Op"]["variants"].append(
            {"name": "V", "fields": [{"name": "a"}, {"name": "b"}]}
        )
        head = json.loads(json.dumps(base))
        del head["types"]["Op"]["variants"][1]["fields"]
        head["removed"] = {"Op::V": [0, 1]}
        self.assertEqual(check.compare(base, head), [])
        head["removed"] = {}
        self.assertEqual(
            check.compare(base, head),
            ["Op::V: the whole numbered list was removed"],
        )
        head["removed"] = {"Op::V": [0, 1]}
        head["types"]["Op"]["variants"][1]["fields"] = [{"name": "a"}, {"name": "b"}]
        self.assertEqual(
            check.compare(base, head),
            ["Op::V: registered as removed but the numbered list is present"],
        )

    def test_retired_variant_keeps_a_single_typed_payload_edge(self):
        """#2618: the retired ``FilterValue::QueryRef`` variant keeps its
        newtype edge to ``RefStep`` so the reply closure stays machine
        readable; the edge is no numbered member, and dropping the row (or
        growing a second member) is still refused."""
        base = dictionary([("A", None)])
        base["types"]["Op"]["variants"].append(
            {"name": "V", "shape": "newtype", "fields": [{"name": "a"}, {"name": "b"}]}
        )
        head = json.loads(json.dumps(base))
        head["types"]["Op"]["variants"][1]["fields"] = [
            {"name": "0", "wire": "0", "type": "RefStep", "serde": []}
        ]
        head["removed"] = {"Op::V": [0, 1]}
        self.assertEqual(check.compare(base, head), [])
        head["removed"] = {}
        self.assertEqual(
            check.compare(base, head),
            ["Op::V: number 0 was a and now is 0", "Op::V: number 1 (b) was removed"],
        )
        head["removed"] = {"Op::V": [0, 1]}
        head["types"]["Op"]["variants"][1]["fields"].append({"name": "extra"})
        # A second member means the numbered list is back: the register row
        # is named, and (new) the numbering checks see the scope again.
        found = check.compare(base, head)
        self.assertIn("Op::V: registered as removed but the numbered list is present", found)
        self.assertIn("Op::V: number 0 was a and now is 0", found)
        self.assertIn("Op::V: number 1 was b and now is extra", found)

    def test_payload_edge_exception_needs_newtype_typed_untagged_single_field(self):
        """#2618: the retirement exception holds only for a real newtype
        edge — the variant declares ``shape: "newtype"`` and carries exactly
        one field named ``0``, with a type and no explicit
        ``id``/``numeric_id``.  Every other shape is the numbered list
        coming back and is refused even though the register row is still
        there."""
        edge = {"name": "0", "wire": "0", "type": "RefStep", "serde": []}
        self.assertTrue(check._is_payload_edge_only({"shape": "newtype", "fields": [edge]}))
        for variant in (
            {"shape": "newtype", "fields": [edge, {"name": "extra"}]},  # second member
            {  # not named 0
                "shape": "newtype",
                "fields": [{"name": "payload", "type": "RefStep", "serde": []}],
            },
            {"shape": "newtype", "fields": [{"name": "0", "wire": "0", "serde": []}]},
            {  # explicit id
                "shape": "newtype",
                "fields": [{"name": "0", "id": 0, "type": "RefStep", "serde": []}],
            },
            {  # explicit numeric_id
                "shape": "newtype",
                "fields": [
                    {"name": "0", "numeric_id": 0, "type": "RefStep", "serde": []}
                ],
            },
            {"shape": "newtype", "fields": []},  # empty
            {"shape": "struct", "fields": [edge]},  # wrong shape
            {"shape": "unit", "fields": [edge]},  # wrong shape
            {"fields": [edge]},  # shape missing
        ):
            self.assertFalse(check._is_payload_edge_only(variant), repr(variant))

    def test_untagged_edge_without_type_still_counts_as_coming_back(self):
        """Negative, compare level: a retired variant holding a single
        UNTYPED field named ``0`` is not the newtype edge; the register row
        no longer shields it."""
        base = dictionary([("A", None)])
        base["types"]["Op"]["variants"].append(
            {"name": "V", "shape": "newtype", "fields": [{"name": "a"}, {"name": "b"}]}
        )
        head = json.loads(json.dumps(base))
        head["types"]["Op"]["variants"][1]["fields"] = [{"name": "0"}]
        head["removed"] = {"Op::V": [0, 1]}
        found = check.compare(base, head)
        self.assertIn("Op::V: registered as removed but the numbered list is present", found)
        self.assertIn("Op::V: number 1 (b) was removed", found)

    def test_numbered_field_in_retired_variant_is_not_exempt(self):
        """Negative, compare level: an explicit ``numeric_id`` on the single
        field means the numbered list is back; the exception must not hide
        it."""
        base = dictionary([("A", None)])
        base["types"]["Op"]["variants"].append(
            {"name": "V", "shape": "newtype", "fields": [{"name": "a"}, {"name": "b"}]}
        )
        head = json.loads(json.dumps(base))
        head["types"]["Op"]["variants"][1]["fields"] = [
            {"name": "0", "numeric_id": 0, "type": "RefStep", "serde": []}
        ]
        head["removed"] = {"Op::V": [0, 1]}
        self.assertIn(
            "Op::V: registered as removed but the numbered list is present",
            check.compare(base, head),
        )

    def corrected(self, scope):
        """The dictionaries around one recorded correction (#2832)."""
        was, now, retired = check.HISTORICAL_CORRECTIONS[scope]
        owner, _, variant = scope.partition("::")

        def around(entries, reserved):
            listed = {"variants": entries} if entries else {}
            if variant:
                inner = {"name": variant, "id": 14, "fields": entries}
                listed = {"variants": [inner]}
            elif reserved:
                listed["reserved"] = reserved
            return {"numbering": 1, "types": {owner: listed}}

        base = around([{"name": name} for name in was], [])
        head = around([{"name": n, "id": i} for i, n in now.items()], retired)
        return base, head

    def test_every_recorded_correction_passes_and_cannot_be_undone(self):
        for scope in check.HISTORICAL_CORRECTIONS:
            with self.subTest(scope=scope):
                base, head = self.corrected(scope)
                self.assertEqual(check.compare(base, head), [])
                self.assertEqual(check.compare(head, head), [])
                if check.HISTORICAL_CORRECTIONS[scope][1]:
                    self.assertNotEqual(check.compare(head, base), [])

    def test_a_correction_covers_only_the_exact_former_numbering(self):
        base, head = self.corrected("NavStep")
        base["types"]["NavStep"]["variants"][7]["name"] = "Nested"
        self.assertIn(
            "NavStep: number 2 was IndexFromEnd and now is All",
            check.compare(base, head),
        )

    def test_a_correction_covers_only_the_exact_numbering_of_the_codec(self):
        base, head = self.corrected("NavStep")
        variants = head["types"]["NavStep"]["variants"]
        variants[2]["id"], variants[3]["id"] = variants[3]["id"], variants[2]["id"]
        self.assertIn(
            "NavStep: number 2 was IndexFromEnd and now is Count",
            check.compare(base, head),
        )
        base, head = self.corrected("TypedReplyDto")
        head["types"]["TypedReplyDto"]["reserved"] = [3, 14]
        self.assertIn(
            "TypedReplyDto: number 4 was SchemaMigrationApplyResult "
            "and now is ChangesSinceResponse",
            check.compare(base, head),
        )

    def test_a_correction_does_not_cover_other_types(self):
        base, head = self.corrected("FieldTarget")
        base["types"]["Other"] = copy.deepcopy(base["types"]["FieldTarget"])
        head["types"]["Other"] = copy.deepcopy(head["types"]["FieldTarget"])
        self.assertEqual(
            check.compare(base, head),
            [
                "Other: number 0 was Source and now is Output",
                "Other: number 1 was Output and now is RecordIdentity",
                "Other: number 2 (RecordIdentity) was removed",
            ],
        )

    def test_payload_lists_go_only_with_the_variants_a_correction_took(self):
        base, head = self.corrected("QueryRecord")
        base["types"]["QueryRecord"]["variants"][0]["fields"] = [{"name": "0"}]
        self.assertEqual(check.compare(base, head), [])
        base, head = self.corrected("TypedReplyDto")
        base["types"]["TypedReplyDto"]["variants"][0]["fields"] = [{"name": "0"}]
        self.assertEqual(
            check.compare(base, head),
            ["TypedReplyDto::ExportStartReceipt: the whole numbered list was removed"],
        )

    def test_a_forgotten_request_member_is_no_new_reply_member(self):
        base, head = self.corrected("GroupBy")
        base = {**base, "types": {"GroupBy": {"fields": base["types"]["GroupBy"]["variants"]}}}
        head = {**head, "types": {"GroupBy": {"fields": head["types"]["GroupBy"]["variants"]}}}
        self.assertEqual(check.compare(base, head, 5, 5, ["GroupBy"]), [])
        head["types"]["GroupBy"]["fields"][2]["name"] = "slots"
        self.assertEqual(len(check.compare(base, head, 5, 5, ["GroupBy"])), 1)

    def test_committed_dictionary_is_consistent(self):
        head = json.loads((ROOT / check.DICTIONARY).read_text(encoding="utf-8"))
        self.assertEqual(check.self_findings(head), [])



class WireShapes(unittest.TestCase):
    """What the ordinary rule does not describe may not change unnoticed."""

    def setUp(self):
        self.base = json.loads((ROOT / check.DICTIONARY).read_text(encoding="utf-8"))
        self.head = copy.deepcopy(self.base)

    def shape(self, name, member=None):
        entry = self.head["types"][name]
        if member is not None:
            entry = next(f for f in entry["fields"] if f["name"] == member)
        return entry["wire_shape"]

    def assert_one_finding(self, place):
        findings = check.compare(self.base, self.head)
        self.assertEqual(len(findings), 1, findings)
        self.assertTrue(findings[0].startswith(place + ": "), findings)

    def test_a_flattened_struct_keeps_its_first_number(self):
        self.shape("FieldRuleDto", "constraints")["flatten"] = 4
        self.assert_one_finding("FieldRuleDto.constraints")

    def test_an_extension_keeps_its_type(self):
        self.shape("DVal")["bare"]["Executable"] = "ext3<FilterValue>"
        self.assert_one_finding("DVal")

    def test_a_tag_keeps_its_form(self):
        self.shape("RepoReceiptDto")["tagged"] = "members"
        self.assert_one_finding("RepoReceiptDto")

    def test_a_shared_number_does_not_move(self):
        self.shape("NavStep")["shared"]["IndexFromEnd"] = ["ProjectedColumn", "i64"]
        self.assert_one_finding("NavStep")

    def test_a_tuple_keeps_its_order(self):
        self.shape("ScopeTable")["as"] = "(bin16, String)"
        self.assert_one_finding("ScopeTable")

    def test_a_split_variant_keeps_its_numbers(self):
        self.shape("SchemaReceiptDto")["split"]["Mutation"].reverse()
        self.assert_one_finding("SchemaReceiptDto")

    def test_a_shape_is_neither_dropped_nor_put_on_an_old_member(self):
        del self.head["types"]["RecordId"]["wire_shape"]
        self.assert_one_finding("RecordId")
        self.head = copy.deepcopy(self.base)
        self.head["types"]["CreateDbOp"]["fields"][0]["wire_shape"] = {"as": "bin"}
        self.assert_one_finding("CreateDbOp.create_db")

    def test_new_variants_forms_types_and_places_pass(self):
        value = self.shape("DVal")
        value["bare"]["Decimal"] = "ext3<String>"
        value["only_in"]["Map"].pop()
        self.shape("QueryValue")["bare"]["Big"].append("bin")
        self.shape("TableRef")["one_of"].append("u64")
        self.head["types"]["NewReply"] = {
            "kind": "struct",
            "wire_shape": {"as": "bin"},
            "fields": [],
        }
        self.assertEqual(check.compare(self.base, self.head), [])

    def test_a_base_without_the_vocabulary_is_not_compared(self):
        for entry in self.base["types"].values():
            holders = [entry] + entry.get("variants", [])
            for holder in [entry] + [f for h in holders for f in h.get("fields", [])]:
                holder.pop("wire_shape", None)
        self.assertEqual(check.compare(self.base, self.head), [])


class ReplyOptionalityTests(unittest.TestCase):
    """#2618: a success reply only gains optional members inside one major."""

    @staticmethod
    def reply(*fields):
        return {
            "numbering": 1,
            "types": {"TypedReplyDto": {"fields": list(fields)}},
        }

    def test_a_required_member_is_refused_inside_one_major(self):
        base = self.reply({"name": "a"})
        head = self.reply({"name": "a"}, {"name": "b"})
        found = check.reply_optionality_findings(base, head, 5, 5)
        self.assertEqual(len(found), 1)
        self.assertIn("new reply member 1 (b) is required", found[0])

    def test_an_optional_member_a_new_major_and_no_base_are_allowed(self):
        base = self.reply({"name": "a"})
        optional = self.reply({"name": "a"}, {"name": "b", "serde": [{"name": "default"}]})
        required = self.reply({"name": "a"}, {"name": "b"})
        self.assertEqual(check.reply_optionality_findings(base, optional, 5, 5), [])
        self.assertEqual(check.reply_optionality_findings(base, required, 5, 6), [])
        self.assertEqual(check.reply_optionality_findings(base, required, None, 5), [])


class NestedReplyClosureTests(unittest.TestCase):
    """#2618: the optionality closure must reach the nested strict types a
    success reply carries, not only the top receipt members."""

    def test_reply_payload_sources_are_harvested(self):
        """Lane #2618 round 2: the harvest reads the REAL hand-written
        ``DbResponse`` payload sources under ``wire/preflight/reply`` (not
        only the synthetic closure of the other tests), so the batch, tx
        and admin-status reply carriers join the seeds from the source
        text, ``pub(super)`` fields included."""
        types = {
            "BatchResponse": {"fields": []},
            "OperatorStatus": {"fields": []},
            "TransactionInfo": {"fields": []},
            "VisibilityState": {"fields": []},
            "FieldRuleDto": {"fields": []},
        }
        seeds = check.nested_reply_types(ROOT, types)
        for name in (
            "BatchResponse", "OperatorStatus", "TransactionInfo",
            "VisibilityState", "FieldRuleDto",
        ):
            self.assertIn(name, seeds)

    def test_batch_and_admin_reply_payloads_are_reply_roots(self):
        """Lane #2618 round 2: the closure starts from the batch reply
        (`BatchResponse`) and the admin status reply (`OperatorStatus`) too,
        not only `TypedReplyDto`."""
        types = {
            "BatchResponse": {"fields": [{"name": "results", "type": "TMap<OpSlot, QueryResult>"}]},
            "QueryResult": {"fields": [{"name": "receipt", "type": "Option<TransactionInfo>"}]},
            "TransactionInfo": {"fields": [{"name": "visibility", "type": "Option<VisibilityState>"}]},
            "VisibilityState": {"fields": []},
            "OperatorStatus": {"fields": [{"name": "repositories", "type": "Vec<StatusRepository>"}]},
            "StatusRepository": {"fields": [{"name": "effective", "type": "DurabilityOverride"}]},
            "DurabilityOverride": {"fields": []},
            "TypedReplyDto": {"fields": []},
        }
        closure = check.reply_type_closure(types)
        for name in (
            "BatchResponse", "QueryResult", "TransactionInfo", "VisibilityState",
            "OperatorStatus", "StatusRepository", "DurabilityOverride",
        ):
            self.assertIn(name, closure)

    def test_generic_wrappers_are_followed(self):
        types = {
            "TypedReplyDto": {"fields": [{"name": "a", "type": "Vec<Inner>"}]},
            "Inner": {"fields": [{"name": "x", "type": "Option<Leaf>"}]},
            "Leaf": {"fields": []},
        }
        closure = check.reply_type_closure(types)
        self.assertIn("Inner", closure)
        self.assertIn("Leaf", closure)

    def test_wrapper_names_are_not_mistaken_for_types(self):
        types = {
            "TypedReplyDto": {"fields": [{"name": "a", "type": "Option<Retention>"}]},
            "Retention": {"fields": []},
            "RetentionOverflow": {"fields": []},
        }
        closure = check.reply_type_closure(types)
        self.assertIn("Retention", closure)
        self.assertNotIn("RetentionOverflow", closure)
        self.assertNotIn("Option", closure)

    def test_new_required_member_on_nested_type_is_refused(self):
        base = {
            "numbering": 1,
            "types": {
                "TypedReplyDto": {"fields": [{"name": "a", "type": "Retention"}]},
                "Retention": {
                    "fields": [{"name": "max_age", "type": "Option<u64>"}]
                },
            },
        }
        head = json.loads(json.dumps(base))
        head["types"]["Retention"]["fields"].append({"name": "min_count"})
        found = check.compare(base, head, 5, 5)
        self.assertEqual(len(found), 1)
        self.assertIn("Retention: new reply member 1 (min_count) is required", found[0])

    def test_new_optional_member_on_nested_type_passes(self):
        base = {
            "numbering": 1,
            "types": {
                "TypedReplyDto": {"fields": [{"name": "a", "type": "Retention"}]},
                "Retention": {"fields": [{"name": "max_age"}]},
            },
        }
        head = json.loads(json.dumps(base))
        head["types"]["Retention"]["fields"].append(
            {"name": "min_count", "serde": [{"name": "default"}]}
        )
        self.assertEqual(check.compare(base, head, 5, 5), [])

    def test_new_major_leaves_nested_types_free(self):
        base = {
            "numbering": 1,
            "types": {
                "TypedReplyDto": {"fields": [{"name": "a", "type": "Retention"}]},
                "Retention": {"fields": [{"name": "max_age"}]},
            },
        }
        head = json.loads(json.dumps(base))
        head["types"]["Retention"]["fields"].append({"name": "min_count"})
        self.assertEqual(check.compare(base, head, 5, 6), [])

    def test_request_only_scope_stays_outside_the_closure(self):
        types = {
            "TypedReplyDto": {"fields": [{"name": "a", "type": "Vec<Inner>"}]},
            "Inner": {"fields": []},
            "SetRetentionOp": {"fields": [{"name": "r", "type": "Retention"}]},
            "Retention": {"fields": []},
        }
        closure = check.reply_type_closure(types)
        self.assertNotIn("SetRetentionOp", closure)

    def test_typed_query_ref_edge_reaches_ref_step_without_harvest(self):
        """#2618: the ``FilterValue::QueryRef`` newtype edge alone carries
        ``RefStep`` (and through it ``NavStep``) into the closure — no
        receipt harvest needed."""
        types = {
            "TypedReplyDto": {"fields": [{"name": "schema", "type": "FilterValue"}]},
            "FilterValue": {
                "variants": [
                    {"name": "Null", "shape": "unit", "serde": []},
                    {
                        "name": "QueryRef",
                        "shape": "newtype",
                        "serde": [],
                        "fields": [
                            {"name": "0", "wire": "0", "type": "RefStep", "serde": []}
                        ],
                    },
                ]
            },
            "RefStep": {
                "fields": [
                    {"name": "op", "wire": "op", "type": "OpSlot", "serde": []},
                    {"name": "steps", "wire": "steps", "type": "Vec<NavStep>", "serde": []},
                ]
            },
            "NavStep": {"fields": []},
        }
        closure = check.reply_type_closure(types)
        for name in ("FilterValue", "RefStep", "NavStep"):
            self.assertIn(name, closure)

    def test_committed_closure_reaches_ref_step_from_filter_value_alone(self):
        """#2618: the committed dictionary carries the typed edge, so the
        closure reaches ``RefStep`` even with no harvested seeds."""
        head = json.loads((ROOT / check.DICTIONARY).read_text(encoding="utf-8"))
        closure = check.reply_type_closure(head["types"])
        for name in ("FilterValue", "RefStep", "NavStep"):
            self.assertIn(name, closure, "%s is not covered by the typed edge" % name)

    def test_committed_closure_reaches_nested_success_reply_types(self):
        head = json.loads((ROOT / check.DICTIONARY).read_text(encoding="utf-8"))
        seeds = check.nested_reply_types(ROOT, head["types"])
        closure = check.reply_type_closure(head["types"], seeds)
        for name in (
            "BufferConfigDto",
            "FieldRuleDto",
            "Retention",
            "ConstraintsDto",
            "SchemaIndexEntry",
            "ValidatorBindingDto",
            "RefStep",
            "NavStep",
        ):
            self.assertIn(name, closure, "%s is not covered" % name)

    def test_committed_harvest_finds_the_receipt_payloads(self):
        head = json.loads((ROOT / check.DICTIONARY).read_text(encoding="utf-8"))
        seeds = check.nested_reply_types(ROOT, head["types"])
        for name in (
            "BufferConfigDto",
            "FieldRuleDto",
            "Retention",
            "SchemaIndexEntry",
            "ValidatorBindingDto",
            "RefStep",
            "NavStep",
        ):
            self.assertIn(name, seeds, "%s is not harvested" % name)

    def test_missing_receipt_sources_harvest_nothing(self):
        self.assertEqual(check.nested_reply_types(ROOT / "no-such-dir", {}), [])


if __name__ == "__main__":
    unittest.main()
