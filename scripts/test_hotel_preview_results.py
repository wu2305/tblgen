"""Offline controls for the hotel runner. No SuccBI request or real hotel data."""

from contextlib import redirect_stdout
from copy import deepcopy
from decimal import Decimal
import io
import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import preview_hotel_contracts as preview


EXAMPLE = Path(__file__).resolve().parents[1] / "examples/hotel-preview-manifest.example.json"


class Fixture:
    """Materialize only synthetic models, declarations, and recorded responses."""

    def __init__(self, root):
        self.root = root
        self.workspace = root / "workspace"
        self.models = self.workspace / "projects/DEV/data/tables"
        self.models.mkdir(parents=True)
        self.responses = root / "responses"
        self.responses.mkdir()
        self.manifest_path = root / "manifest.json"
        self.manifest = preview.read_json(EXAMPLE)
        preview.write_json(self.workspace / "package.json", {
            "syncConfig": {"currentDevelopment": {"project": "DEV"}, "currentServer": "synthetic"},
            "serverConfigs": [{"serverName": "synthetic", "serverUrl": "https://example.invalid"}]})
        self.source = root / "source.tbl"
        preview.write_json(self.source, {"synthetic": "source declaration"})
        for key in ("compiler_binary", "preview_launcher"):
            path = root / key
            path.write_text("synthetic artifact; never executable\n", encoding="utf-8")
            self.manifest[key] = preview.file_identity(path)
        for case in self.manifest["cases"]:
            name = preview.case_id(case).replace("/", "-")
            fields = preview.expected_fields(self.manifest, case)
            model = self.models / (name + ".tbl")
            preview.write_json(model, {
                "properties": self.manifest["models"][case["model"]]["target"],
                "dataFlow": {"nodes": {"out": {"type": "Output", "fields": fields}}}})
            case["compiled"] = preview.file_identity(model)
            author = root / (name + ".author.json")
            preview.write_json(author, {"synthetic": name})
            case["author"] = preview.file_identity(author)
            case["sources"] = [preview.file_identity(self.source)]
            folder = self.responses / name
            folder.mkdir()
            self.response(name, "sql", {"sql": "SELECT synthetic_columns FROM synthetic_source"})
            self.response(name, "rows", {"columns": fields, "rows": [[i for i in range(len(fields))]]})
        self.save()

    def response(self, case, flag, result):
        preview.write_json(self.responses / case / (flag + ".stdout"), {"ok": True, "result": result})

    def response_result(self, case, flag):
        return preview.read_json(self.responses / case / (flag + ".stdout"))["result"]

    def save(self):
        preview.write_json(self.manifest_path, self.manifest)

    def numeric_sample(self, kind, actual_token, expected_token):
        """Write raw JSON number tokens, without either parser constructing them."""
        field = self.manifest["models"]["channel"]["fields"][0]
        field["dataType"] = kind
        if kind == "N":
            field.update(length=18, decimal=2)
        for case in self.manifest["cases"]:
            if case["model"] != "channel":
                continue
            name = preview.case_id(case).replace("/", "-")
            fields = preview.expected_fields(self.manifest, case)
            path = Path(case["compiled"]["path"])
            model = preview.read_json(path)
            model["dataFlow"]["nodes"]["out"]["fields"] = fields
            preview.write_json(path, model)
            case["compiled"] = preview.file_identity(path)
            result = self.response_result(name, "rows")
            result["columns"] = fields
            if case["variant"] == "original":
                raw = ('{"ok":true,"result":{"columns":' + json.dumps(fields)
                       + ',"rows":[[' + actual_token + ',1,2,3,4]]}}')
                (self.responses / name / "rows.stdout").write_text(raw, encoding="utf-8")
                expected = self.root / "expected.json"
                expected.write_text('{"scope":"exact numeric JSON tokens","rows":[['
                                    + expected_token + ',1,2,3,4]]}', encoding="utf-8")
                case["expected_rows"] = preview.file_identity(expected)
            else:
                self.response(name, "rows", result)
        self.save()

    def run(self, extra=()):
        output = self.root / "report"
        terminal = io.StringIO()
        # Fail if any subprocess is attempted in offline mode, including a
        # mistakenly added compiler call. Source identity itself uses local git.
        with patch.object(preview, "source_identity", return_value={"offline_test": True}), \
                patch.object(preview.subprocess, "run", side_effect=AssertionError("no process in offline test")) as launch, \
                redirect_stdout(terminal):
            code = preview.main(["--manifest", str(self.manifest_path), "--workspace", str(self.workspace),
                                 "--report-dir", str(output), "--offline-responses", str(self.responses),
                                 "--rows", "10", *extra])
        launch.assert_not_called()
        return code, preview.read_json(output / "report.json"), terminal.getvalue()


class HotelManifestTests(unittest.TestCase):
    def test_duplicate_json_keys_and_nonfinite_values_are_rejected(self):
        for value in ('{"cases": [], "cases": []}', '{"number": NaN}', '{"number": Infinity}'):
            with self.subTest(value=value), self.assertRaises(ValueError):
                preview.decode_json(value)

    def test_exact_decimal_json_roundtrip_keeps_numbers_and_escapes_strings(self):
        raw = ('{"small":1e-1000,"money":100000000000000.01,"large":9007199254740993.0,'
               '"literal":"100000000000000.01","nested":[true,null,"\\n\\\"\\\\",0.10]}')
        expected = json.loads(raw, parse_float=Decimal)
        decoded = preview.decode_json(raw)
        self.assertEqual(decoded, expected)
        self.assertIsInstance(decoded["money"], Decimal)
        encoded = preview.encode_json(decoded)
        restored = json.loads(encoded, parse_float=Decimal)
        self.assertEqual(restored, expected)
        self.assertIsInstance(restored["money"], Decimal)
        self.assertEqual(restored["small"], Decimal("1e-1000"))
        self.assertEqual(restored["large"], Decimal("9007199254740993.0"))

    def test_serializer_rejects_nonfinite_decimal_and_float_values(self):
        for value in (Decimal("NaN"), Decimal("sNaN"), Decimal("Infinity"), Decimal("-Infinity"),
                      float("nan"), float("inf"), float("-inf")):
            with self.subTest(value=value), self.assertRaises(ValueError):
                preview.encode_json({"rows": [[value]]})

    def test_example_has_exact_scope_and_explicit_synthetic_mapping(self):
        manifest = preview.read_json(EXAMPLE)
        self.assertEqual(set(preview.validate_manifest(manifest)), set(preview.CASE_IDS))
        self.assertTrue(manifest["example_only"])
        self.assertEqual([len(manifest["models"][model]["fields"]) for model in preview.MODELS], [42, 5])
        self.assertEqual(len(manifest["mapping_diff"]), 6)
        self.assertTrue(all(change["evidence"] is None for change in manifest["mapping_diff"]))

    def test_empty_missing_duplicate_and_dev_only_inventory_fail(self):
        manifest = preview.read_json(EXAMPLE)
        cases = manifest["cases"]
        for bad in ([], cases[:-1], cases + [cases[0]], cases[2:],
                    [dict(cases[0], variant="other"), *cases[1:]]):
            with self.subTest(cases=bad), self.assertRaises(ValueError):
                preview.validate_manifest(dict(manifest, cases=bad))

    def test_contract_mapping_or_sha_drift_fails_closed(self):
        source = preview.read_json(EXAMPLE)
        bad = []
        manifest = deepcopy(source)
        manifest["models"]["daily"]["fields"].pop()
        bad.append(manifest)
        manifest = deepcopy(source)
        manifest["mapping_diff"].pop()
        bad.append(manifest)
        manifest = deepcopy(source)
        manifest["mapping_diff"][0]["original_dbfield"] = "guessed"
        bad.append(manifest)
        manifest = deepcopy(source)
        manifest["mapping_diff"][0]["dev_aligned_dbfield"] = manifest["mapping_diff"][0]["original_dbfield"]
        bad.append(manifest)
        manifest = deepcopy(source)
        manifest["mapping_diff"][1] = deepcopy(manifest["mapping_diff"][0])
        bad.append(manifest)
        manifest = deepcopy(source)
        manifest["cases"][0]["compiled"] = deepcopy(manifest["cases"][2]["compiled"])
        bad.append(manifest)
        manifest = deepcopy(source)
        manifest["cases"][0]["sources"] = []
        bad.append(manifest)
        manifest = deepcopy(source)
        manifest["preview_launcher"]["sha256"] = "unfixed"
        bad.append(manifest)
        for value in bad:
            with self.subTest(manifest=value), self.assertRaises(ValueError):
                preview.validate_manifest(value)


class HotelComparisonTests(unittest.TestCase):
    fields = [{"name": "number", "dataType": "N", "dbfield": "PHYSICAL_N", "length": 18, "decimal": 2},
              {"name": "date", "dataType": "D", "dbfield": "PHYSICAL_D", "length": 10}]

    def test_raw_order_and_all_declared_metadata_are_separate_gates(self):
        self.assertEqual(preview.compare_structure(self.fields, self.fields)["status"], "passed")
        result = preview.compare_structure(list(reversed(self.fields)), self.fields)
        self.assertFalse(result["column_order_matches"])
        self.assertEqual(result["status"], "failed")
        for key, value in (("dataType", "C"), ("dbfield", "OTHER"), ("length", 12), ("decimal", 4)):
            changed = deepcopy(self.fields)
            changed[0][key] = value
            with self.subTest(key=key):
                self.assertTrue(preview.compare_structure(changed, self.fields)["column_order_matches"])
                self.assertEqual(preview.compare_structure(changed, self.fields)["status"], "failed")

    def test_missing_or_unknown_metadata_stays_unverified(self):
        columns = [{"name": field["name"], "type": "unknown-external-type"} for field in self.fields]
        result = preview.compare_structure(columns, self.fields)
        self.assertTrue(result["column_order_matches"])
        self.assertEqual(result["status"], "unverified")
        self.assertTrue(all(value["status"] == "unverified"
                            for column in result["metadata"] for value in column["attributes"].values()))

    def test_missing_duplicate_and_empty_columns_never_pass(self):
        for columns in (None, [], self.fields[:1], [self.fields[0], self.fields[0]]):
            with self.subTest(columns=columns):
                self.assertEqual(preview.compare_structure(columns, self.fields)["status"], "failed")

    def test_sample_oracle_requires_explicit_scope_preserves_types_and_multiplicity(self):
        oracle = {"scope": "synthetic snapshot only", "rows": [[1, "2026-12-03"], [1, "2026-12-03"]]}
        self.assertEqual(preview.compare_sample(oracle["rows"], self.fields, oracle)["status"], "passed")
        for rows in ([[True, "2026-12-03"], [1, "2026-12-03"]],
                     [["1", "2026-12-03"], [1, "2026-12-03"]],
                     [[1, "2026-12-03"]], [[1, None], [1, "2026-12-03"]]):
            with self.subTest(rows=rows):
                self.assertEqual(preview.compare_sample(rows, self.fields, oracle)["status"], "failed")
        self.assertEqual(preview.compare_sample([], self.fields, None)["status"], "unverified")
        self.assertEqual(preview.compare_sample([], self.fields, {"rows": []})["status"], "failed")


class HotelRunnerTests(unittest.TestCase):
    def test_exact_decimal_sample_controls_reach_the_full_report_without_rounding(self):
        controls = [
            ("N", "100000000000000.02", "100000000000000.01", False),
            ("N", "100000000000000.01", "100000000000000.01", True),
            ("N", "100000000000000.020", "100000000000000.02", True),
            ("I", "9007199254740993.0", "9007199254740992", False),
            ("I", "9007199254740993.0", "9007199254740993", True),
            ("I", "9007199254740992.5", "9007199254740992", False),
            ("I", "9007199254740992.5", "9007199254740992.5", False),
            ("N", "9007199254740992.5", "9007199254740992", False),
        ]
        for kind, actual, expected, passes in controls:
            with self.subTest(kind=kind, actual=actual, expected=expected), tempfile.TemporaryDirectory() as tmp:
                fixture = Fixture(Path(tmp))
                fixture.numeric_sample(kind, actual, expected)
                code, report, _ = fixture.run()
                self.assertEqual(code, 0 if passes else 1)
                self.assertIs(report["preview_passed"], passes)
                self.assertFalse(report["closed"])
                item = report["cases"]["original/channel"]
                self.assertEqual(item["sample_values"]["status"], "passed" if passes else "failed")
                self.assertTrue(report["cases"]["dev-aligned/channel"]["preview_passed"])
                self.assertEqual(item["raw_rows"][0][0], Decimal(actual))
                self.assertEqual(item["sample_values"]["expected_rows"][0][0], Decimal(expected))
                # Independently parse the report as exact JSON numbers: dumping
                # Decimal through float or as a quoted string must fail here.
                restored = json.loads((fixture.root / "report/report.json").read_text(encoding="utf-8"),
                                      parse_float=Decimal)["cases"]["original/channel"]
                self.assertIsInstance(restored["raw_rows"][0][0], Decimal)
                self.assertEqual(restored["raw_rows"][0][0], Decimal(actual))
                self.assertEqual(restored["sample_values"]["expected_rows"][0][0], Decimal(expected))
                self.assertEqual(Path(item["rows_preview"]["stdout"]["path"]).read_bytes(),
                                 (fixture.responses / "original-channel/rows.stdout").read_bytes())

    def test_manifest_only_does_not_read_placeholder_inputs_or_claim_preview(self):
        with tempfile.TemporaryDirectory() as tmp:
            output = Path(tmp) / "manifest-check"
            with patch.object(preview, "source_identity", return_value={"offline_test": True}), \
                    patch.object(preview.subprocess, "run") as launch, redirect_stdout(io.StringIO()):
                code = preview.main(["--manifest", str(EXAMPLE), "--report-dir", str(output), "--check-manifest"])
            launch.assert_not_called()
            report = preview.read_json(output / "report.json")
            self.assertEqual(code, 0)
            self.assertTrue(report["manifest_valid"])
            self.assertFalse(report["preview_passed"])
            self.assertFalse(report["closed"])
            self.assertEqual(report["evidence_kind"], "manifest-only")
            self.assertEqual(report["input_integrity"], "unverified")

    def test_synthetic_example_cannot_enter_live_mode(self):
        with tempfile.TemporaryDirectory() as tmp:
            fixture = Fixture(Path(tmp))
            output = fixture.root / "live-rejected"
            with patch.object(preview, "source_identity", return_value={"offline_test": True}), \
                    patch.object(preview.subprocess, "run") as launch, redirect_stdout(io.StringIO()):
                code = preview.main(["--manifest", str(fixture.manifest_path),
                                     "--workspace", str(fixture.workspace), "--report-dir", str(output)])
            launch.assert_not_called()
            report = preview.read_json(output / "report.json")
            self.assertEqual(code, 1)
            self.assertFalse(report["closed"])
            self.assertIn("synthetic example", report["error"])

    def test_offline_success_keeps_raw_evidence_and_never_closes_hotel_acceptance(self):
        with tempfile.TemporaryDirectory() as tmp:
            fixture = Fixture(Path(tmp))
            code, report, _ = fixture.run()
            self.assertEqual(code, 0)
            self.assertTrue(report["preview_passed"])
            self.assertFalse(report["closed"])
            self.assertEqual(report["evidence_kind"], "offline-mock")
            self.assertEqual(report["mapping_equivalence"]["status"], "unverified")
            self.assertEqual(len(report["compiler_binary"]["sha256"]), 64)
            for name, item in report["cases"].items():
                self.assertEqual(item["structure"]["status"], "passed")
                self.assertEqual(item["sample_values"]["status"], "unverified")
                self.assertEqual(item["business_grain"]["status"], "unverified")
                self.assertEqual(len(item["inputs"]["sources"][0]["sha256"]), 64)
                for flag, tail in (("sql", ["--sql"]), ("rows", ["--rows", "10"])):
                    request = item[flag + "_preview"]
                    self.assertFalse(request["executed"])
                    self.assertEqual(request["argv"][2], "preview")
                    self.assertEqual(request["argv"][4:], tail)
                    self.assertNotIn("--columns", request["argv"])
                    self.assertNotIn("extract", request["argv"])
                    raw = fixture.responses / name.replace("/", "-") / (flag + ".stdout")
                    self.assertEqual(Path(request["stdout"]["path"]).read_bytes(), raw.read_bytes())
                self.assertEqual(item["raw_columns"], fixture.response_result(name.replace("/", "-"), "rows")["columns"])

    def test_dev_success_cannot_hide_original_39_and_2_columns(self):
        with tempfile.TemporaryDirectory() as tmp:
            fixture = Fixture(Path(tmp))
            for model in preview.MODELS:
                name = "original-" + model
                result = fixture.response_result(name, "rows")
                fixture.response(name, "rows", {"columns": result["columns"][3:], "rows": [result["rows"][0][3:]]})
            code, report, _ = fixture.run()
            self.assertEqual(code, 1)
            self.assertFalse(report["preview_passed"])
            self.assertFalse(report["closed"])
            for model, count in (("daily", 39), ("channel", 2)):
                self.assertEqual(len(report["cases"]["original/" + model]["raw_columns"]), count)
                self.assertFalse(report["cases"]["original/" + model]["preview_passed"])
                self.assertTrue(report["cases"]["dev-aligned/" + model]["preview_passed"])

    def test_metadata_absence_is_not_complete_structure_or_business_evidence(self):
        with tempfile.TemporaryDirectory() as tmp:
            fixture = Fixture(Path(tmp))
            for name in preview.CASE_IDS:
                slug = name.replace("/", "-")
                result = fixture.response_result(slug, "rows")
                result["columns"] = [{"name": field["name"]} for field in result["columns"]]
                fixture.response(slug, "rows", result)
            code, report, _ = fixture.run()
            self.assertEqual(code, 0)  # Documented projection checkpoint, not closure.
            self.assertFalse(report["closed"])
            self.assertTrue(all(case["structure"]["status"] == "unverified" for case in report["cases"].values()))

    def test_raw_order_change_fails_without_client_alignment(self):
        with tempfile.TemporaryDirectory() as tmp:
            fixture = Fixture(Path(tmp))
            result = fixture.response_result("original-channel", "rows")
            result["columns"].reverse()
            result["rows"][0].reverse()
            fixture.response("original-channel", "rows", result)
            code, report, _ = fixture.run()
            self.assertEqual(code, 1)
            item = report["cases"]["original/channel"]
            self.assertFalse(item["structure"]["column_order_matches"])
            self.assertEqual(item["raw_rows"], result["rows"])

    def test_compiled_dev_substitution_fails_even_when_engine_omits_metadata(self):
        with tempfile.TemporaryDirectory() as tmp:
            fixture = Fixture(Path(tmp))
            original, aligned = fixture.manifest["cases"][0], fixture.manifest["cases"][2]
            model = preview.read_json(aligned["compiled"]["path"])
            model["synthetic_marker"] = "distinct bytes cannot conceal DEV output dbfields"
            path = Path(original["compiled"]["path"])
            preview.write_json(path, model)
            original["compiled"] = preview.file_identity(path)
            fixture.save()
            result = fixture.response_result("original-daily", "rows")
            result["columns"] = [{"name": field["name"]} for field in result["columns"]]
            fixture.response("original-daily", "rows", result)
            code, report, _ = fixture.run()
            self.assertEqual(code, 1)
            self.assertEqual(report["cases"]["original/daily"]["compiled_contract"]["status"], "failed")

    def test_malformed_response_is_preserved_and_other_cases_still_run(self):
        with tempfile.TemporaryDirectory() as tmp:
            fixture = Fixture(Path(tmp))
            raw = b"private mock diagnostic\x00not-json\xff"
            (fixture.responses / "original-daily/rows.stdout").write_bytes(raw)
            code, report, terminal = fixture.run()
            self.assertEqual(code, 1)
            item = report["cases"]["original/daily"]
            self.assertEqual(Path(item["rows_preview"]["stdout"]["path"]).read_bytes(), raw)
            self.assertEqual(item["sql_preview"]["status"], "passed")
            self.assertTrue(report["cases"]["dev-aligned/channel"]["preview_passed"])
            self.assertNotIn("private mock", terminal)

    def test_hash_mismatch_and_bad_inventory_leave_a_failure_report_before_requests(self):
        for corruption in ("hash", "inventory"):
            with self.subTest(corruption=corruption), tempfile.TemporaryDirectory() as tmp:
                fixture = Fixture(Path(tmp))
                if corruption == "hash":
                    fixture.source.write_text("changed bytes", encoding="utf-8")
                else:
                    fixture.manifest["cases"] = fixture.manifest["cases"][2:]
                    fixture.save()
                code, report, _ = fixture.run()
                self.assertEqual(code, 1)
                self.assertEqual(report["input_integrity"], "failed")
                self.assertFalse(report["preview_passed"])
                self.assertTrue(all(case["status"] == "pending" for case in report["cases"].values()))

    def test_sample_mismatch_is_blocking_and_retains_raw_results(self):
        with tempfile.TemporaryDirectory() as tmp:
            fixture = Fixture(Path(tmp))
            expected = fixture.root / "expected.json"
            preview.write_json(expected, {"scope": "synthetic empty sample", "rows": []})
            fixture.manifest["cases"][0]["expected_rows"] = preview.file_identity(expected)
            fixture.save()
            code, report, _ = fixture.run()
            self.assertEqual(code, 1)
            item = report["cases"]["original/daily"]
            self.assertEqual(item["sample_values"]["status"], "failed")
            self.assertEqual(len(item["raw_rows"]), 1)

    def test_post_preview_input_mutation_is_detected(self):
        with tempfile.TemporaryDirectory() as tmp:
            fixture = Fixture(Path(tmp))
            real_case = preview.preview_case

            def mutate_after_case(*args, **kwargs):
                item = real_case(*args, **kwargs)
                fixture.source.write_text("changed while previewing", encoding="utf-8")
                return item

            with patch.object(preview, "preview_case", side_effect=mutate_after_case):
                code, report, _ = fixture.run()
            self.assertEqual(code, 1)
            self.assertEqual(report["input_integrity"], "failed")
            self.assertFalse(report["preview_passed"])

    def test_timeout_preserves_partial_bytes_and_never_adds_mutating_options(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            error = subprocess.TimeoutExpired(["preview"], 1, output=b"partial", stderr=b"local diagnostic")
            with patch.object(preview.subprocess, "run", side_effect=error) as launch:
                item, result = preview.captured_preview("/synthetic/run.py", "/synthetic/input.tbl", "rows", 1,
                                                        root, root, {}, 1)
            self.assertIsNone(result)
            self.assertEqual(item["status"], "failed")
            self.assertEqual(Path(item["stdout"]["path"]).read_bytes(), b"partial")
            self.assertEqual(launch.call_args.args[0][2:], ["preview", "/synthetic/input.tbl", "--rows", "1"])

    def test_report_cannot_pass_with_missing_or_non_boolean_case_results(self):
        report = {"input_integrity": "passed", "cases": {name: {"status": "complete", "preview_passed": True}
                                                         for name in preview.CASE_IDS}}
        self.assertTrue(preview.report_passes(report))
        self.assertFalse(preview.report_passes({}))
        del report["cases"]["original/daily"]
        self.assertFalse(preview.report_passes(report))
        report["cases"]["original/daily"] = {"status": "complete", "preview_passed": 1}
        self.assertFalse(preview.report_passes(report))


if __name__ == "__main__":
    unittest.main()
