#!/usr/bin/env python3
"""Read-only snapshot/result comparisons for issue #54.

No command saves a model, calls an engine, or extracts data. A matching local
fixture is an offline comparison, never evidence that a platform action ran.
"""

import argparse
from collections import Counter
from decimal import Decimal
import hashlib
from pathlib import Path
import re
import sys

from author_test_support import decode_json, encode_json


SAVE_PARENTS = {
    "ordinary/W1": "W0", "ordinary/W2": "ordinary/W1",
    "modify-schema/W1": "W0", "modify-schema/W2": "modify-schema/W1",
}
WIRE_STAGES = ("W0", *SAVE_PARENTS)
VERSION_KEYS = ("tblgen_commit", "tblgen_binary_sha256", "frontend_build", "backend_build",
                "database_dialect", "database_version", "model_version")
FIELD_KEYS = frozenset(("name", "dataType", "dbfield", "length", "decimal",
                        "isDimension", "driverType", "nullable"))
MISSING = object()


def require(condition, message):
    if not condition:
        raise ValueError(message)


def read_json(path):
    return decode_json(Path(path).read_bytes())


def pointer(parts):
    return "".join("/" + str(part).replace("~", "~0").replace("/", "~1") for part in parts)


def same_scalar(left, right):
    # In particular, bool is not int, and an integer token is not a decimal token.
    return type(left) is type(right) and left == right


def permission_value(value):
    return (type(value) is bool or (isinstance(value, list)
            and all(type(v) is str and v in ("field", "index", "constraint") for v in value)
            and len(set(value)) == len(value)))


def field_changes_enabled(value):
    return value is True or (isinstance(value, list) and "field" in value)


def timestamp_path(parts, left, right):
    return (len(parts) == 4 and parts[:2] == ("dataFlow", "nodes")
            and parts[3] == "lastModifyTime"
            and all(v is MISSING or (type(v) is int and v >= 0) for v in (left, right)))


def compare_wire(before, after, intentional_changes=()):
    """Compare full JSON without discarding mirrors, field order, or unknown keys.

    The sole action-specific exception is an explicitly declared old/new value
    of properties.modifyDbTableEnabled. Other semantic paths cannot be
    allowlisted. Every declared switch change must actually occur.
    """
    require(isinstance(before, dict) and isinstance(after, dict), "wire must be a JSON object")
    require(isinstance(intentional_changes, (list, tuple)) and len(intentional_changes) <= 1,
            "at most one explicit modifyDbTableEnabled change is supported")
    permitted = {}
    for change in intentional_changes:
        require(isinstance(change, dict) and set(change) == {"path", "before", "after"}
                and change["path"] == "/properties/modifyDbTableEnabled",
                "only properties.modifyDbTableEnabled can be an intentional change")
        require(all(permission_value(change[k]) for k in ("before", "after")),
                "permission changes require booleans or unique field/index/constraint arrays")
        require(not same_scalar(change["before"], change["after"]), "switch must change")
        permitted[change["path"]] = change
    differences, ignored, accepted = [], [], []
    stack = [((), before, after)]
    while stack:
        parts, left, right = stack.pop()
        path = pointer(parts)
        if (path in permitted and same_scalar(left, permitted[path]["before"])
                and same_scalar(right, permitted[path]["after"])):
            accepted.append(path)
        elif isinstance(left, dict) and isinstance(right, dict):
            for key in reversed(sorted(left.keys() | right.keys())):
                stack.append(((*parts, key), left.get(key, MISSING), right.get(key, MISSING)))
        elif isinstance(left, list) and isinstance(right, list):
            for index in reversed(range(max(len(left), len(right)))):
                stack.append(((*parts, index), left[index] if index < len(left) else MISSING,
                              right[index] if index < len(right) else MISSING))
        elif left is not MISSING and right is not MISSING and same_scalar(left, right):
            continue
        elif timestamp_path(parts, left, right):
            ignored.append(path)
        else:
            item = {"path": path, "before_present": left is not MISSING,
                    "after_present": right is not MISSING}
            if left is not MISSING:
                item["before"] = left
            if right is not MISSING:
                item["after"] = right
            differences.append(item)
    for path in permitted.keys() - set(accepted):
        differences.append({"path": path, "reason": "declared switch change was not observed"})
    return {"status": "failed" if differences else "passed", "differences": differences,
            "ignored_paths": ignored, "intentional_changes": accepted}


def validate_expectation(expectation):
    require(isinstance(expectation, dict), "expectation must be an object")
    require(isinstance(expectation.get("scope"), str) and expectation["scope"].strip(),
            "expected rows require an explicit scope")
    fields = expectation.get("fields")
    require(isinstance(fields, list) and fields, "expected fields must be nonempty")
    for field in fields:
        require(isinstance(field, dict) and not field.keys() - FIELD_KEYS
                and isinstance(field.get("name"), str) and field["name"]
                and field.get("dataType") in ("C", "D", "I", "N"),
                "expected field needs a name and supported dataType; unknown metadata keys are rejected")
        for key in ("name", "dataType", "dbfield", "driverType"):
            if key in field:
                require(isinstance(field[key], str) and field[key].strip(), f"{key} must be nonempty text")
        for key in ("length", "decimal"):
            if key in field:
                require(type(field[key]) is int, f"{key} must be an integer")
        for key in ("isDimension", "nullable"):
            if key in field:
                require(type(field[key]) is bool, f"{key} must be boolean")
    require(len({f["name"] for f in fields}) == len(fields), "duplicate expected column")
    row_bag(expectation.get("rows"), fields)
    return fields


def row_bag(rows, fields):
    require(isinstance(rows, list), "rows must be a JSON array")
    result = Counter()
    for row in rows:
        require(isinstance(row, list) and len(row) == len(fields), "row width differs from column count")
        values = []
        for value, field in zip(row, fields):
            kind = field["dataType"]
            if value is None:
                require(field.get("nullable") is not False, "non-nullable column contains NULL")
                token = ("null",)
            elif kind in ("C", "D"):
                require(type(value) is str, f"{kind} requires string values or NULL")
                token = ("text", value)
            else:
                require(type(value) in (int, Decimal), "numeric values cannot be booleans, strings, or floats")
                require(type(value) is int or value.is_finite(), "non-finite decimal")
                require(kind != "I" or type(value) is int, "I requires JSON integer tokens")
                token = ("int" if type(value) is int else "decimal", value)
            values.append(token)
        result[tuple(values)] += 1
    return result


def compare_result(envelope, expectation):
    """Check raw SuccBI-shaped columns and rows; never reorder or deduplicate."""
    fields = validate_expectation(expectation)
    if not (isinstance(envelope, dict) and envelope.get("ok") is True
            and isinstance(envelope.get("result"), dict)):
        return {"status": "failed", "reason": "missing or unsuccessful raw result envelope"}
    result = envelope["result"]
    columns = result.get("columns")
    names = ([col.get("name") if isinstance(col, dict) else None for col in columns]
             if isinstance(columns, list) else [])
    expected_names = [field["name"] for field in fields]
    findings = []
    if names != expected_names:
        findings.append({"status": "failed", "path": "/result/columns", "reason": "raw column order/count/name mismatch",
                         "expected": expected_names, "actual": names})
    for i, field in enumerate(fields):
        actual = columns[i] if isinstance(columns, list) and i < len(columns) else None
        for key, wanted in field.items():
            if key == "name":
                continue
            value = actual.get(key, MISSING) if isinstance(actual, dict) else MISSING
            if value is MISSING or value is None:
                findings.append({"status": "unverified", "path": f"/result/columns/{i}/{key}",
                                 "reason": "returned metadata is missing", "expected": wanted})
            elif not same_scalar(value, wanted):
                findings.append({"status": "failed", "path": f"/result/columns/{i}/{key}",
                                 "expected": wanted, "actual": value})
    try:
        if row_bag(result.get("rows"), fields) != row_bag(expectation["rows"], fields):
            findings.append({"status": "failed", "path": "/result/rows", "reason": "typed row multiset differs"})
    except ValueError as error:
        findings.append({"status": "failed", "path": "/result/rows", "reason": str(error)})
    status = ("failed" if any(f["status"] == "failed" for f in findings) else
              "unverified" if findings else "passed")
    return {"status": status, "scope": expectation["scope"], "findings": findings,
            "comparison": "raw ordered columns; exact typed row multiset; integer and decimal tokens distinct"}


def pinned_json(pin, base):
    require(isinstance(pin, dict) and set(pin) == {"path", "sha256"}
            and isinstance(pin["path"], str) and pin["path"].strip()
            and isinstance(pin["sha256"], str) and re.fullmatch(r"[0-9a-f]{64}", pin["sha256"]),
            "artifact requires path and lowercase SHA-256")
    data = (base / pin["path"]).read_bytes()
    require(hashlib.sha256(data).hexdigest() == pin["sha256"], "artifact SHA-256 mismatch")
    return decode_json(data)


def versions_match(expected, actual):
    return (isinstance(expected, dict) and isinstance(actual, dict)
            and set(expected) == set(VERSION_KEYS) and actual == expected
            and all(isinstance(expected[k], str) and expected[k].strip()
                    and expected[k].strip().lower() not in ("unknown", "unverified", "todo", "")
                    for k in VERSION_KEYS)
            and re.fullmatch(r"[0-9a-f]{40}", expected["tblgen_commit"]) is not None
            and re.fullmatch(r"[0-9a-f]{64}", expected["tblgen_binary_sha256"]) is not None)


def wire_version_matches(wire, versions):
    return (isinstance(wire, dict) and isinstance(versions, dict)
            and isinstance(wire.get("version"), str) and bool(wire["version"])
            and wire["version"] == versions.get("model_version"))


def audit_bundle(manifest, base):
    """Audit supplied evidence; missing actions remain not_run.

    Physical acceptance is deliberately not implemented in this first collector:
    a query response cannot stand in for extraction plus catalog and readback.
    """
    require(isinstance(manifest, dict) and type(manifest.get("schema_version")) is int
            and manifest["schema_version"] == 1, "schema_version must be 1")
    require(not manifest.keys() - {"schema_version", "case_id", "provenance", "expected",
                                  "baseline", "versions", "saves", "executions"},
            "unknown manifest key; physical captures require a future dedicated adapter")
    require(isinstance(manifest.get("case_id"), str) and manifest["case_id"].strip(), "case_id is required")
    require(manifest.get("provenance") in ("synthetic", "platform"), "declare synthetic/platform provenance")
    expected = manifest.get("expected")
    fields = validate_expectation(expected)
    require(isinstance(manifest.get("saves", {}), dict)
            and not manifest.get("saves", {}).keys() - SAVE_PARENTS.keys(), "unknown save stage")
    require(isinstance(manifest.get("executions", {}), dict)
            and not manifest.get("executions", {}).keys() - set(WIRE_STAGES), "unknown execution stage")
    baseline = pinned_json(manifest.get("baseline"), base)
    require(isinstance(baseline, dict) and isinstance(baseline.get("dataFlow"), dict)
            and isinstance(baseline["dataFlow"].get("nodes"), dict),
            "baseline must contain dataFlow.nodes")
    wires = {"W0": (baseline, manifest["baseline"]["sha256"])}
    version_chain = {"W0": versions_match(manifest.get("versions"), manifest.get("versions"))
                     and wire_version_matches(baseline, manifest.get("versions"))}
    report = {"case_id": manifest["case_id"], "provenance": manifest["provenance"],
              "baseline_sha256": wires["W0"][1], "saves": {}, "executions": {}, "physical": {},
              "platform_verified": False,
              "baseline_version_status": "passed" if version_chain["W0"] else "unverified"}
    for stage, parent in SAVE_PARENTS.items():
        record = manifest.get("saves", {}).get(stage)
        if record is None:
            report["saves"][stage] = {"status": "not_run", "reason": "no save capture supplied"}
            continue
        try:
            require(isinstance(record, dict), "save capture must be an object")
            require(not record.keys() - {"case_id", "stage", "parent_sha256", "wire", "versions", "intentional_changes"},
                    "unknown save capture key; supplied status flags are not evidence")
            require(record.get("stage") == stage and record.get("case_id") == manifest["case_id"],
                    "save capture is bound to another case/stage")
            require(parent in wires and record.get("parent_sha256") == wires[parent][1],
                    "save capture parent wire does not match this trajectory")
            wire = pinned_json(record.get("wire"), base)
            changes = record.get("intentional_changes", [])
            require(not changes or stage == "modify-schema/W1", "only modify-schema/W1 may declare a switch change")
            if stage == "modify-schema/W1":
                require(isinstance(changes, list) and len(changes) == 1 and isinstance(changes[0], dict)
                        and not field_changes_enabled(changes[0].get("before"))
                        and field_changes_enabled(changes[0].get("after")),
                        "modify-schema/W1 must explicitly enable field changes from a disabled baseline")
            item = compare_wire(wires[parent][0], wire, changes)
            version_chain[stage] = (version_chain.get(parent, False)
                                    and versions_match(manifest.get("versions"), record.get("versions"))
                                    and wire_version_matches(wire, record.get("versions")))
            if not version_chain[stage]:
                item["version_status"] = "unverified"
                if item["status"] == "passed":
                    item["status"] = "unverified"
                item["reason"] = "missing or mismatched tool/platform/database/wire versions in this trajectory"
            wires[stage] = (wire, record["wire"]["sha256"])
            report["saves"][stage] = item
        except (OSError, ValueError, TypeError, RecursionError) as error:
            report["saves"][stage] = {"status": "unverified", "reason": str(error)}
    for stage in WIRE_STAGES:
        record = manifest.get("executions", {}).get(stage)
        if record is None:
            report["executions"][stage] = {"status": "not_run", "reason": "no execution capture supplied"}
        else:
            try:
                require(isinstance(record, dict) and record.get("stage") == stage
                        and record.get("case_id") == manifest["case_id"], "execution capture case/stage mismatch")
                require(not record.keys() - {"case_id", "stage", "wire_sha256", "response", "versions"},
                        "unknown execution capture key; supplied status flags are not evidence")
                require(stage in wires and record.get("wire_sha256") == wires[stage][1],
                        "execution response belongs to a different or unavailable wire")
                response = pinned_json(record.get("response"), base)
                item = compare_result(response, expected)
                if (not version_chain.get(stage, False)
                        or not versions_match(manifest.get("versions"), record.get("versions"))
                        or not all("driverType" in f for f in fields)):
                    item["evidence_status"] = "unverified"
                    if item["status"] == "passed":
                        item["status"] = "unverified"
                    item["reason"] = "matching versions and explicit driver type expectations are required"
                report["executions"][stage] = item
            except (OSError, ValueError, TypeError, RecursionError) as error:
                report["executions"][stage] = {"status": "unverified", "reason": str(error)}
        report["physical"][stage] = {"status": "not_run", "reason": "no physical extraction/capture adapter in this runner"}
    statuses = [item["status"] for section in ("saves", "executions", "physical") for item in report[section].values()]
    report["status"] = "failed" if "failed" in statuses else "unverified"
    report["scope"] = "local evidence comparison; no platform action is performed or independently attested"
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    diff = commands.add_parser("diff", help="compare two full wire JSON snapshots")
    diff.add_argument("before", type=Path)
    diff.add_argument("after", type=Path)
    rows = commands.add_parser("result", help="compare an expected contract and raw result envelope")
    rows.add_argument("expectation", type=Path)
    rows.add_argument("response", type=Path)
    bundle = commands.add_parser("audit", help="report supplied W0/W1/W2 evidence; incomplete evidence exits 1")
    bundle.add_argument("manifest", type=Path)
    args = parser.parse_args()
    try:
        if args.command == "diff":
            report = compare_wire(read_json(args.before), read_json(args.after))
        elif args.command == "result":
            report = compare_result(read_json(args.response), read_json(args.expectation))
        else:
            report = audit_bundle(read_json(args.manifest), args.manifest.resolve().parent)
        print(encode_json(report))
        return 0 if report["status"] == "passed" else 1
    except (OSError, ValueError, TypeError, RecursionError) as error:
        print(encode_json({"status": "invalid_input", "reason": str(error)}))
        return 2


if __name__ == "__main__":
    sys.exit(main())
