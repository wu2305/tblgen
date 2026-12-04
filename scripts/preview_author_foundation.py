#!/usr/bin/env python3
"""Read-only SuccBI proof of the generated author operators on a fixed synthetic row set.

Run in a zysf-bi workspace containing package.json and projects/DEV. Needs
TBLGEN (binary path), SUCCSYNC_RUN (v0.1.5 run.py), and configured credentials.
All local model files are placed in a temporary project subdirectory. The
script sends only preview requests. Set N7_REPORT to save the synthetic SQL and results locally.
Reports retain the case-name keys and add _meta (schema version 2), with the
complete case manifest, script/checkout and executable identities, and status.
Copy author_test_support.py alongside this script when replaying from a bundle.
"""
from collections import Counter
from datetime import datetime, timezone
from decimal import Decimal
import json
import math
import os
import re
from pathlib import Path
import subprocess
import sys
import tempfile

import author_test_support
from author_test_support import decode_json, encode_json, file_identity, resolve_binary, source_identity

TBLGEN = os.environ.get("TBLGEN")
RUN = os.environ.get("SUCCSYNC_RUN")
ROOT = Path.cwd()
NS = ("pg_catalog", "information_schema", "pg_toast")
EXPECTED_CASE_NAMES = (
    "filter", "aggregate", "grouped", "empty_global", "empty_grouped", "weighted",
    "composite", "duplicate_key", "null_keys", "reuse_and_alias", "on", "post",
    "order_reverse", "output_alias_swap", "output_same_source", "output_physical_swap",
    "order_derive_rename", "order_after_aggregate", "order_after_unpivot",
)
OFFLINE_CASE_NAMES = (
    "order_reverse", "output_alias_swap", "output_same_source", "output_physical_swap",
    "order_derive_rename", "order_after_aggregate", "order_after_unpivot",
)
VALUE_COMPARISON_POLICY = (
    "NULL is distinct from every scalar. C requires JSON strings. I/N accept JSON "
    "integers and finite decimals with exact numeric equality (1 equals 1.0); I values "
    "must be integral. Booleans, numeric strings, containers, and other declared "
    "types are rejected. JSON decimals are parsed and reported without float rounding. "
    "Direct Python float expectations use their JSON decimal representation. "
    "No rounding or tolerance is applied. Returned column "
    "metadata is retained verbatim; this is not a full engine type/precision check."
)


def write(path, obj):
    path.write_text(encode_json(obj), encoding="utf-8")


def tbl(*argv):
    p = subprocess.run([resolve_binary(TBLGEN), *argv], text=True, capture_output=True)
    if p.returncode:
        raise RuntimeError(p.stderr)
    return decode_json(p.stdout)


def field(name, kind="I"):
    out = {"name": name, "dbfield": name, "isDimension": kind != "N", "dataType": kind}
    if kind == "N":
        out.update(length=8, decimal=2)
    if kind == "C":
        out["length"] = 63
    return out


def number(value):
    return "NULL" if value is None else str(value)


def fixture_nodes(key, fields, values):
    """Replace a local ModelTable leaf with a live read of exactly three catalog names."""
    db = key + "_seed"
    tag = field("nspname", "C")
    steps = [
        {
            "type": "Filter",
            "fields": ["nspname"],
            "filter": " OR ".join(f"[nspname] = '{n}'" for n in NS),
        }
    ]
    for f in fields:
        column = values[f["name"]]
        expr = (
            "CASE "
            + " ".join(f"WHEN [nspname] = '{n}' THEN {number(v)}" for n, v in zip(NS, column))
            + " ELSE NULL END"
        )
        steps.append({"type": "AddField", "fields": [f["name"]], "addField": dict(f, exp=expr)})
    steps.append({"type": "RemoveField", "fields": ["nspname"]})
    return [
        {
            "type": "DbTable",
            "key": db,
            "alias": db,
            "config": {
                "datasource": "defdw",
                "dbSchema": "pg_catalog",
                "dbTableName": "pg_namespace",
            },
            "fields": [tag],
        },
        {"type": "Select", "key": key, "alias": key, "inputs": [db], "steps": steps},
    ]


def sources(work):
    defs = {
        "rows": (
            [
                field("row_id"),
                field("amt", "N"),
                field("w", "N"),
                field("price", "N"),
                field("account_id"),
                field("revision"),
            ],
            {
                "row_id": (1, 2, 3),
                "amt": (40, 40, None),
                "w": (1, 9, 0),
                "price": (100, 200, None),
                "account_id": (7, 7, 9),
                "revision": (1, 2, 1),
            },
        ),
        "rates": (
            [field("id"), field("revision"), field("rate")],
            {"id": (7, 7, 8), "revision": (1, 2, 1), "rate": (10, 20, 30)},
        ),
    }
    for role, (fs, _) in defs.items():
        write(
            work / (role + ".tbl"),
            {
                "dimensions": [f for f in fs if f["isDimension"]],
                "measures": [f for f in fs if not f["isDimension"]],
            },
        )
    return defs


def out(name, kind="I", source=None, precision=None, scale=None):
    f = field(name, kind)
    if source:
        f["source"] = source
    if precision:
        f.update(length=precision, decimal=scale)
    return f


def cases():
    nn = {"op": "filter", "expr": {"op": "isNotNull", "args": [{"col": "amt"}]}}
    empty = {
        "op": "filter",
        "expr": {"op": "gt", "args": [{"col": "row_id"}, {"literal": 9, "dataType": "I"}]},
    }
    agg = {
        "op": "aggregate",
        "groupBy": [],
        "metrics": [
            {"fn": "SUM", "column": "amt", "name": "money"},
            {"fn": "COUNT", "column": "amt", "name": "known"},
            {"fn": "COUNT", "column": "row_id", "name": "entries"},
        ],
    }
    summary = [out("money", "N"), out("known"), out("entries")]
    yield "filter", [nn], [out("row_id"), out("amt", "N")], [(1, 40), (2, 40)]
    yield "aggregate", [agg], summary, [(80, 2, 3)]
    yield "grouped", [dict(agg, groupBy=["amt"])], [out("amt", "N"), *summary], [
        (40, 80, 2, 2),
        (None, None, 0, 1),
    ]
    yield "empty_global", [empty, agg], summary, [(None, 0, 0)]
    yield "empty_grouped", [empty, dict(agg, groupBy=["row_id"])], [out("row_id"), *summary], []
    product = {
        "op": "derive",
        "name": "amount_w",
        "isDimension": False,
        "expr": {"op": "mul", "args": [{"col": "price"}, {"col": "w"}]},
    }
    sums = {
        "op": "aggregate",
        "groupBy": [],
        "metrics": [
            {"fn": "SUM", "column": "amount_w", "name": "weighted"},
            {"fn": "SUM", "column": "w", "name": "weight_sum"},
        ],
    }
    quotient = {
        "op": "derive",
        "name": "price_w",
        "isDimension": False,
        "expr": {
            "opaque": "CASE WHEN [weight_sum] = 0 THEN NULL ELSE [weighted] / [weight_sum] END",
            "dataType": "N",
            "length": 18,
            "decimal": 4,
        },
    }
    yield "weighted", [nn, product, sums, quotient], [
        out("weighted", "N", precision=16, scale=4),
        out("weight_sum", "N"),
        out("price_w", "N", precision=18, scale=4),
    ], [(1900, 10, 190)]
    rel = {"op": "relate", "path": ["lookup"]}
    projection = [out("row_id"), out("rate", source={"role": "lookup", "name": "rate"})]

    def match(role):
        return {
            "op": "eq",
            "args": [{"col": {"role": role, "name": "rate"}}, {"literal": 10, "dataType": "I"}],
        }

    yield "composite", [rel], projection, [(1, 10), (2, 20), (3, None)]
    yield "duplicate_key", [rel], projection, [(1, 10), (1, 30), (2, 20), (3, None)]
    yield "null_keys", [rel], projection, [(1, None), (2, None), (3, None)]
    yield "reuse_and_alias", [rel, rel, dict(rel, **{"as": "selected", "on": match("right")})], [
        *projection,
        out("selected_rate", source={"role": "selected", "name": "rate"}),
    ], [(1, 10, 10), (2, 20, None), (3, None, None)]
    yield "on", [dict(rel, on=match("right"))], projection, [(1, 10), (2, None), (3, None)]
    yield "post", [rel, {"op": "filter", "expr": match("lookup")}], projection, [(1, 10)]

    # Raw result.columns must prove these orders; client-side name alignment
    # would hide the original issue #50 counterexample.
    yield "order_reverse", [], [out("amt", "N"), out("row_id")], [(40, 1), (40, 2), (None, 3)]
    yield "output_alias_swap", [], [out("amt", source="row_id"), out("row_id", "N", source="amt")], [
        (1, 40), (2, 40), (3, None)]
    yield "output_same_source", [], [out("first", "N", source="amt"), out("amt", "N")], [
        (40, 40), (40, 40), (None, None)]
    yield "output_physical_swap", [], [dict(out("row_id"), dbfield="amt"),
                                        dict(out("amt", "N"), dbfield="row_id")], [
        (1, 40), (2, 40), (3, None)]
    yield "order_derive_rename", [
        {"op": "derive", "name": "copy", "expr": {"col": "row_id"}, "isDimension": True},
        {"op": "rename", "column": "copy", "to": "later"},
        {"op": "select", "columns": ["later", "amt"]},
    ], [out("later"), out("amt", "N")], [(1, 40), (2, 40), (3, None)]
    yield "order_after_aggregate", [agg], [out("entries"), out("money", "N"), out("known")], [(3, 80, 2)]
    slot, amount = out("slot", "C"), out("amount", "N")
    yield "order_after_unpivot", [{
        "op": "unpivot", "keep": ["row_id"], "columns": [slot, amount],
        "rows": [[{"literal": "A", "dataType": "C"}, {"col": "amt"}],
                 [{"literal": "B", "dataType": "C"}, {"literal": None, "dataType": "N"}]],
        "emptyGroups": "keep",
    }], [amount, out("row_id"), slot], [
        (40, 1, "A"), (40, 2, "A"), (None, 3, "A"),
        (None, 1, "B"), (None, 2, "B"), (None, 3, "B")]


def sql_matches(name, sql):
    sql = " ".join(sql.lower().split())
    if "pg_catalog.pg_namespace" not in sql:
        return False
    if name in ("aggregate", "empty_global", "grouped", "empty_grouped", "order_after_aggregate"):
        grouped = name in ("grouped", "empty_grouped")
        return ("group by" in sql) == grouped and sql.count("count(") == 2 and "sum(" in sql
    if name.startswith(("order_", "output_")):
        # The exact projection and values are checked from the raw row response.
        return True
    if name == "weighted":
        return "sum(" in sql and "/" in sql and "group by" not in sql
    if name == "filter":
        return "is not null" in sql
    if name == "reuse_and_alias":
        return sql.count("left join") == 2
    if sql.count("left join") != 1:
        return False
    if name in ("on", "post"):
        join, _, where = sql.partition(" where ")
        rate_eq_ten = r"end\)?\s*=\s*'?10'?\)"
        return bool(re.search(rate_eq_ten, join if name == "on" else where))
    return True


def run_case(work, defs, name, steps, fields, expected):
    model = work / ("n7_author_" + name + ".tbl")
    refs = {"rows": "rows.tbl"}
    doc = {
        "authorVersion": 1,
        "sources": refs,
        "from": "rows",
        "properties": {"datasource": "defdw", "extractDataEnabled": False},
        "steps": steps,
        "output": fields,
    }
    if any(s["op"] == "relate" for s in steps):
        refs["rates"] = "rates.tbl"
        doc["catalog"] = {
            "relations": [
                {
                    "name": "lookup",
                    "from": "rows",
                    "to": "rates",
                    "joinType": "LeftJoin",
                    "keys": [
                        {"left": "account_id", "right": "id"},
                        {"left": "revision", "right": "revision"},
                    ],
                }
            ]
        }
    if name == "duplicate_key":
        fs, values = defs["rates"]
        defs = dict(defs, rates=(fs, dict(values, id=(7, 7, 7))))
        doc["catalog"]["relations"][0]["expectedCardinality"] = "many-to-one"
    elif name == "null_keys":
        fs, values = defs["rows"]
        defs = dict(defs, rows=(fs, dict(values, account_id=(None, None, 9))))
    author = work / (name + ".author.json")
    write(author, doc)
    spec = tbl("author", "spec", author, "--model-path", model)
    nodes = []
    for node in spec["nodes"]:
        if node["type"] == "ModelTable":
            role = Path(node["config"]["moduleTablePath"]).stem
            nodes.extend(fixture_nodes(node["key"], *defs[role]))
        else:
            nodes.append(node)
    spec["nodes"] = nodes
    lowered = work / (name + ".spec.json")
    write(lowered, spec)
    write(model, tbl("gen", lowered))
    tbl("check", model)
    item = {"expected": expected}
    for flag in ["--sql", "--rows"]:
        opts = [flag] if flag == "--sql" else [flag, "10"]
        r = subprocess.run(
            [sys.executable, RUN, "preview", model, *opts], capture_output=True, text=True
        )
        if not r.stdout.strip():
            item[flag] = {"exit": r.returncode, "error": "no JSON envelope"}
            continue
        try:
            envelope = decode_json(r.stdout)
        except (ValueError, TypeError):
            item[flag] = {"exit": r.returncode, "error": "invalid JSON envelope"}
            continue
        if not isinstance(envelope, dict) or not isinstance(envelope.get("result"), dict):
            item[flag] = {"exit": r.returncode, "error": "invalid result envelope"}
            continue
        result = envelope["result"]
        if r.returncode or not envelope.get("ok"):
            item[flag] = {
                "exit": r.returncode,
                **{
                    k: result[k]
                    for k in ("errorCode", "causeErrorCode", "causeNode", "httpStatus")
                    if k in result
                },
            }
        elif flag == "--sql":
            if not isinstance(result.get("sql"), str):
                item[flag] = {"exit": r.returncode, "error": "missing SQL text"}
            else:
                item["sql"] = result["sql"]
                item["sql_matches"] = sql_matches(name, result["sql"])
        else:
            item.update(compare_rows(result, fields, expected))
    return item


def compare_rows(result, fields, expected):
    """Keep raw order and values observable, comparing the declared I/N/C contract.

    I/N may use either JSON numeric representation, subject to exact equality and
    integral I values. Python's bool/int equality must never cross that boundary.
    Name alignment is diagnostic only; raw column order remains a passing gate.
    """
    raw_columns = result.get("columns")
    cols = ([f.get("name") if isinstance(f, dict) else None for f in raw_columns]
            if isinstance(raw_columns, list) else [])
    wanted = [f["name"] for f in fields]
    kinds = [f.get("dataType") for f in fields]
    rows = result.get("rows")
    item = {
        "columns": cols,
        "raw_columns": raw_columns,
        "expected_columns": wanted,
        "expected_fields": fields,
        "actual": rows,
        "column_order_matches": cols == wanted,
        "value_types_match": False,
        "values_match_by_name": False,
        "matches": False,
    }
    if (not wanted or any(not isinstance(name, str) for name in cols)
            or len(set(wanted)) != len(wanted) or len(set(cols)) != len(cols)
            or len(cols) != len(wanted) or set(cols) != set(wanted)
            or not isinstance(rows, list)
            or any(not isinstance(row, (list, tuple)) or len(row) != len(cols) for row in rows)
            or any(not isinstance(row, (list, tuple)) or len(row) != len(wanted) for row in expected)):
        return item
    if any(kind not in ("I", "N", "C") for kind in kinds):
        item["value_type_error"] = "unsupported declared output dataType"
        return item

    def value_key(value, kind):
        if value is None:
            return ("null",)
        if kind == "C":
            if type(value) is not str:
                raise ValueError("C requires a JSON string or NULL")
            return ("string", value)
        if type(value) not in (int, float, Decimal):
            raise ValueError("I/N requires a JSON number or NULL, not a boolean or string")
        if isinstance(value, float) and not math.isfinite(value):
            raise ValueError("I/N requires finite numbers")
        number = Decimal(str(value)) if type(value) is float else Decimal(value)
        if not number.is_finite():
            raise ValueError("I/N requires finite numbers")
        if kind == "I" and number != number.to_integral_value():
            raise ValueError("I requires an integral number")
        return ("number", number)

    idx = [cols.index(name) for name in wanted]
    try:
        aligned = [tuple(value_key(row[i], kind) for i, kind in zip(idx, kinds)) for row in rows]
        expected_keys = [tuple(value_key(value, kind) for value, kind in zip(row, kinds))
                         for row in expected]
    except ValueError as error:
        item["value_type_error"] = str(error)
        return item
    item["value_types_match"] = True
    item["values_match_by_name"] = Counter(aligned) == Counter(expected_keys)
    item["matches"] = item["column_order_matches"] and item["values_match_by_name"]
    return item


def validated_cases(registry, expected_names=EXPECTED_CASE_NAMES):
    """Fail closed before any compiler/engine work if the fixed inventory drifts."""
    registry = list(registry)
    if not expected_names or len(set(expected_names)) != len(expected_names):
        raise ValueError("expected case manifest must be nonempty and unique")
    if any(not isinstance(case, (list, tuple)) or len(case) != 4
           or not isinstance(case[0], str) for case in registry):
        raise ValueError("malformed case registry")
    names = [case[0] for case in registry]
    if len(names) != len(set(names)):
        raise ValueError("duplicate case name")
    if set(names) != set(expected_names):
        missing = sorted(set(expected_names) - set(names))
        extra = sorted(set(names) - set(expected_names))
        raise ValueError(f"case manifest mismatch: missing={missing}, unexpected={extra}")
    return registry


def report_passes(report):
    """Every named case must finish both checks; _meta is never a test result."""
    if (not EXPECTED_CASE_NAMES or len(set(EXPECTED_CASE_NAMES)) != len(EXPECTED_CASE_NAMES)
            or set(report) - {"_meta"} != set(EXPECTED_CASE_NAMES)):
        return False
    return all(isinstance(report[name], dict) and report[name].get("status") == "complete"
               and report[name].get("matches") is True
               and report[name].get("sql_matches") is True for name in EXPECTED_CASE_NAMES)


def main():
    global TBLGEN, RUN
    registry = validated_cases(cases())
    if not TBLGEN or not RUN:
        raise SystemExit("Set TBLGEN and SUCCSYNC_RUN to the compiler and configured preview launcher")
    TBLGEN = resolve_binary(TBLGEN)
    RUN = str(Path(RUN).resolve(strict=True))
    cfg = json.loads((ROOT / "package.json").read_text())
    sync = cfg["syncConfig"]
    if sync["currentDevelopment"]["project"] != "DEV":
        raise SystemExit("Run in a DEV workspace")
    (server,) = [s for s in cfg["serverConfigs"] if s["serverName"] == sync["currentServer"]]
    os.environ["SUCCSYNC_SERVER"] = server["serverUrl"]
    os.environ["SUCCSYNC_AUTO_UPDATE"] = "0"
    parent = ROOT / "projects" / cfg["syncConfig"]["currentDevelopment"]["project"] / "data/tables"
    report = {name: {"status": "pending"} for name in EXPECTED_CASE_NAMES}
    report["_meta"] = {
        "schema_version": 2,
        "started_at": datetime.now(timezone.utc).isoformat(),
        "expected_case_names": list(EXPECTED_CASE_NAMES),
        "case_names": [case[0] for case in registry],
        "expected_case_count": len(EXPECTED_CASE_NAMES),
        "runner_source": source_identity([__file__, author_test_support.__file__]),
        "compiler_binary": file_identity(TBLGEN),
        "preview_launcher": file_identity(RUN),
        "value_comparison_policy": VALUE_COMPARISON_POLICY,
        "completed_case_names": [],
        "passed": False,
    }

    def save_report():
        if os.environ.get("N7_REPORT"):
            write(Path(os.environ["N7_REPORT"]), report)

    save_report()
    try:
        with tempfile.TemporaryDirectory(dir=parent, prefix="n7_author_foundation_") as tmp:
            work = Path(tmp)
            defs = sources(work)
            for name, steps, out_fields, expected in registry:
                report[name] = {"status": "running"}
                save_report()
                try:
                    item = run_case(work, defs, name, steps, out_fields, expected)
                    item["status"] = "complete"
                except Exception as error:
                    # Launcher stderr/configuration may contain credentials.
                    # Preserve the failed phase without copying those strings.
                    item = {"status": "error", "error_type": type(error).__name__}
                report[name] = item
                report["_meta"]["completed_case_names"] = [
                    case for case in EXPECTED_CASE_NAMES if report[case].get("status") == "complete"]
                save_report()
                print(name, {k: v for k, v in item.items() if k != "sql"}, flush=True)
    finally:
        report["_meta"]["finished_at"] = datetime.now(timezone.utc).isoformat()
        report["_meta"]["passed"] = report_passes(report)
        save_report()
    return 0 if report_passes(report) else 1


if __name__ == "__main__":
    sys.exit(main())
