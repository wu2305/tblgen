#!/usr/bin/env python3
"""Read-only, separately scoped hotel contract preview; never closes N7 by itself.

The four fixed inputs are precompiled and SHA-256 pinned. This runner neither
rewrites their sources nor substitutes synthetic fixtures. See
docs/hotel-preview-acceptance.md for the manifest and exit-code contract.
"""

import argparse
from collections import Counter
from copy import deepcopy
from datetime import datetime, timezone
from decimal import Decimal
import json
import math
import os
from pathlib import Path
import re
import subprocess
import sys

import author_test_support
from author_test_support import file_identity, source_identity


MODELS = {"daily": 42, "channel": 5}
VARIANTS = ("original", "dev-aligned")
CASE_IDS = tuple(f"{variant}/{model}" for variant in VARIANTS for model in MODELS)
METADATA_KEYS = ("dataType", "dbfield", "length", "decimal", "isDimension")
EXIT_GATE = "all four preview requests, original column order, and no observed mismatch"


def require(condition, message):
    if not condition:
        raise ValueError(message)


def decode_json(data):
    def invalid_constant(value):
        raise ValueError(f"non-finite JSON constant: {value}")

    def unique_keys(pairs):
        result = {}
        for key, value in pairs:
            require(key not in result, "duplicate JSON object key")
            result[key] = value
        return result

    return json.loads(data, parse_float=Decimal, parse_constant=invalid_constant, object_pairs_hook=unique_keys)


def read_json(path):
    return decode_json(Path(path).read_text(encoding="utf-8"))


def encode_json(value, level=0):
    """Serialize exact JSON decimals without converting them through float.

    Only JSON containers and Decimal need special handling. Ordinary scalar
    values and string keys use the standard encoder, including its escaping.
    """
    if isinstance(value, Decimal):
        require(value.is_finite(), "non-finite JSON decimal")
        return str(value)
    if isinstance(value, dict):
        if not value:
            return "{}"
        parts = []
        for key, item in value.items():
            require(isinstance(key, str), "JSON object keys must be strings")
            parts.append("  " * (level + 1) + json.dumps(key, ensure_ascii=False, allow_nan=False)
                         + ": " + encode_json(item, level + 1))
        return "{\n" + ",\n".join(parts) + "\n" + "  " * level + "}"
    if isinstance(value, list):
        if not value:
            return "[]"
        return ("[\n" + ",\n".join("  " * (level + 1) + encode_json(item, level + 1) for item in value)
                + "\n" + "  " * level + "]")
    return json.dumps(value, ensure_ascii=False, allow_nan=False)


def write_json(path, value):
    path = Path(path)
    path.write_text(encode_json(value) + "\n", encoding="utf-8")
    path.chmod(0o600)


def validate_pin(pin):
    require(isinstance(pin, dict) and isinstance(pin.get("path"), str) and pin["path"].strip(),
            "each artifact must declare a path")
    require(isinstance(pin.get("sha256"), str)
            and re.fullmatch(r"[0-9a-f]{64}", pin["sha256"]) is not None,
            "each artifact must declare a lowercase SHA-256")


def validate_manifest(manifest):
    """Validate the fixed inventory before reading private inputs or calling a service."""
    require(isinstance(manifest, dict) and type(manifest.get("schema_version")) is int
            and manifest["schema_version"] == 1,
            "manifest schema_version must be 1")
    require(type(manifest.get("example_only")) is bool, "declare example_only explicitly")
    models = manifest.get("models")
    require(isinstance(models, dict) and set(models) == set(MODELS),
            "model inventory must be exactly daily and channel")
    for model, count in MODELS.items():
        contract = models[model]
        require(isinstance(contract, dict), "model contract must be an object")
        target = contract.get("target")
        require(isinstance(target, dict) and set(target) == {"datasource", "dbSchema", "dbTableName"}
                and all(isinstance(value, str) and value.strip() for value in target.values()),
                "target must declare datasource, dbSchema and dbTableName")
        fields = contract.get("fields")
        require(isinstance(fields, list) and len(fields) == count,
                f"{model} must declare exactly {count} original contract fields")
        for field in fields:
            require(isinstance(field, dict)
                    and all(isinstance(field.get(key), str) and field[key].strip()
                            for key in ("name", "dataType", "dbfield")),
                    "fields require name, dataType and dbfield")
            for key in ("length", "decimal"):
                if key in field:
                    require(type(field[key]) is int and field[key] >= 0,
                            "declared length/decimal must be nonnegative integers")
            if "isDimension" in field:
                require(type(field["isDimension"]) is bool, "isDimension must be boolean")
        require(len({field["name"] for field in fields}) == count, "duplicate contract column name")
        require(len({field["dbfield"] for field in fields}) == count, "duplicate contract physical field")
    mappings = manifest.get("mapping_diff")
    require(isinstance(mappings, list) and len(mappings) == 6, "declare exactly six mapping differences")
    seen = set()
    for mapping in mappings:
        require(isinstance(mapping, dict) and mapping.get("model") in MODELS,
                "mapping difference must name daily or channel")
        key = (mapping["model"], mapping.get("name"))
        require(isinstance(key[1], str) and key not in seen, "duplicate or invalid mapping difference")
        seen.add(key)
        fields = {field["name"]: field for field in models[key[0]]["fields"]}
        require(key[1] in fields and mapping.get("original_dbfield") == fields[key[1]]["dbfield"],
                "mapping difference must match its original physical contract")
        require(isinstance(mapping.get("dev_aligned_dbfield"), str)
                and mapping["dev_aligned_dbfield"].strip()
                and mapping["dev_aligned_dbfield"] != mapping["original_dbfield"],
                "declare a distinct DEV physical field explicitly; no inferred mapping")
        if mapping.get("evidence") is not None:
            validate_pin(mapping["evidence"])
    require(Counter(model for model, _ in seen) == {"daily": 3, "channel": 3},
            "mapping difference inventory must contain three fields for each model")
    cases = manifest.get("cases")
    require(isinstance(cases, list) and cases, "case inventory must not be empty")
    ids = []
    for case in cases:
        require(isinstance(case, dict) and case.get("model") in MODELS
                and case.get("variant") in VARIANTS, "invalid hotel case")
        ids.append(case_id(case))
        validate_pin(case.get("compiled"))
        require(Path(case["compiled"]["path"]).suffix == ".tbl", "compiled input must be a .tbl file")
        if case.get("author") is not None:
            validate_pin(case["author"])
        require(isinstance(case.get("sources"), list) and case["sources"],
                "each case must pin its source declarations")
        for source in case["sources"]:
            validate_pin(source)
        require(len({source["path"] for source in case["sources"]}) == len(case["sources"]),
                "duplicate source declaration")
        if case.get("expected_rows") is not None:
            validate_pin(case["expected_rows"])
    require(len(ids) == len(set(ids)) and set(ids) == set(CASE_IDS),
            "case inventory must contain original/dev-aligned x daily/channel exactly once")
    require(len({case["compiled"]["path"] for case in cases}) == 4,
            "each original and DEV variant must use its own compiled artifact")
    for model in MODELS:
        pair = [case["compiled"]["sha256"] for case in cases if case["model"] == model]
        require(pair[0] != pair[1], "original and DEV compiled hashes must differ")
        aligned = expected_fields(manifest, {"model": model, "variant": "dev-aligned"})
        require(len({field["dbfield"] for field in aligned}) == len(aligned),
                "DEV mapping introduces duplicate physical fields")
    for key in ("compiler_binary", "preview_launcher"):
        validate_pin(manifest.get(key))
    return {case_id(case): case for case in cases}


def case_id(case):
    return f"{case['variant']}/{case['model']}"


def expected_fields(manifest, case):
    fields = deepcopy(manifest["models"][case["model"]]["fields"])
    if case["variant"] == "dev-aligned":
        changes = {change["name"]: change["dev_aligned_dbfield"]
                   for change in manifest["mapping_diff"] if change["model"] == case["model"]}
        for field in fields:
            if field["name"] in changes:
                field["dbfield"] = changes[field["name"]]
    return fields


def checked_pin(pin, base):
    path = (base / pin["path"]).resolve(strict=True)
    identity = file_identity(path)
    require(identity["sha256"] == pin["sha256"], "artifact SHA-256 mismatch: " + str(path))
    return identity


def compare_structure(columns, fields):
    """Compare raw positions, with no name alignment or metadata key guessing."""
    names = ([column.get("name") if isinstance(column, dict) else None for column in columns]
             if isinstance(columns, list) else [])
    expected = [field["name"] for field in fields]
    ordered = bool(expected) and names == expected and len(set(expected)) == len(expected)
    checks = []
    for position, field in enumerate(fields):
        column = columns[position] if isinstance(columns, list) and position < len(columns) else None
        attributes = {}
        for key in METADATA_KEYS:
            if key not in field:
                continue  # An undeclared precision is not an invented precision.
            if not isinstance(column, dict) or key not in column or column[key] is None:
                attributes[key] = {"status": "unverified", "expected": field[key]}
            else:
                same = type(column[key]) is type(field[key]) and column[key] == field[key]
                attributes[key] = {"status": "passed" if same else "failed",
                                   "expected": field[key], "actual": column[key]}
        checks.append({"position": position + 1, "name": field["name"], "attributes": attributes})
    statuses = [value["status"] for check in checks for value in check["attributes"].values()]
    status = ("failed" if not ordered or "failed" in statuses else
              "unverified" if "unverified" in statuses else "passed")
    return {"status": status, "column_order_matches": ordered,
            "actual_names": names, "expected_names": expected, "metadata": checks}


def compare_sample(rows, fields, expectation):
    """A supplied, scoped row multiset is a sample oracle, never a grain proof."""
    if expectation is None:
        return {"status": "unverified", "reason": "no independently expected rows supplied"}
    expected = expectation.get("rows") if isinstance(expectation, dict) else None
    if (not isinstance(expectation, dict) or not isinstance(expectation.get("scope"), str)
            or not expectation["scope"].strip() or not isinstance(expected, list)):
        return {"status": "failed", "reason": "expected rows require a nonempty scope and rows list"}
    if any(field["dataType"] not in ("C", "D", "I", "N") for field in fields):
        return {"status": "unverified", "reason": "sample comparison does not support a declared dataType",
                "scope": expectation["scope"], "expected_rows": expected}

    def tagged(value, kind):
        if value is None:
            return ("null",)
        if kind in ("C", "D"):
            require(type(value) is str, "C/D sample values must be strings or NULL")
            return ("string", value)
        if type(value) is Decimal:
            require(value.is_finite(), "I/N sample values must be finite numbers")
            integral = value == value.to_integral_value()
        else:
            require(type(value) in (int, float) and (type(value) is int or math.isfinite(value)),
                    "I/N sample values must be finite numbers or NULL, never bool/text")
            integral = type(value) is int or value.is_integer()
        require(kind != "I" or integral, "I sample must be integral")
        return ("number", value)

    def bag(values):
        require(isinstance(values, list), "rows must be a list")
        result = []
        for row in values:
            require(isinstance(row, list) and len(row) == len(fields), "sample row width mismatch")
            result.append(tuple(tagged(value, field["dataType"]) for value, field in zip(row, fields)))
        return Counter(result)

    try:
        matches = bag(rows) == bag(expected)
    except ValueError as error:
        return {"status": "failed", "reason": str(error), "scope": expectation["scope"],
                "expected_rows": expected}
    return {"status": "passed" if matches else "failed", "scope": expectation["scope"],
            "expected_rows": expected, "policy": "exact typed multiset; multiplicity preserved; D is exact text"}


def captured_preview(launcher, model, flag, limit, workspace, destination, env, timeout, responses=None):
    options = ["--sql"] if flag == "sql" else ["--rows", str(limit)]
    argv = [sys.executable, launcher, "preview", model, *options]
    item = {"argv": argv, "executed": responses is None, "cwd": str(workspace),
            "started_at": datetime.now(timezone.utc).isoformat()}
    stdout, stderr = b"", b""
    try:
        if responses is None:
            process = subprocess.run(argv, cwd=workspace, env=env, capture_output=True, timeout=timeout)
            stdout, stderr = process.stdout, process.stderr
            item["exit_code"] = process.returncode
        else:
            fixture = responses / (flag + ".stdout")
            stdout = fixture.read_bytes()
            item.update(exit_code=0, offline_fixture=file_identity(fixture))
    except subprocess.TimeoutExpired as error:
        stdout, stderr = error.stdout or b"", error.stderr or b""
        item.update(exit_code=None, error="preview timeout")
    except OSError as error:
        item.update(exit_code=None, error_type=type(error).__name__)
    for name, data in (("stdout", stdout), ("stderr", stderr)):
        path = destination / (flag + "." + name)
        path.write_bytes(data)
        path.chmod(0o600)
        item[name] = file_identity(path)
    item["finished_at"] = datetime.now(timezone.utc).isoformat()
    item["status"] = "failed"
    try:
        envelope = decode_json(stdout)
        require(item.get("exit_code") == 0 and isinstance(envelope, dict) and envelope.get("ok") is True
                and isinstance(envelope.get("result"), dict), "unsuccessful preview envelope")
        result = envelope["result"]
        if flag == "sql":
            require(isinstance(result.get("sql"), str) and result["sql"].strip(), "missing SQL text")
            sql_path = destination / "query.sql"
            sql_path.write_text(result["sql"], encoding="utf-8")
            sql_path.chmod(0o600)
            item["sql"] = result["sql"]
            item["sql_file"] = file_identity(sql_path)
        item["status"] = "passed"
        return item, result
    except (ValueError, TypeError, UnicodeError):
        item["error"] = item.get("error", "invalid or unsuccessful preview envelope; raw bytes retained")
        return item, None


def compiled_contract(path, target, fields):
    model = read_json(path)
    nodes = model.get("dataFlow", {}).get("nodes", {})
    require(isinstance(nodes, dict), "compiled dataFlow.nodes must be an object")
    outputs = [node for node in nodes.values() if isinstance(node, dict) and node.get("type") == "Output"]
    require(len(outputs) == 1, "compiled model must contain exactly one Output")
    result = compare_structure(outputs[0].get("fields"), fields)
    actual_target = {key: model.get("properties", {}).get(key) for key in target}
    result["expected_target"] = target
    result["actual_target"] = actual_target
    result["target_matches"] = actual_target == target
    if not result["target_matches"]:
        result["status"] = "failed"
    return result


def preview_case(case, manifest, identities, workspace, destination, env, limit, timeout, responses=None):
    destination.mkdir(mode=0o700)
    fields = expected_fields(manifest, case)
    model = identities["compiled"]["path"]
    item = {"status": "running", "inputs": identities, "expected_fields": fields,
            "business_grain": {"status": "unverified", "reason": "limited preview cannot prove business grain"}}
    try:
        item["compiled_contract"] = compiled_contract(model, manifest["models"][case["model"]]["target"], fields)
    except (ValueError, TypeError, AttributeError) as error:
        item["compiled_contract"] = {"status": "failed", "error_type": type(error).__name__}
    # Retain both responses even if SQL, the compiled contract, or another case failed.
    launcher = identities["preview_launcher"]["path"]
    item["sql_preview"], _ = captured_preview(launcher, model, "sql", limit, workspace, destination, env, timeout, responses)
    item["rows_preview"], result = captured_preview(launcher, model, "rows", limit, workspace, destination, env, timeout, responses)
    result = result or {}
    item["raw_columns"] = result.get("columns")
    item["raw_rows"] = result.get("rows")
    item["structure"] = compare_structure(item["raw_columns"], fields)
    columns, rows = item["raw_columns"], item["raw_rows"]
    item["row_shape_matches"] = (isinstance(columns, list) and isinstance(rows, list)
                                  and len(rows) <= limit
                                  and all(isinstance(row, list) and len(row) == len(columns) for row in rows))
    try:
        expectation = read_json(identities["expected_rows"]["path"]) if "expected_rows" in identities else None
        item["sample_values"] = compare_sample(rows, fields, expectation)
    except (OSError, ValueError, TypeError) as error:
        item["sample_values"] = {"status": "failed", "error_type": type(error).__name__}
    item["status"] = "complete"
    item["preview_passed"] = (
        item["sql_preview"]["status"] == item["rows_preview"]["status"] == "passed"
        and item["compiled_contract"]["status"] == "passed"
        and item["structure"]["column_order_matches"]
        and item["structure"]["status"] != "failed"
        and item["row_shape_matches"] and item["sample_values"]["status"] != "failed")
    return item


def report_passes(report):
    cases = report.get("cases", {})
    return (set(cases) == set(CASE_IDS) and report.get("input_integrity") == "passed"
            and all(isinstance(cases[name], dict) and cases[name].get("status") == "complete"
                    and cases[name].get("preview_passed") is True for name in CASE_IDS))


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--manifest", required=True, type=Path)
    parser.add_argument("--report-dir", required=True, type=Path)
    parser.add_argument("--workspace", type=Path, default=Path.cwd())
    parser.add_argument("--rows", type=int, default=1, help="read-only preview limit, default 1")
    parser.add_argument("--timeout", type=int, default=60, help="per-preview timeout in seconds")
    parser.add_argument("--check-manifest", action="store_true", help="schema only; no input files or service read")
    parser.add_argument("--offline-responses", type=Path,
                        help="use case-directory sql.stdout/rows.stdout mocks; never live evidence")
    args = parser.parse_args(argv)
    require(1 <= args.rows <= 10000 and 1 <= args.timeout <= 600, "invalid rows limit or timeout")
    destination = args.report_dir.resolve()
    require(not destination.exists() or not any(destination.iterdir()), "report directory must be new or empty")
    destination.mkdir(mode=0o700, parents=True, exist_ok=True)
    destination.chmod(0o700)
    report = {"schema_version": 1, "started_at": datetime.now(timezone.utc).isoformat(),
              "evidence_kind": ("manifest-only" if args.check_manifest else
                                "offline-mock" if args.offline_responses else "live-preview-attempt"),
              "expected_case_ids": list(CASE_IDS), "exit_gate": EXIT_GATE, "row_limit": args.rows,
              "cases": {name: {"status": "pending"} for name in CASE_IDS},
              "closed": False, "preview_passed": False, "input_integrity": "unverified",
              "closure_reason": "Business grain and six-field business equivalence require separate evidence and sign-off.",
              "runner_source": source_identity([__file__, author_test_support.__file__])}
    result_code = 1
    pins = []
    try:
        manifest_path = args.manifest.resolve(strict=True)
        report["manifest"] = file_identity(manifest_path)
        manifest = read_json(manifest_path)
        cases = validate_manifest(manifest)
        report["manifest_valid"] = True
        report["mapping_diff"] = manifest["mapping_diff"]
        report["mapping_equivalence"] = {"status": "unverified", "reason": "mapping declarations are not business proof"}
        if args.check_manifest:
            result_code = 0
        else:
            require(manifest["example_only"] is False or args.offline_responses is not None,
                    "synthetic example manifest cannot request live hotel acceptance")
            base, workspace = manifest_path.parent, args.workspace.resolve(strict=True)
            cfg = read_json(workspace / "package.json")
            require(cfg["syncConfig"]["currentDevelopment"]["project"] == "DEV", "workspace must select DEV")
            servers = [server for server in cfg["serverConfigs"]
                       if server["serverName"] == cfg["syncConfig"]["currentServer"]]
            require(len(servers) == 1 and isinstance(servers[0].get("serverUrl"), str), "select exactly one DEV server")
            report["workspace_config"] = file_identity(workspace / "package.json")
            env = dict(os.environ, SUCCSYNC_SERVER=servers[0]["serverUrl"], SUCCSYNC_AUTO_UPDATE="0")

            def pin(value):
                identity = checked_pin(value, base)
                pins.append(identity)
                return identity

            compiler, launcher = pin(manifest["compiler_binary"]), pin(manifest["preview_launcher"])
            report["compiler_binary"] = compiler
            report["preview_launcher"] = launcher
            report["python_binary"] = file_identity(sys.executable)
            report["compilation_provenance"] = "declared compiler identity only; runner previews precompiled .tbl and does not prove how it was built"
            prepared = {}
            model_paths = set()
            for name in CASE_IDS:
                case = cases[name]
                identity = {"compiled": pin(case["compiled"]), "sources": [pin(source) for source in case["sources"]],
                            "preview_launcher": launcher}
                model_path = Path(identity["compiled"]["path"])
                require(model_path.is_relative_to(workspace / "projects/DEV/data/tables"),
                        "compiled model must be inside this workspace's projects/DEV/data/tables")
                require(model_path not in model_paths, "resolved compiled paths must be distinct")
                model_paths.add(model_path)
                for key in ("author", "expected_rows"):
                    if case.get(key) is not None:
                        identity[key] = pin(case[key])
                prepared[name] = identity
            report["mapping_evidence"] = [pin(change["evidence"]) if change.get("evidence") else None
                                          for change in manifest["mapping_diff"]]
            report["input_integrity"] = "passed"
            write_json(destination / "report.json", report)
            for name in CASE_IDS:
                try:
                    report["cases"][name] = preview_case(cases[name], manifest, prepared[name], workspace,
                        destination / name.replace("/", "-"), env, args.rows, args.timeout,
                        args.offline_responses / name.replace("/", "-") if args.offline_responses else None)
                except Exception as error:
                    report["cases"][name] = {"status": "error", "error_type": type(error).__name__}
                write_json(destination / "report.json", report)
            # Recheck bytes after requests: identities captured before a mutable run
            # must not silently stand for changed model/source/launcher artifacts.
            for identity in [*pins, report["manifest"], report["workspace_config"]]:
                require(file_identity(identity["path"])["sha256"] == identity["sha256"],
                        "input changed during preview")
            report["preview_passed"] = report_passes(report)
            result_code = 0 if report["preview_passed"] else 1
    except Exception as error:
        report["input_integrity"] = "failed"
        report["error_type"] = type(error).__name__
        # Configuration errors are useful; arbitrary launcher stderr is only in
        # private raw artifacts and never copied to terminal output.
        if isinstance(error, ValueError):
            report["error"] = str(error)
    finally:
        report["finished_at"] = datetime.now(timezone.utc).isoformat()
        report["exit_code"] = result_code
        write_json(destination / "report.json", report)
    print(json.dumps({"report": str(destination / "report.json"), "exit_code": result_code,
                      "preview_passed": report["preview_passed"], "closed": False,
                      "evidence_kind": report["evidence_kind"]}))
    return result_code


if __name__ == "__main__":
    sys.exit(main())
