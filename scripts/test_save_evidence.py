"""Adversarial tests of issue #54's local evidence comparisons, not a live run."""

import copy
from decimal import Decimal
import hashlib
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

from author_test_support import ROOT, decode_json, encode_json
from save_consistency import (
    SAVE_PARENTS, VERSION_KEYS, WIRE_STAGES, audit_bundle, compare_result, compare_wire,
)


if sys.flags.optimize:
    raise SystemExit("Save evidence tests require assertions; remove -O/PYTHONOPTIMIZE")


def expectation():
    return {"scope": "synthetic group A containing values 2 and 3",
            "fields": [{"name": "group", "dataType": "C", "driverType": "text"},
                       {"name": "count_key", "dataType": "I", "driverType": "int8"}],
            "rows": [["A", 2]]}


def response(wanted=None):
    wanted = wanted or expectation()
    return {"ok": True, "result": {"columns": copy.deepcopy(wanted["fields"]),
                                    "rows": copy.deepcopy(wanted["rows"])}}


def wire():
    return {"version": "4.19.0", "properties": {"modifyDbTableEnabled": False}, "modifiedInfo": {"keep": "user"},
            "dataFlow": {"nodes": {"agg": {"type": "Agg", "lastModifyTime": 1,
                "fields": [{"name": "count_key", "dataType": "I", "inputField": "text_key",
                            "aggType": "COUNT", "hidden": False}],
                "measures": [{"name": "count_key", "dataType": "I"}]}}}}


class SaveEvidence(unittest.TestCase):
    def test_only_actual_node_timestamp_is_ignored(self):
        before, after = wire(), wire()
        after["dataFlow"]["nodes"]["agg"]["lastModifyTime"] = 2
        result = compare_wire(before, after)
        self.assertEqual(result["status"], "passed")
        self.assertEqual(result["ignored_paths"], ["/dataFlow/nodes/agg/lastModifyTime"])
        for value in ("2", True, -1, {"dataType": "C"}):
            after["dataFlow"]["nodes"]["agg"]["lastModifyTime"] = value
            self.assertEqual(compare_wire(before, after)["status"], "failed")
        after = wire()
        after["lastModifyTime"] = 2
        self.assertEqual(compare_wire(before, after)["status"], "failed")

    def test_semantic_fields_mirrors_unknown_keys_and_order_survive_diff(self):
        for key, value in (("dataType", "C"), ("inputField", "other"), ("aggType", "SUM"),
                           ("hidden", True), ("name", "renamed"), ("length", 8)):
            with self.subTest(key=key):
                after = wire()
                after["dataFlow"]["nodes"]["agg"]["fields"][0][key] = value
                result = compare_wire(wire(), after)
                self.assertEqual(result["status"], "failed")
                self.assertEqual(result["differences"][0]["path"], f"/dataFlow/nodes/agg/fields/0/{key}")
        for section in ("measures", "fields"):
            after = wire()
            after["dataFlow"]["nodes"]["agg"][section].append({"name": "another"})
            self.assertEqual(compare_wire(wire(), after)["status"], "failed")
        before = wire()
        before["dataFlow"]["nodes"]["agg"]["fields"].append({"name": "another"})
        after = copy.deepcopy(before)
        after["dataFlow"]["nodes"]["agg"]["fields"].reverse()
        self.assertEqual(compare_wire(before, after)["status"], "failed")
        after = wire()
        after["modifiedInfo"] = {}
        self.assertEqual(compare_wire(wire(), after)["status"], "failed")

    def test_allowlist_is_exact_leaf_and_requires_the_declared_change(self):
        before, after = wire(), wire()
        after["properties"]["modifyDbTableEnabled"] = True
        change = [{"path": "/properties/modifyDbTableEnabled", "before": False, "after": True}]
        self.assertEqual(compare_wire(before, after, change)["status"], "passed")
        self.assertEqual(compare_wire(before, before, change)["status"], "failed")
        after["dataFlow"]["nodes"]["agg"]["fields"][0]["dataType"] = "C"
        self.assertEqual(compare_wire(before, after, change)["status"], "failed")
        for path in ("/dataFlow/nodes/*/fields", "/dataFlow/nodes/agg/fields/0/dataType", "/modifiedInfo", "/modifyDbTableEnabled"):
            with self.assertRaises(ValueError):
                compare_wire(before, after, [{"path": path, "before": False, "after": True}])

    def test_type_drift_is_detected_even_with_correct_values_or_empty_rows(self):
        for rows in ([["A", 2]], []):
            wanted = expectation()
            wanted["rows"] = rows
            raw = response(wanted)
            raw["result"]["columns"][1]["dataType"] = "C"
            result = compare_result(raw, wanted)
            self.assertEqual(result["status"], "failed")
            self.assertTrue(any(f["path"].endswith("/dataType") for f in result["findings"]))

    def test_missing_type_or_driver_is_unverified(self):
        for key in ("dataType", "driverType"):
            for rows in ([["A", 2]], []):
                wanted = expectation()
                wanted["rows"] = rows
                raw = response(wanted)
                del raw["result"]["columns"][1][key]
                self.assertEqual(compare_result(raw, wanted)["status"], "unverified")

    def test_raw_column_order_width_duplicates_and_row_multiplicity(self):
        mutants = []
        raw = response()
        raw["result"]["columns"].reverse()
        raw["result"]["rows"][0].reverse()
        mutants.append(raw)
        raw = response()
        raw["result"]["columns"][1] = raw["result"]["columns"][0]
        mutants.append(raw)
        for key in ("columns", "rows"):
            raw = response()
            raw["result"][key].append(copy.deepcopy(raw["result"][key][-1]))
            mutants.append(raw)
        for row in (["A"], ["A", 2, 5], []):
            raw = response()
            raw["result"]["rows"] = [row]
            mutants.append(raw)
        for index, raw in enumerate(mutants):
            with self.subTest(index=index):
                self.assertEqual(compare_result(raw, expectation())["status"], "failed")
        wanted = expectation()
        wanted["rows"] = [["A", 2], ["B", 0], ["A", 2]]
        raw = response(wanted)
        raw["result"]["rows"].reverse()
        self.assertEqual(compare_result(raw, wanted)["status"], "passed")
        raw["result"]["rows"].pop()
        self.assertEqual(compare_result(raw, wanted)["status"], "failed")

    def test_numeric_tokens_null_bool_and_decimal_are_not_coerced(self):
        for value in (True, False, "2", None, Decimal("2.0")):
            raw = response()
            raw["result"]["rows"] = [["A", value]]
            self.assertEqual(compare_result(raw, expectation())["status"], "failed")
        wanted = {"scope": "exact decimal", "fields": [{"name": "n", "dataType": "N"}],
                  "rows": [[Decimal("100000000000000.01")]]}
        raw = response(wanted)
        self.assertEqual(compare_result(raw, wanted)["status"], "passed")
        raw["result"]["rows"] = [[Decimal("100000000000000.02")]]
        self.assertEqual(compare_result(raw, wanted)["status"], "failed")
        wanted["rows"] = [[Decimal("2.0")]]
        raw["result"]["rows"] = [[2]]
        self.assertEqual(compare_result(raw, wanted)["status"], "failed")

    def test_unsuccessful_envelope_and_malformed_contract_are_not_negative_success(self):
        for raw in ({}, {"ok": 1, "result": {}}, {"ok": False, "result": response()["result"]}):
            self.assertEqual(compare_result(raw, expectation())["status"], "failed")
        for key, value in (("dataType", "Unknown"), ("length", True), ("nullable", 1), ("driverType", "")):
            wanted = expectation()
            wanted["fields"][0][key] = value
            with self.assertRaises(ValueError):
                compare_result(response(), wanted)
        wanted = expectation()
        wanted["fields"][1]["nullable"] = False
        wanted["rows"] = [["A", None]]
        with self.assertRaises(ValueError):
            compare_result(response(wanted), wanted)

    def test_exponent_zero_remains_decimal_in_diff_and_replayed_contract(self):
        with tempfile.TemporaryDirectory() as tmp:
            before, after = Path(tmp) / "before.json", Path(tmp) / "after.json"
            command = [sys.executable, "-B", str(ROOT / "scripts/save_consistency.py")]
            before.write_text('{"n":2e0,"z":-0e0}')
            after.write_text('{"n":2,"z":0}')
            diff = subprocess.run([*command, "diff", before, after], capture_output=True)
            self.assertEqual(diff.returncode, 1)
            changes = decode_json(diff.stdout)["differences"]
            self.assertEqual([c["path"] for c in changes], ["/n", "/z"])
            for change, expected in zip(changes, ("2", "-0")):
                self.assertIs(type(change["before"]), Decimal)
                self.assertEqual(change["before"].as_tuple(), Decimal(expected).as_tuple())
                self.assertIs(type(change["after"]), int)

            wanted = {"scope": "exact numerical tokens", "fields": [{"name": "n", "dataType": "N"}],
                      "rows": [[decode_json("2e0")]]}
            before.write_text(encode_json(wanted))
            raw = response(wanted)
            for actual, code in ((2, 1), (Decimal("2e0"), 0)):
                with self.subTest(actual=repr(actual)):
                    raw["result"]["rows"] = [[actual]]
                    after.write_text(encode_json(raw))
                    result = subprocess.run([*command, "result", before, after], capture_output=True)
                    self.assertEqual(result.returncode, code, result.stdout)

    def bundle(self, work):
        def pin(name, content):
            data = (encode_json(content) + "\n").encode()
            (work / name).write_bytes(data)
            return {"path": name, "sha256": hashlib.sha256(data).hexdigest()}
        manifest = {"schema_version": 1, "case_id": "synthetic-CF01", "provenance": "synthetic",
                    "expected": expectation(), "baseline": pin("W0.tbl", wire()),
                    "versions": {key: "fixture-version-1" for key in VERSION_KEYS},
                    "saves": {}, "executions": {}}
        manifest["versions"].update(model_version="4.19.0", tblgen_commit="1" * 40,
                                    tblgen_binary_sha256="2" * 64)
        stage_pins = {"W0": manifest["baseline"]}
        for i, (stage, parent) in enumerate(SAVE_PARENTS.items()):
            saved = wire()
            if stage.startswith("modify-schema/"):
                saved["properties"]["modifyDbTableEnabled"] = ["field", "index", "constraint"]
            stage_pins[stage] = pin(f"save-{i}.tbl", saved)
            manifest["saves"][stage] = {"case_id": manifest["case_id"], "stage": stage,
                "parent_sha256": stage_pins[parent]["sha256"], "wire": stage_pins[stage],
                "versions": dict(manifest["versions"])}
            if stage == "modify-schema/W1":
                manifest["saves"][stage]["intentional_changes"] = [{
                    "path": "/properties/modifyDbTableEnabled", "before": False,
                    "after": ["field", "index", "constraint"]}]
        for i, stage in enumerate(WIRE_STAGES):
            manifest["executions"][stage] = {"case_id": manifest["case_id"], "stage": stage,
                "wire_sha256": stage_pins[stage]["sha256"], "response": pin(f"response-{i}.json", response()),
                "versions": dict(manifest["versions"])}
        return manifest

    def test_synthetic_evidence_cannot_turn_into_platform_or_physical_acceptance(self):
        with tempfile.TemporaryDirectory() as tmp:
            manifest = self.bundle(Path(tmp))
            report = audit_bundle(manifest, Path(tmp))
            self.assertTrue(all(v["status"] == "passed" for s in ("saves", "executions") for v in report[s].values()))
            self.assertTrue(all(v["status"] == "not_run" for v in report["physical"].values()))
            self.assertIs(report["platform_verified"], False)
            self.assertEqual(report["status"], "unverified")
            manifest["saves"].clear()
            manifest["executions"].clear()
            report = audit_bundle(manifest, Path(tmp))
            self.assertTrue(all(v["status"] == "not_run" for s in ("saves", "executions") for v in report[s].values()))

    def test_wrong_case_stage_hash_or_version_cannot_green_evidence(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            original = self.bundle(base)
            for section, stage, key, value in (
                ("saves", "ordinary/W1", "parent_sha256", "0" * 64),
                ("saves", "ordinary/W1", "stage", "modify-schema/W1"),
                ("saves", "ordinary/W1", "case_id", "other-case"),
                ("saves", "ordinary/W1", "versions", {}),
                ("executions", "W0", "wire_sha256", "0" * 64),
                ("executions", "W0", "stage", "ordinary/W1"),
                ("executions", "W0", "versions", {}),
                ("executions", "W0", "executed", False),
            ):
                with self.subTest(section=section, key=key):
                    mutant = copy.deepcopy(original)
                    mutant[section][stage][key] = value
                    self.assertEqual(audit_bundle(mutant, base)[section][stage]["status"], "unverified")
            (base / "response-0.json").write_text(encode_json({"ok": True, "result": {}}))
            self.assertEqual(audit_bundle(original, base)["executions"]["W0"]["status"], "unverified")

    def test_unknown_stages_and_physical_claims_are_rejected(self):
        with tempfile.TemporaryDirectory() as tmp:
            original = self.bundle(Path(tmp))
            for key, value in (("physical", {"status": "passed"}), ("status", "passed")):
                mutant = copy.deepcopy(original)
                mutant[key] = value
                with self.assertRaises(ValueError):
                    audit_bundle(mutant, Path(tmp))
            original["executions"]["W3"] = {}
            with self.assertRaises(ValueError):
                audit_bundle(original, Path(tmp))

    def test_model_version_and_predecessor_version_cannot_be_relabelled(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            manifest = self.bundle(base)
            manifest["versions"]["model_version"] = "wrong-version"
            for section in ("saves", "executions"):
                for record in manifest[section].values():
                    record["versions"]["model_version"] = "wrong-version"
            report = audit_bundle(manifest, base)
            self.assertEqual(report["baseline_version_status"], "unverified")
            self.assertTrue(all(item["status"] == "unverified" for s in ("saves", "executions")
                                for item in report[s].values()))
            manifest = self.bundle(base)
            manifest["saves"]["ordinary/W1"]["versions"]["backend_build"] = "another-build"
            report = audit_bundle(manifest, base)
            self.assertEqual(report["saves"]["ordinary/W2"]["status"], "unverified")
            self.assertEqual(report["executions"]["ordinary/W2"]["status"], "unverified")

    def test_modify_schema_track_requires_a_real_declared_permission_change(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            manifest = self.bundle(base)
            del manifest["saves"]["modify-schema/W1"]["intentional_changes"]
            report = audit_bundle(manifest, base)
            self.assertEqual(report["saves"]["modify-schema/W1"]["status"], "unverified")
            self.assertEqual(report["saves"]["modify-schema/W2"]["status"], "unverified")

    def test_cli_distinguishes_match_mismatch_and_invalid_input(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            wanted, raw = root / "expected.json", root / "raw.json"
            wanted.write_text(encode_json(expectation()))
            raw.write_text(encode_json(response()))
            command = [sys.executable, "-B", str(ROOT / "scripts/save_consistency.py"), "result", str(wanted), str(raw)]
            self.assertEqual(subprocess.run(command, capture_output=True).returncode, 0)
            broken = response()
            broken["result"]["columns"][1]["dataType"] = "C"
            raw.write_text(encode_json(broken))
            self.assertEqual(subprocess.run(command, capture_output=True).returncode, 1)
            raw.write_text('{"ok":true,"ok":false}')
            self.assertEqual(subprocess.run(command, capture_output=True).returncode, 2)


if __name__ == "__main__":
    unittest.main()
