"""Verify that the read-only engine gate cannot hide ordering or duplicate rows."""
from collections import Counter
from contextlib import redirect_stdout
from decimal import Decimal
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

from author_row_oracle import WireRows
from author_test_support import ROOT, compiler_command, report_compiler
import preview_author_foundation as preview
from preview_author_foundation import (EXPECTED_CASE_NAMES, OFFLINE_CASE_NAMES, cases,
                                       compare_rows, report_passes, sources,
                                       validated_cases, write)


class PreviewResults(unittest.TestCase):
    fields = [{"name": "b", "dataType": "I"}, {"name": "a", "dataType": "N"}]

    def result(self, columns, rows, expected):
        return compare_rows({"columns": [{"name": name} for name in columns], "rows": rows},
                            self.fields, expected)

    def test_name_alignment_does_not_pass_an_order_mismatch(self):
        result = self.result(["a", "b"], [[11, 22]], [(22, 11)])
        self.assertTrue(result["values_match_by_name"])
        self.assertFalse(result["column_order_matches"])
        self.assertFalse(result["matches"])
        self.assertEqual(result["actual"], [[11, 22]])

    def test_matching_order_and_row_multiplicity_pass(self):
        result = self.result(["b", "a"], [[22, None], [22, None]], [(22, None), (22, None)])
        self.assertTrue(result["matches"])

    def test_a_lost_duplicate_row_fails(self):
        result = self.result(["b", "a"], [[22, None]], [(22, None), (22, None)])
        self.assertTrue(result["column_order_matches"])
        self.assertFalse(result["values_match_by_name"])
        self.assertFalse(result["matches"])

    def test_missing_duplicate_or_malformed_columns_fail(self):
        for columns, rows in [(["b"], [[22]]), (["b", "b"], [[22, 11]]),
                              (["b", "a"], [[22]])]:
            with self.subTest(columns=columns, rows=rows):
                self.assertFalse(self.result(columns, rows, [(22, 11)])["matches"])

    def test_empty_rows_still_require_the_correct_column_order(self):
        self.assertTrue(self.result(["b", "a"], [], [])["matches"])
        self.assertFalse(self.result(["a", "b"], [], [])["matches"])

    def test_boolean_numeric_counterexamples_fail(self):
        for actual, expected in [((False, 0), (0, 0)), ((True, 1), (1, 1)),
                                 ((0, False), (0, 0)), ((1, True), (1, 1))]:
            with self.subTest(actual=actual):
                result = self.result(["b", "a"], [list(actual)], [expected])
                self.assertFalse(result["value_types_match"])
                self.assertFalse(result["values_match_by_name"])
                self.assertFalse(result["matches"])
        fields = [preview.out("money", "N"), preview.out("known"), preview.out("entries")]
        result = compare_rows({"columns": [{"name": f["name"]} for f in fields],
                               "rows": [[None, False, False]]}, fields, [(None, 0, 0)])
        self.assertFalse(result["matches"])

    def test_integer_numeric_compatibility_is_exact_and_never_coerces_strings(self):
        self.assertTrue(self.result(["b", "a"], [[1.0, 2.5]], [(1, 2.5)])["matches"])
        self.assertTrue(self.result(["b", "a"], [[1, 2.0]], [(1.0, 2)])["matches"])
        for actual, expected in [((1.5, 2), (1.5, 2)), ((1, "2"), (1, 2)),
                                 (("1", 2), (1, 2)), ((None, 2), (0, 2)),
                                 ((1, float("inf")), (1, float("inf"))),
                                 ((1, float("nan")), (1, float("nan"))),
                                 ((1, 2.000001), (1, 2)), ((1, []), (1, 2))]:
            with self.subTest(actual=actual):
                self.assertFalse(self.result(["b", "a"], [list(actual)], [expected])["matches"])

    def test_text_and_null_are_distinct_and_unknown_contracts_fail_closed(self):
        fields = [preview.out("text", "C")]
        result = {"columns": [{"name": "text", "dataType": "C"}], "rows": [["0"], [None], ["0"]]}
        compared = compare_rows(result, fields, [(None,), ("0",), ("0",)])
        self.assertTrue(compared["matches"])
        self.assertEqual(compared["raw_columns"], result["columns"])
        self.assertEqual(compared["actual"], result["rows"])
        for value in (0, False, {}, []):
            with self.subTest(value=value):
                self.assertFalse(compare_rows(dict(result, rows=[[value]]), fields, [("0",)])["matches"])
        for kind in (None, "B", "D", "unknown"):
            with self.subTest(kind=kind):
                self.assertFalse(compare_rows(dict(result, rows=[]),
                                              [{"name": "text", "dataType": kind}], [])["matches"])

    def test_order_preview_recipes_compile_and_match_their_synthetic_rows(self):
        # Offline smoke coverage of the exact author recipes to replay later on
        # SuccBI. It validates expected values, not actual engine column order.
        registry = validated_cases(cases())
        offline = validated_cases([case for case in registry if case[0] in OFFLINE_CASE_NAMES],
                                  OFFLINE_CASE_NAMES)
        report_compiler()
        command = compiler_command()
        completed = []
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp)
            fields, values = sources(work)["rows"]
            rows = [dict(zip(values, row)) for row in zip(*values.values())]
            for name, steps, output, expected in offline:
                with self.subTest(case=name):
                    author = work / (name + ".author.json")
                    write(author, {"authorVersion": 1, "sources": {"rows": "rows.tbl"},
                                   "from": "rows", "steps": steps, "output": output})
                    proc = subprocess.run([*command, "author", "gen", str(author)],
                                          cwd=ROOT, capture_output=True, text=True)
                    self.assertEqual(proc.returncode, 0, proc.stderr)
                    oracle = WireRows(json.loads(proc.stdout), {"rows": (fields, rows)})
                    try:
                        columns, actual = oracle.result()
                    finally:
                        oracle.close()
                    self.assertEqual(columns, [f["name"] for f in output])
                    self.assertEqual(Counter(actual), Counter(expected))
                    completed.append(name)
        self.assertCountEqual(completed, OFFLINE_CASE_NAMES)

    def test_empty_offline_registry_is_not_a_passing_smoke(self):
        with patch.dict(globals(), {"cases": lambda: iter(())}):
            with self.assertRaises(ValueError):
                self.test_order_preview_recipes_compile_and_match_their_synthetic_rows()

    def test_preview_requests_keep_raw_results_and_partial_failure_evidence(self):
        fields = [preview.out("row_id"), preview.out("amt", "N")]
        expected = [(1, 40), (2, 40)]
        raw_columns = [{"name": "row_id", "dataType": "I"}, {"name": "amt", "dataType": "N"}]
        raw_rows = [[1, 40], [2, 40]]
        sql = "SELECT fixture FROM pg_catalog.pg_namespace WHERE amt IS NOT NULL"
        for malformed in (False, True):
            with self.subTest(malformed=malformed), tempfile.TemporaryDirectory() as tmp:
                work = Path(tmp)
                defs = sources(work)
                responses = [subprocess.CompletedProcess([], 0, json.dumps({
                    "ok": True, "result": {"sql": sql}})), subprocess.CompletedProcess([], 0,
                    "credential-not-json" if malformed else json.dumps({"ok": True, "result": {
                        "columns": raw_columns, "rows": raw_rows}}))]
                with patch.object(preview, "tbl", side_effect=[{"nodes": []}, {}, {}]), \
                        patch.object(preview, "RUN", "preview-launcher"), \
                        patch.object(preview.subprocess, "run", side_effect=responses) as launch:
                    item = preview.run_case(work, defs, "filter", [], fields, expected)
                self.assertEqual(item["sql"], sql)
                self.assertTrue(item["sql_matches"])
                requests = [list(call.args[0]) for call in launch.call_args_list]
                self.assertEqual([args[:3] for args in requests],
                                 [[sys.executable, "preview-launcher", "preview"]] * 2)
                self.assertEqual([args[4:] for args in requests], [["--sql"], ["--rows", "10"]])
                if malformed:
                    self.assertEqual(item["--rows"], {"exit": 0, "error": "invalid JSON envelope"})
                    self.assertNotIn("credential-not-json", json.dumps(item))
                    self.assertNotIn("matches", item)
                else:
                    self.assertTrue(item["matches"])
                    self.assertEqual(item["raw_columns"], raw_columns)
                    self.assertEqual(item["actual"], raw_rows)


    def test_json_decimal_boundaries_survive_preview_and_report_roundtrip(self):
        controls = (
            ("N", "100000000000000.02", "100000000000000.01", False),
            ("N", "100000000000000.010", "100000000000000.01", True),
            ("I", "9007199254740993.0", "9007199254740992", False),
            ("I", "9007199254740993.0", "9007199254740993", True),
            ("I", "9007199254740992.5", "9007199254740992.5", False),
        )
        for kind, actual, expected, passes in controls:
            with self.subTest(kind=kind, actual=actual, expected=expected), tempfile.TemporaryDirectory() as tmp:
                work = Path(tmp)
                fields = [preview.out("amount", kind)]
                if kind == "N":
                    fields[0].update(length=18, decimal=2)
                # Raw JSON tokens are handwritten: constructing the fixture via
                # float or via the codec under test would hide the regression.
                row_response = ('{"ok":true,"result":{"columns":[{"name":"amount"}],"rows":[['
                                + actual + ']]}}')
                responses = [subprocess.CompletedProcess([], 0, json.dumps({"ok": True, "result": {
                    "sql": "SELECT amt FROM pg_catalog.pg_namespace WHERE amt IS NOT NULL"}})),
                    subprocess.CompletedProcess([], 0, row_response)]
                with patch.object(preview, "tbl", side_effect=[{"nodes": []}, {}, {}]), \
                        patch.object(preview, "RUN", "preview-launcher"), \
                        patch.object(preview.subprocess, "run", side_effect=responses):
                    item = preview.run_case(work, sources(work), "filter", [], fields,
                                            [(Decimal(expected),)])
                self.assertEqual(item["matches"], passes)
                report_path = work / "report.json"
                preview.write(report_path, item)
                restored = json.loads(report_path.read_text(), parse_float=Decimal)
                self.assertEqual(restored["actual"][0][0], Decimal(actual))
                self.assertEqual(restored["expected"][0][0], Decimal(expected))
                self.assertNotIsInstance(restored["actual"][0][0], str)
                self.assertEqual(restored["matches"], passes)

    def test_decimal_null_and_scalar_contracts_remain_distinct(self):
        result = self.result(["b", "a"], [[1, Decimal("0.1")]], [(1, 0.1)])
        self.assertTrue(result["matches"])
        for invalid in (Decimal("NaN"), Decimal("Infinity"), True, "0.1"):
            with self.subTest(invalid=invalid):
                self.assertFalse(self.result(["b", "a"], [[1, invalid]], [(1, 0.1)])["matches"])


class CaseManifest(unittest.TestCase):
    def test_exact_engine_and_offline_manifests(self):
        self.assertEqual(len(EXPECTED_CASE_NAMES), 19)
        self.assertEqual(len(OFFLINE_CASE_NAMES), 7)
        registry = validated_cases(cases())
        self.assertEqual([case[0] for case in registry], list(EXPECTED_CASE_NAMES))
        offline = [case for case in registry if case[0] in OFFLINE_CASE_NAMES]
        self.assertEqual(len(validated_cases(offline, OFFLINE_CASE_NAMES)), 7)

    def test_empty_missing_duplicate_and_unexpected_cases_fail(self):
        registry = list(cases())
        bad = [[], registry[:-1], registry + [registry[0]],
               [*(registry[:-1]), ("unexpected", *registry[-1][1:])]]
        for value in bad:
            with self.subTest(names=[case[0] for case in value]):
                with self.assertRaises(ValueError):
                    validated_cases(value)
        offline = [case for case in registry if case[0] in OFFLINE_CASE_NAMES]
        for value in ([], offline[:-1], offline + [offline[0]]):
            with self.subTest(offline=value), self.assertRaises(ValueError):
                validated_cases(value, OFFLINE_CASE_NAMES)

    def test_empty_engine_registry_fails_before_any_request(self):
        with patch.object(preview, "cases", return_value=iter(())), patch.object(preview, "run_case") as run:
            with self.assertRaises(ValueError):
                preview.main()
            run.assert_not_called()

    def test_every_result_requires_completion_and_both_checks(self):
        report = {name: {"status": "complete", "matches": True, "sql_matches": True}
                  for name in EXPECTED_CASE_NAMES}
        report["_meta"] = {"passed": False}
        self.assertTrue(report_passes(report))
        self.assertFalse(report_passes({}))
        self.assertFalse(report_passes({"_meta": {"passed": True}}))
        self.assertFalse(report_passes({k: v for k, v in report.items() if k != "post"}))
        self.assertFalse(report_passes(dict(report, extra={"status": "complete", "matches": True,
                                                         "sql_matches": True})))
        for item in ({"matches": True, "sql_matches": True},
                     {"status": "pending", "matches": True, "sql_matches": True},
                     {"status": "running", "matches": True, "sql_matches": True},
                     {"status": "error", "matches": True, "sql_matches": True},
                     {"status": "complete", "matches": False, "sql_matches": True},
                     {"status": "complete", "matches": True, "sql_matches": False},
                     {"status": "complete", "matches": 1, "sql_matches": True}):
            with self.subTest(item=item):
                self.assertFalse(report_passes(dict(report, post=item)))

    def test_report_preserves_identity_inventory_and_failure_without_credentials(self):
        for fail_name in (None, "post"):
            with self.subTest(fail_name=fail_name), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                (root / "projects/DEV/data/tables").mkdir(parents=True)
                secret = "credential-must-not-enter-report"
                write(root / "package.json", {
                    "syncConfig": {"currentDevelopment": {"project": "DEV"}, "currentServer": "dev"},
                    "serverConfigs": [{"serverName": "dev", "serverUrl": "https://" + secret}],
                })
                launcher = root / "run.py"
                launcher.write_text("# test preview launcher; never executed\n")
                destination = root / "report.json"
                executed = []

                def fake_case(work, defs, name, steps, fields, expected):
                    executed.append(name)
                    if name == fail_name:
                        raise RuntimeError(secret)
                    return {"matches": True, "sql_matches": True, "expected": expected,
                            "sql": "SELECT synthetic_fixture"}

                with patch.object(preview, "ROOT", root), patch.object(preview, "TBLGEN", sys.executable), \
                        patch.object(preview, "RUN", str(launcher)), patch.object(preview, "run_case", fake_case), \
                        patch.dict(os.environ, {"N7_REPORT": str(destination)}), redirect_stdout(io.StringIO()):
                    self.assertEqual(preview.main(), 0 if fail_name is None else 1)
                raw = destination.read_text()
                report = json.loads(raw)
                self.assertNotIn(secret, raw)
                self.assertEqual(executed, list(EXPECTED_CASE_NAMES))
                self.assertEqual(set(report) - {"_meta"}, set(EXPECTED_CASE_NAMES))
                meta = report["_meta"]
                self.assertEqual(meta["schema_version"], 2)
                self.assertEqual(meta["case_names"], list(EXPECTED_CASE_NAMES))
                self.assertEqual(meta["expected_case_count"], 19)
                self.assertEqual(len(meta["compiler_binary"]["sha256"]), 64)
                self.assertEqual(meta["compiler_binary"]["path"], str(Path(sys.executable).resolve()))
                self.assertEqual(len(meta["runner_source"]["files"]), 2)
                self.assertEqual(len(meta["completed_case_names"]), 19 if fail_name is None else 18)
                self.assertEqual(meta["passed"], fail_name is None)
                if fail_name:
                    self.assertEqual(report[fail_name], {"status": "error", "error_type": "RuntimeError"})


if __name__ == "__main__":
    unittest.main()
