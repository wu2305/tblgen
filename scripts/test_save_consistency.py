#!/usr/bin/env python3
"""Offline CF-01/CF-02 fixtures, real gen/check, and independent row acceptance.

Usage: TBLGEN=/absolute/path/to/tblgen python3 scripts/test_save_consistency.py
Every input here is synthetic. No test records a real W1/W2 save, platform
execution, or physical extraction as passed. Those require separate evidence.
"""

import copy
from contextlib import closing
from decimal import Decimal, Overflow, localcontext
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import unittest

from author_output_refresh_oracle import Table, UnsupportedRefresh
from author_test_support import ROOT, decode_json, encode_json, report_compiler, resolve_binary
from save_consistency_oracle import (
    SyntheticMismatch, aggregate, compare_raw, evaluate, require_integer_count_metadata,
)


if sys.flags.optimize:
    raise SystemExit("Save consistency gate requires assertions; remove -O/PYTHONOPTIMIZE")


FIXTURES = ROOT / "tests" / "fixtures" / "save_consistency"
MODELS = (
    "cf01_count_character.author.json",
    "cf01_count_global.author.json",
    "cf01_count_left_join.author.json",
    "cf01_bad_count_type.spec.json",
    "cf02_independent_operands.spec.json",
    "cf02_shared_operand.spec.json",
)
ROW_CASES = frozenset((
    "cf01_grouped", "cf01_global", "cf01_empty_grouped", "cf01_empty_global",
    "cf01_left_join", "cf02_two_three", "cf02_null_and_exact",
))
RAW_FAILURES = frozenset((
    "missing_maximum", "reordered_columns", "duplicate_output_name", "incorrect_sum",
    "duplicated_result_row", "count_star", "outer_count_star", "string_count",
    "boolean_count", "decimal_count", "empty_count_null", "rounded_decimal",
))


def synthetic_inputs(case):
    return {key: Table(tuple(value["columns"]), tuple(map(tuple, value["rows"])))
            for key, value in case["inputs"].items()}


def sqlite_reference(case, sql):
    """Use independently written SQL, never wire/Output fields, for small inputs."""
    with closing(sqlite3.connect(":memory:")) as database:
        for key, source in case["inputs"].items():
            columns = source["columns"]
            # Fixture identifiers are hand-written and deliberately simple.
            if not key.isidentifier() or not all(column.isidentifier() for column in columns):
                raise AssertionError("unsafe SQLite reference fixture identifier")
            database.execute(f"CREATE TABLE {key} ({', '.join(columns)})")
            database.executemany(f"INSERT INTO {key} VALUES ({', '.join('?' for _ in columns)})",
                                 source["rows"])
        result = database.execute(sql)
        return tuple(column[0] for column in result.description), tuple(result.fetchall())


class SaveConsistency(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.binary = resolve_binary(os.environ.get("TBLGEN"))
        os.environ["TBLGEN"] = cls.binary
        report_compiler()
        temporary = tempfile.TemporaryDirectory(prefix="tblgen-save-consistency-")
        cls.addClassCleanup(temporary.cleanup)
        cls.work = Path(temporary.name)
        shutil.copytree(FIXTURES, cls.work, dirs_exist_ok=True)
        cls.rows = decode_json((cls.work / "rows_and_expected.json").read_text(encoding="utf-8"))
        cls.bad_results = decode_json((cls.work / "simulated_bad_results.json").read_text(encoding="utf-8"))
        if set(cls.rows) != ROW_CASES | {"provenance"}:
            raise AssertionError("synthetic row-case manifest changed or is incomplete")
        if set(cls.bad_results) != RAW_FAILURES | {"provenance"}:
            raise AssertionError("synthetic negative-control manifest changed or is incomplete")
        cls.wires, cls.checks, cls.spec_checks = {}, {}, {}
        for filename in MODELS:
            source = cls.work / filename
            output = source.with_suffix(".tbl")
            if filename.endswith(".author.json"):
                command = ("author", "gen", str(source), "--model-path", str(output))
            else:
                cls.spec_checks[filename] = cls.checked(source)
                command = ("gen", str(source))
            # A malformed fixture or failed compiler invocation must fail setup;
            # it must never count as detecting a negative control.
            wire = cls.cli(*command)
            output.write_text(encode_json(wire), encoding="utf-8")
            cls.wires[filename] = wire
            cls.checks[filename] = cls.checked(output)

    @classmethod
    def cli(cls, *args):
        result = subprocess.run([cls.binary, *args], cwd=ROOT, capture_output=True,
                                text=True, check=False)
        if result.returncode != 0:
            raise AssertionError(f"compiler command {args!r} failed with exit {result.returncode}: {result.stderr}")
        return decode_json(result.stdout)

    @classmethod
    def checked(cls, path):
        report = cls.cli("check", str(path))
        if len(report["files"]) != 1 or report["files"][0]["errors"]:
            raise AssertionError(f"fixture check did not succeed: {report!r}")
        return report["files"][0]

    def assert_mismatch(self, code, operation):
        with self.assertRaises(SyntheticMismatch) as failure:
            operation()
        self.assertEqual(failure.exception.code, code)

    def check_case(self, filename, case_name):
        case = self.rows[case_name]
        result = evaluate(self.wires[filename], synthetic_inputs(case))
        compare_raw(result.columns, result.rows, case["expected"])
        return result

    def test_count_character_null_empty_string_and_empty_input(self):
        for case_name, model, sql in (
            ("cf01_grouped", "cf01_count_character.author.json",
             "SELECT groupkey, COUNT(character_key) AS key_count FROM characters GROUP BY groupkey"),
            ("cf01_empty_grouped", "cf01_count_character.author.json",
             "SELECT groupkey, COUNT(character_key) AS key_count FROM characters GROUP BY groupkey"),
            ("cf01_global", "cf01_count_global.author.json",
             "SELECT COUNT(character_key) AS key_count FROM characters"),
            ("cf01_empty_global", "cf01_count_global.author.json",
             "SELECT COUNT(character_key) AS key_count FROM characters"),
        ):
            with self.subTest(case=case_name):
                require_integer_count_metadata(self.wires[model])
                self.check_case(model, case_name)
                case = self.rows[case_name]
                columns, rows = sqlite_reference(case, sql)
                compare_raw(columns, rows, case["expected"])
                self.assertEqual([(warning["rule"], warning["path"])
                                  for warning in self.checks[model]["warnings"]], [])

    def test_unprojected_global_group_still_has_its_exact_warning(self):
        mutant = copy.deepcopy(self.wires["cf01_count_global.author.json"])
        agg_key, = [key for key, node in mutant["dataFlow"]["nodes"].items() if node["type"] == "Agg"]
        agg = mutant["dataFlow"]["nodes"][agg_key]
        producer = mutant["dataFlow"]["nodes"][agg["inputNodes"][0]]
        marker = {"name": "OLD_UNPROJECTED_MARKER", "dbfield": "OLD_UNPROJECTED_MARKER",
                  "dataType": "I", "isDimension": True, "exp": "1"}
        producer["steps"].append({"type": "AddField", "fields": [marker["name"]], "addField": marker})
        producer["fields"].append({**marker, "inputField": marker["name"]})
        producer["dimensions"].append({**marker, "inputField": marker["name"]})
        agg["groupFields"] = [marker["name"]]
        path = self.work / "unprojected_global_mutant.tbl"
        path.write_text(encode_json(mutant), encoding="utf-8")
        report = self.checked(path)
        self.assertEqual([(warning["rule"], warning["path"]) for warning in report["warnings"]],
                         [("warn.agg.groupby.unprojected", f"/dataFlow/nodes/{agg_key}/groupFields/0")])
        with self.assertRaises(UnsupportedRefresh):
            evaluate(mutant, synthetic_inputs(self.rows["cf01_global"]))

    def test_count_left_join_retains_unmatched_rows_without_counting_nulls(self):
        model = "cf01_count_left_join.author.json"
        require_integer_count_metadata(self.wires[model])
        self.check_case(model, "cf01_left_join")
        case = self.rows["cf01_left_join"]
        columns, rows = sqlite_reference(case,
            "SELECT groups.groupkey AS groupkey, COUNT(keys.character_key) AS key_count "
            "FROM groups LEFT JOIN keys ON groups.group_id = keys.group_id GROUP BY groups.groupkey")
        compare_raw(columns, rows, case["expected"])
        self.assertFalse(any(w["rule"].startswith("warn.agg.") for w in self.checks[model]["warnings"]))

    def test_count_star_operand_mutations_have_specific_value_failure(self):
        for model, case_name in (
            ("cf01_count_character.author.json", "cf01_grouped"),
            ("cf01_count_global.author.json", "cf01_global"),
            ("cf01_count_left_join.author.json", "cf01_left_join"),
        ):
            with self.subTest(case=case_name):
                mutant = copy.deepcopy(self.wires[model])
                nodes = mutant["dataFlow"]["nodes"]
                agg, = [node for node in nodes.values() if node["type"] == "Agg"]
                metric, = [field for field in agg["fields"] if field.get("aggType") == "COUNT"]
                operand = metric["inputField"]
                producer = nodes[agg["inputNodes"][0]]
                copied, = [step for step in producer["steps"]
                           if step.get("addField", {}).get("name") == operand]
                self.assertNotEqual(copied["addField"]["exp"], "1")
                # Synthetic COUNT(non-NULL constant) is equivalent to COUNT(*).
                # It preserves apparently correct I metadata while corrupting
                # NULL and outer-join semantics.
                copied["addField"]["exp"] = "1"
                for field in producer["fields"]:
                    if field.get("name") == operand:
                        field["exp"] = "1"
                require_integer_count_metadata(mutant)
                case = self.rows[case_name]
                result = evaluate(mutant, synthetic_inputs(case))
                self.assert_mismatch("values", lambda: compare_raw(result.columns, result.rows, case["expected"]))

    def test_count_metadata_bad_variant_has_exact_warning_and_metadata_failure(self):
        model = "cf01_bad_count_type.spec.json"
        self.assertEqual([(warning["rule"], warning["path"]) for warning in self.spec_checks[model]["warnings"]],
                         [("warn.agg.count.type", "/nodes/1/fields/1/dataType")])
        self.assertEqual([(warning["rule"], warning["path"]) for warning in self.checks[model]["warnings"]],
                         [("warn.agg.count.type", "/dataFlow/nodes/agg/fields/1/dataType")])
        # The correct numeric answer alone does not prove saved metadata is I.
        self.check_case(model, "cf01_grouped")
        self.assert_mismatch("metadata", lambda: require_integer_count_metadata(self.wires[model]))

    def test_count_metadata_mirrors_and_json_scalar_types_are_not_repaired(self):
        for location in ("agg_fields", "agg_measures", "output_fields", "output_measures", "top_measures"):
            for attribute, value in (("dataType", "C"), ("decimal", False), ("length", "19"), ("isDimension", 0)):
                with self.subTest(location=location, attribute=attribute):
                    mutant = copy.deepcopy(self.wires["cf01_count_global.author.json"])
                    nodes = mutant["dataFlow"]["nodes"]
                    agg, = [node for node in nodes.values() if node["type"] == "Agg"]
                    if location.startswith("agg_"):
                        fields = agg[location.removeprefix("agg_")]
                    elif location.startswith("output_"):
                        fields = nodes["default"][location.removeprefix("output_")]
                    else:
                        fields = mutant["measures"]
                    field, = [field for field in fields if field["name"] == "key_count"]
                    field[attribute] = value
                    self.assert_mismatch("metadata", lambda: require_integer_count_metadata(mutant))

    def test_max_sum_two_three_and_independent_copy_control(self):
        for model in ("cf02_independent_operands.spec.json", "cf02_shared_operand.spec.json"):
            with self.subTest(model=model):
                result = self.check_case(model, "cf02_two_three")
                self.assertEqual(result.columns, ("groupkey", "maximum", "total"))
                self.assertEqual(result.rows, (("g", 3, 5),))
        case = self.rows["cf02_two_three"]
        columns, rows = sqlite_reference(case,
            "SELECT groupkey, MAX(amount) AS maximum, SUM(amount) AS total FROM amounts GROUP BY groupkey")
        compare_raw(columns, rows, case["expected"])
        safe = "cf02_independent_operands.spec.json"
        shared = "cf02_shared_operand.spec.json"
        self.assertEqual(self.checks[safe]["warnings"], [])
        self.assertEqual(self.spec_checks[safe]["warnings"], [])
        self.assertEqual([(warning["rule"], warning["path"]) for warning in self.spec_checks[shared]["warnings"]],
                         [("warn.agg.inputField.shared", "/nodes/1/fields/2/inputField")])
        self.assertEqual([(warning["rule"], warning["path"]) for warning in self.checks[shared]["warnings"]],
                         [("warn.agg.inputField.shared", "/dataFlow/nodes/agg/fields/2/inputField")])

    def test_group_references_fold_names_without_repairing_ambiguity_or_missing_groups(self):
        table = Table(("straße", "amount"), (("g", 2), ("g", 3)))
        node = {"fields": [
            {"name": "straße", "inputField": "straße"},
            {"name": "total", "inputField": "amount", "aggType": "SUM"},
        ]}
        for reference in ("straße", "STRASSE"):
            with self.subTest(reference=reference):
                node["groupFields"] = [reference]
                result = aggregate(table, node, {})
                self.assertEqual(result.columns, ("straße", "total"))
                self.assertEqual(result.rows, (("g", 5),))
        for references in ([], ["missing"], ["STRASSE", "missing"], ["straße", "STRASSE"],
                           ["[source].[straße]"]):
            with self.subTest(references=references), self.assertRaises(UnsupportedRefresh):
                aggregate(table, {**node, "groupFields": references}, {})
        duplicate = copy.deepcopy(node)
        duplicate["groupFields"] = ["STRASSE"]
        duplicate["fields"][1]["name"] = "STRASSE"
        with self.assertRaises(UnsupportedRefresh):
            aggregate(table, duplicate, {})

    def test_max_sum_nulls_large_integers_and_exact_decimals(self):
        # A narrow caller Decimal context must not round the independently
        # encoded JSON numbers during synthetic SUM.
        with localcontext() as context:
            context.prec = 6
            context.Emax = 2
            context.Emin = -2
            context.traps[Overflow] = False
            result = self.check_case("cf02_independent_operands.spec.json", "cf02_null_and_exact")
        exact, = [row for row in result.rows if row[0] == "exact"]
        self.assertEqual(exact[2], Decimal("100000000000000000000000000000.03"))
        large, = [row for row in result.rows if row[0] == "large_integer"]
        self.assertEqual(large[1:], (9007199254740993, 9007199254740995))

    def test_simulated_raw_bad_results_fail_only_for_declared_mismatch(self):
        before = encode_json(self.bad_results)
        for name in sorted(RAW_FAILURES):
            bad = self.bad_results[name]
            with self.subTest(control=name):
                expected = self.rows[bad["case"]]["expected"]
                self.assert_mismatch(bad["failure"], lambda: compare_raw(bad["columns"], bad["rows"], expected))
        self.assertEqual(encode_json(self.bad_results), before, "comparison must not repair raw evidence")

    def test_output_metadata_cannot_reconstruct_a_missing_aggregate_column(self):
        mutant = copy.deepcopy(self.wires["cf02_independent_operands.spec.json"])
        agg = mutant["dataFlow"]["nodes"]["agg"]
        agg["fields"] = [field for field in agg["fields"] if field["name"] != "maximum"]
        # Leave Output.fields and dimensions/measures mirrors intact on purpose.
        # Deriving actual columns from those declarations would conceal this
        # synthetic lost-column mutation or turn it into an unrelated SQL error.
        self.assertIn("maximum", [field["name"] for field in mutant["dataFlow"]["nodes"]["default"]["fields"]])
        case = self.rows["cf02_two_three"]
        result = evaluate(mutant, synthetic_inputs(case))
        self.assertEqual(result.columns, ("groupkey", "total"))
        self.assertEqual(result.rows, (("g", 5),))
        self.assert_mismatch("columns", lambda: compare_raw(result.columns, result.rows, case["expected"]))

    def test_output_field_order_does_not_sort_the_observed_columns(self):
        mutant = copy.deepcopy(self.wires["cf02_independent_operands.spec.json"])
        output = mutant["dataFlow"]["nodes"]["default"]
        output["fields"][1], output["fields"][2] = output["fields"][2], output["fields"][1]
        case = self.rows["cf02_two_three"]
        result = evaluate(mutant, synthetic_inputs(case))
        self.assertEqual(result.columns, ("groupkey", "maximum", "total"))
        compare_raw(result.columns, result.rows, case["expected"])

    def test_unknown_semantics_fail_closed_and_are_not_a_detected_mismatch(self):
        case = self.rows["cf02_two_three"]
        for change in ("unknown_aggregate", "unknown_node", "unknown_expression", "saved_expression", "missing_source"):
            with self.subTest(change=change):
                mutant = copy.deepcopy(self.wires["cf02_independent_operands.spec.json"])
                nodes = mutant["dataFlow"]["nodes"]
                inputs = synthetic_inputs(case)
                if change == "unknown_aggregate":
                    nodes["agg"]["fields"][1]["aggType"] = "MEDIAN"
                elif change == "unknown_node":
                    nodes["copies"]["type"] = "Unknown"
                elif change == "unknown_expression":
                    nodes["copies"]["steps"][0]["addField"]["exp"] = "TOINT([amount])"
                elif change == "saved_expression":
                    nodes["default"]["fields"][1]["exp"] = "[total]"
                else:
                    inputs = {}
                with self.assertRaises(UnsupportedRefresh):
                    evaluate(mutant, inputs)

    def test_global_and_join_semantics_cannot_bypass_supported_subset(self):
        for change in ("global_expression", "global_sum", "hidden_join", "invalid_join", "hidden_source", "custom_join_alias", "join_expression", "clause_expression"):
            with self.subTest(change=change):
                model, case_name = (("cf01_count_global.author.json", "cf01_global")
                                   if change.startswith("global_") else
                                   ("cf01_count_left_join.author.json", "cf01_left_join"))
                mutant = copy.deepcopy(self.wires[model])
                nodes = mutant["dataFlow"]["nodes"]
                if change.startswith("global_"):
                    agg, = [node for node in nodes.values() if node["type"] == "Agg"]
                    metric, = [field for field in agg["fields"] if field.get("aggType") == "COUNT"]
                    if change == "global_expression":
                        metric["exp"] = "NULL"
                    else:
                        metric["aggType"] = "SUM"
                elif change == "hidden_source":
                    source = next(node for node in nodes.values() if node["type"] == "ModelTable")
                    source["fields"][0]["hidden"] = True
                elif change == "custom_join_alias":
                    join, = [node for node in nodes.values() if node["type"] == "Join"]
                    nodes[join["inputNodes"][0]]["alias"] = "other_alias"
                    join["joinConditions"][0]["clauses"][0]["leftExp"] = "[other_alias].[group_id]"
                elif change in ("join_expression", "clause_expression"):
                    join, = [node for node in nodes.values() if node["type"] == "Join"]
                    condition = join["joinConditions"][0]
                    if change == "join_expression":
                        condition["exp"] = "1 = 0"
                    else:
                        condition["clauses"][0]["exp"] = "1 = 0"
                else:
                    join, = [node for node in nodes.values() if node["type"] == "Join"]
                    field, = [field for field in join["fields"] if field["name"] == "character_key"]
                    field["hidden" if change == "hidden_join" else "invalid"] = True
                with self.assertRaises(UnsupportedRefresh):
                    evaluate(mutant, synthetic_inputs(self.rows[case_name]))

    def test_valid_generated_filter_is_rejected_as_unsupported_not_ignored(self):
        source = self.work / "cf02_independent_operands.spec.json"
        spec = decode_json(source.read_text(encoding="utf-8"))
        agg, = [node for node in spec["nodes"] if node["type"] == "Agg"]
        agg["config"]["filter"] = {
            "enabled": True, "matchAll": True,
            "clauses": [{"leftExp": "1", "operator": "==", "rightValue": "0"}],
        }
        mutated_source = self.work / "unsupported_filter.spec.json"
        mutated_source.write_text(encode_json(spec), encoding="utf-8")
        wire = self.cli("gen", str(mutated_source))
        mutated_wire = self.work / "unsupported_filter.tbl"
        mutated_wire.write_text(encode_json(wire), encoding="utf-8")
        self.assertEqual(self.checked(mutated_wire)["warnings"], [])
        with self.assertRaises(UnsupportedRefresh):
            evaluate(wire, synthetic_inputs(self.rows["cf02_two_three"]))


if __name__ == "__main__":
    unittest.main()
