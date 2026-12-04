"""Check output refresh boundaries on generated synthetic author models.

Two tests each contain nine subtests: valid output and a missing-RemoveField
negative control. Separate tests reject unknown semantics and verify visibility.
This is an offline projection gate, not live designer/engine acceptance.
"""

import copy
from decimal import Context, Decimal, Inexact, getcontext, localcontext
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

from author_output_refresh_oracle import (
    RefreshMismatch, Table, UnsupportedRefresh, aggregate, check_output, global_control, global_marker, refresh,
)
from author_test_support import ROOT, decode_json, encode_json, report_compiler, resolve_binary


if sys.flags.optimize:
    raise SystemExit("Output refresh gate requires assertions; remove -O/PYTHONOPTIMIZE")


def field(name, db=None, ty="I", **kw):
    return {"name": name, "dbfield": db or name, "dataType": ty,
            "isDimension": ty != "N", **kw}


def output(name, source=None, **kw):
    return {**field(name, **kw), "source": source or name}


SOURCE_FIELDS = [field("amount"), field("helper")]
SOURCE = Table(("amount", "helper"), ((11, 8), (None, 9), (11, 8)))
EXPECTED_CASES = frozenset((
    "ordered_subset", "derived_only", "ordered_derived_prefix", "renamed_subset",
    "unused_derived", "target_name_collision", "duplicate_source", "aggregate_subset",
    "unpivot_subset",
))


def cases():
    derive = {"op": "derive", "name": "copied", "expr": {"col": "amount"}, "isDimension": True}
    label = field("label", ty="C", length=8)
    same_values = ((11,), (None,), (11,))
    return (
        ("ordered_subset", [], [output("public", "amount")], same_values),
        ("derived_only", [derive], [output("public", "copied")], same_values),
        ("ordered_derived_prefix", [derive], [output("amount"), output("copied")],
         ((11, 11), (None, None), (11, 11))),
        ("renamed_subset", [{"op": "rename", "column": "amount", "to": "renamed"}],
         [output("public", "renamed")], same_values),
        ("unused_derived", [derive], [output("public", "amount")], same_values),
        ("target_name_collision", [], [output("helper", "amount")], same_values),
        ("duplicate_source", [], [output("first", "amount"), output("second", "amount")],
         ((11, 11), (None, None), (11, 11))),
        ("aggregate_subset", [{"op": "aggregate", "groupBy": [], "metrics": [
            {"fn": "SUM", "column": "amount", "name": "total"},
            {"fn": "COUNT", "column": "helper", "name": "count"}]}],
         [output("public", "total", ty="N", length=19, decimal=0)], ((22,),)),
        ("unpivot_subset", [{"op": "unpivot", "keep": ["helper"], "columns": [label, field("value")],
            "rows": [[{"literal": "a", "dataType": "C"}, {"col": "amount"}],
                     [{"literal": "b", "dataType": "C"}, {"literal": 0, "dataType": "I"}]],
            "emptyGroups": "keep"}], [output("public", "value")],
         ((11,), (0,), (None,), (0,), (11,), (0,))),
    )


def simple_wire(select_fields=None, steps=None):
    return {"dataFlow": {"nodes": {
        "source": {"type": "ModelTable", "moduleTablePath": "rows.tbl", "fields": SOURCE_FIELDS},
        "select": {"type": "Select", "inputNodes": ["source"],
                   "steps": steps or [], "fields": SOURCE_FIELDS if select_fields is None else select_fields},
        "default": {"type": "Output", "inputNodes": ["select"],
                    "fields": [{**field("public"), "inputField": "amount"}]},
    }}}


class ExactGlobalSum(unittest.TestCase):
    """Exercise the bounded arithmetic oracle independently of compiler fixtures."""

    def summed(self, values):
        marker = {"name": "marker", "dataType": "I", "isDimension": True, "exp": "1"}
        parent = {
            "type": "Select",
            "steps": [{"type": "AddField", "fields": ["marker"], "addField": marker}],
            "fields": [{"name": "amount"}, {"name": "marker", "inputField": "marker"}],
        }
        node = {"groupFields": ["MARKER"], "fields": [
            {"name": "total", "inputField": "amount", "aggType": "SUM"},
            {"name": "present", "inputField": "amount", "aggType": "COUNT"},
        ]}
        return aggregate(Table(("amount", "marker"), tuple((value, 1) for value in values)),
                         node, parent)

    def check_sum(self, values, expected, count):
        context = getcontext()
        before = repr(context)
        result = self.summed(values)
        self.assertIs(getcontext(), context)
        self.assertEqual(repr(context), before, "SUM changed the caller's Decimal context")
        self.assertEqual(result.columns, ("total", "present"))
        self.assertEqual(result.rows, ((expected, count),))
        self.assertIs(type(result.rows[0][0]), type(expected))

    def test_sum_keeps_digits_beyond_default_decimal_precision(self):
        with localcontext(Context(prec=28)):
            self.check_sum(
                [Decimal("1234567890123456789012345678.01"), None, Decimal("0.01")],
                Decimal("1234567890123456789012345678.02"), 2,
            )

    def test_sum_ignores_narrow_caller_context_and_preserves_its_flags(self):
        with localcontext(Context(prec=3, Emin=-2, Emax=2, clamp=1)) as context:
            for signal in context.traps:
                context.traps[signal] = False
            context.flags[Inexact] = True
            for values, expected in (
                ([Decimal("1234567890123456789012345678.01"), Decimal("0.01")],
                 Decimal("1234567890123456789012345678.02")),
                ([Decimal("1E+40"), 1],
                 Decimal("10000000000000000000000000000000000000001")),
                ([Decimal("0.000000000000000000000000000001"),
                  Decimal("0.000000000000000000000000000002")],
                 Decimal("0.000000000000000000000000000003")),
                ([Decimal("1234567890123456789012345678.01"),
                  Decimal("-1234567890123456789012345678")], Decimal("0.01")),
            ):
                with self.subTest(values=values):
                    self.check_sum(values, expected, 2)

    def test_sum_preserves_null_empty_and_large_integer_semantics(self):
        for values, expected, count in (
            ([], None, 0),
            ([None, None], None, 0),
            ([None, Decimal("0.00")], Decimal("0.00"), 1),
            ([9007199254740993, None, 2], 9007199254740995, 2),
        ):
            with self.subTest(values=values):
                self.check_sum(values, expected, count)


class OutputRefresh(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.binary = resolve_binary(os.environ.get("TBLGEN"))
        os.environ["TBLGEN"] = cls.binary
        report_compiler()
        tmp = tempfile.TemporaryDirectory(prefix="tblgen-output-refresh-")
        cls.addClassCleanup(tmp.cleanup)
        work = Path(tmp.name)
        (work / "rows.tbl").write_text(encode_json({"dimensions": SOURCE_FIELDS}), encoding="utf-8")
        cls.compiled = []
        fixtures = cases()
        if len(fixtures) != len(EXPECTED_CASES) or {c[0] for c in fixtures} != EXPECTED_CASES:
            raise AssertionError("output refresh case manifest is incomplete or duplicated")
        for name, steps, contract, expected in fixtures:
            document = {"authorVersion": 1, "sources": {"rows": "rows.tbl"}, "from": "rows",
                        "steps": steps, "output": contract}
            author = work / (name + ".author.json")
            author.write_text(encode_json(document), encoding="utf-8")
            result = subprocess.run(
                [cls.binary, "author", "gen", str(author), "--model-path", str(work / (name + ".tbl"))],
                cwd=ROOT, capture_output=True, text=True, check=False,
            )
            if result.returncode:
                raise AssertionError(f"{name} compilation failed (exit {result.returncode}): {result.stderr}")
            cls.compiled.append((name, decode_json(result.stdout), contract, expected))

    def test_generated_models_keep_only_contract_columns_and_values(self):
        for name, wire, contract, expected in self.compiled:
            with self.subTest(case=name):
                check_output(refresh(wire, {"rows": SOURCE}), contract, expected)

    def test_missing_terminal_removal_is_detected(self):
        for name, wire, contract, expected in self.compiled:
            with self.subTest(case=name):
                mutant = copy.deepcopy(wire)
                nodes = mutant["dataFlow"]["nodes"]
                tail = nodes[nodes["default"]["inputNodes"][0]]
                self.assertEqual(tail["type"], "Select")
                removed = [s for s in tail["steps"] if s["type"] == "RemoveField"]
                self.assertEqual(len(removed), 1, "fixture must contain one explicit projection")
                tail["steps"] = [s for s in tail["steps"] if s["type"] != "RemoveField"]
                # UnsupportedRefresh, malformed fixtures and compiler errors are
                # not negative-control success: only a proven mismatch is.
                with self.assertRaises(RefreshMismatch):
                    check_output(refresh(mutant, {"rows": SOURCE}), contract, expected)

    def test_unknown_or_ambiguous_semantics_are_rejected(self):
        unknown = []
        node = simple_wire()
        node["dataFlow"]["nodes"]["select"]["type"] = "Unsupported"
        unknown.append(node)
        unknown.append(simple_wire(steps=[{"type": "Filter", "filter": "[amount] > 0", "fields": ["amount"]}]))
        unknown.append(simple_wire(steps=[{"type": "Refactor", "fields": ["amount"],
                                          "refactor": {"rename": "changed", "dataType": "N"}}]))
        unknown.append(simple_wire(steps=[{"type": "AddField", "fields": ["extra"],
                                          "addField": {"name": "extra", "exp": "[amount] + 1"}}]))
        unknown.append(simple_wire(select_fields=[field("amount"), field("amount")]))
        for case_name, wire, _, _ in self.compiled:
            if case_name == "aggregate_subset":
                mutant = copy.deepcopy(wire)
                agg = next(n for n in mutant["dataFlow"]["nodes"].values() if n["type"] == "Agg")
                agg["fields"][0]["aggType"] = "AVG"
                unknown.append(mutant)
            if case_name == "unpivot_subset":
                mutant = copy.deepcopy(wire)
                pivot = next(n for n in mutant["dataFlow"]["nodes"].values() if n["type"] == "ColToRow")
                pivot["colToRowInfo"]["headers"][1] = pivot["colToRowInfo"]["headers"][0]
                unknown.append(mutant)
        for index, wire in enumerate(unknown):
            with self.subTest(case=index), self.assertRaises(UnsupportedRefresh):
                refresh(wire, {"rows": SOURCE})
        with self.assertRaises(UnsupportedRefresh):
            check_output(Table(("public",), ((None,),)), [field("public", ty="Unknown")], ((None,),))

    def test_grouped_aggregate_mutations_are_rejected(self):
        wire = next(w for name, w, _, _ in self.compiled if name == "aggregate_subset")
        for mutation in ("ordinary_input", "multiple_groups", "nonconstant_marker", "missing_marker",
                         "ambiguous_marker", "missing_flag", "false_flag", "input_binding",
                         "origin_binding", "hidden_control", "wrong_edits"):
            with self.subTest(mutation=mutation):
                mutant = copy.deepcopy(wire)
                nodes = mutant["dataFlow"]["nodes"]
                agg = next(n for n in nodes.values() if n["type"] == "Agg")
                control = agg["fields"][0]
                if mutation == "ordinary_input":
                    agg["groupFields"] = ["amount"]
                elif mutation == "multiple_groups":
                    agg["groupFields"].append("helper")
                elif mutation == "nonconstant_marker":
                    control["exp"] = "[helper]"
                elif mutation == "missing_marker":
                    agg["fields"].remove(control)
                elif mutation == "ambiguous_marker":
                    agg["fields"].append({**control, "name": control["name"].swapcase()})
                elif mutation == "missing_flag":
                    del control["isAggFun"]
                elif mutation == "false_flag":
                    control["isAggFun"] = False
                elif mutation == "input_binding":
                    control["inputField"] = agg["fields"][1]["inputField"]
                elif mutation == "origin_binding":
                    control["originalNode"] = "source"
                elif mutation == "hidden_control":
                    control["hidden"] = True
                else:
                    control["modifiedInfo"]["hidden"] = True
                # Unsupported grouping is not evidence of a contract mismatch;
                # it must fail closed instead of being run as a global SUM.
                with self.assertRaises(UnsupportedRefresh):
                    refresh(mutant, {"rows": SOURCE})

    def test_global_marker_reference_case_does_not_change_its_identity(self):
        _, wire, contract, expected = next(c for c in self.compiled if c[0] == "aggregate_subset")
        for case in (str.lower, str.upper):
            mutant = copy.deepcopy(wire)
            agg = next(n for n in mutant["dataFlow"]["nodes"].values() if n["type"] == "Agg")
            agg["groupFields"] = [case(agg["groupFields"][0])]
            check_output(refresh(mutant, {"rows": SOURCE}), contract, expected)

    def test_global_marker_allows_only_one_explicit_safe_cleanup(self):
        # Keep the old mathematical-shape guard independently of the new
        # generated control. This shape must never become refresh evidence.
        agg = {"fields": [{"name": "total", "inputField": "copy", "aggType": "SUM"}],
               "groupFields": ["MARKER"]}
        parent = {"type": "Select", "steps": [
            {"type": "AddField", "fields": ["copy"], "addField": {"name": "copy", "exp": "[amount]"}},
            {"type": "AddField", "fields": ["MARKER"], "addField": {
                "name": "MARKER", "dataType": "I", "isDimension": True, "exp": "1"}},
            {"type": "RemoveField", "fields": ["amount"]},
        ], "fields": [{"name": "copy"}, {"name": "MARKER", "inputField": "MARKER"}]}
        self.assertEqual(parent["steps"][-1]["type"], "RemoveField")
        self.assertEqual(global_marker(agg, parent), agg["groupFields"][0])
        for mutation in ("marker", "operand", "duplicate", "extra_remove", "extra_filter"):
            candidate = copy.deepcopy(parent)
            cleanup = candidate["steps"][-1]
            if mutation == "marker":
                cleanup["fields"].append(agg["groupFields"][0].swapcase())
            elif mutation == "operand":
                cleanup["fields"].append(agg["fields"][0]["inputField"])
            elif mutation == "duplicate":
                cleanup["fields"].append(cleanup["fields"][0].swapcase())
            elif mutation == "extra_remove":
                candidate["steps"].append(copy.deepcopy(cleanup))
            else:
                candidate["steps"].append({"type": "Filter", "filter": "1=1", "fields": []})
            with self.subTest(mutation=mutation), self.assertRaises(UnsupportedRefresh):
                global_marker(agg, candidate)

    def test_computed_control_is_materialized_and_requires_executable_cleanup(self):
        _, wire, contract, expected = next(c for c in self.compiled if c[0] == "aggregate_subset")
        nodes = wire["dataFlow"]["nodes"]
        agg_key, = [key for key, node in nodes.items() if node["type"] == "Agg"]
        agg = nodes[agg_key]
        control = global_control(agg)
        exposed = copy.deepcopy(wire)
        exposed_nodes = exposed["dataFlow"]["nodes"]
        exposed_nodes["default"]["inputNodes"] = [agg_key]
        exposed_nodes["default"]["fields"] = [
            {"name": f["name"], "inputField": f["name"]} for f in agg["fields"]]
        self.assertEqual(refresh(exposed, {"rows": SOURCE}),
                         Table((control["name"], "total", "count"), ((1, 22, 3),)))
        self.assertEqual(refresh(exposed, {"rows": Table(SOURCE.columns, ())}),
                         Table((control["name"], "total", "count"), ((None, None, 0),)))
        cleanup_key, = [key for key, node in nodes.items()
                        if node.get("inputNodes") == [agg_key]]
        self.assertEqual(nodes[cleanup_key]["steps"],
                         [{"type": "RemoveField", "fields": [control["name"]]}])
        mutant = copy.deepcopy(wire)
        mutant["dataFlow"]["nodes"][cleanup_key]["steps"] = []
        with self.assertRaises(RefreshMismatch):
            check_output(refresh(mutant, {"rows": SOURCE}), contract, expected)

    def test_old_unprojected_constant_marker_is_not_refresh_stability_evidence(self):
        marker = {"name": "marker", "dataType": "I", "isDimension": True, "exp": "1"}
        wire = simple_wire(steps=[{"type": "AddField", "fields": ["marker"], "addField": marker}],
                           select_fields=[*SOURCE_FIELDS, {"name": "marker", "inputField": "marker"}])
        nodes = wire["dataFlow"]["nodes"]
        nodes["agg"] = {"type": "Agg", "inputNodes": ["select"], "groupFields": ["MARKER"],
                        "fields": [{"name": "public", "inputField": "amount", "aggType": "COUNT"}]}
        nodes["default"]["inputNodes"] = ["agg"]
        nodes["default"]["fields"] = [{"name": "public", "inputField": "public"}]
        self.assertEqual(aggregate(Table(("amount", "helper", "marker"),
                                        tuple((*row, 1) for row in SOURCE.rows)),
                                   nodes["agg"], nodes["select"]).rows, ((2,),))
        with self.assertRaises(UnsupportedRefresh):
            refresh(wire, {"rows": SOURCE})

    def test_saved_visibility_and_exact_output_types(self):
        for flags, columns in (
            ({"hidden": True}, ("public",)),
            ({"invalid": True}, ("public",)),
            ({"invalid": True, "isOriginalFieldInvalid": True}, ("public", "helper")),
            ({"disabled": True}, ("public", "helper")),
        ):
            with self.subTest(flags=flags):
                wire = simple_wire(select_fields=[field("amount"), {**field("helper"), **flags}])
                self.assertEqual(refresh(wire, {"rows": SOURCE}).columns, columns)
        for kind in ("I", "N"):
            with self.subTest(type=kind), self.assertRaises(RefreshMismatch):
                check_output(Table(("public",), ((True,),)), [field("public", ty=kind)], ((1,),))
        with self.assertRaises(RefreshMismatch):
            check_output(Table(("public",), ((Decimal("100000000000000.02"),),)),
                         [field("public", ty="N")], ((Decimal("100000000000000.01"),),))


if __name__ == "__main__":
    unittest.main()
