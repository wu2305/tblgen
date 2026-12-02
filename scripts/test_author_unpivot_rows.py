#!/usr/bin/env python3
"""Offline unpivot row regression; this is not a SuccBI execution test.

Run from any directory. Set TBLGEN to a built binary to avoid cargo run.
Expected rows are computed from the explicit business mapping below, without
reading the compiler's explain output or generated intermediate operations.
"""

from collections import Counter
import copy
import json
import os
from pathlib import Path
import subprocess
import tempfile

from author_row_oracle import WireRows

ROOT = Path(__file__).resolve().parents[1]


def compile_doc(work, doc, success=True):
    author = work / "mapping.author.json"
    author.write_text(json.dumps(doc, ensure_ascii=False))
    binary = os.environ.get("TBLGEN")
    command = [binary] if binary else ["cargo", "run", "--quiet", "--locked", "--"]
    proc = subprocess.run([*command, "author", "gen", str(author)], cwd=ROOT,
                          capture_output=True, text=True)
    if success:
        assert proc.returncode == 0, proc.stderr
        return json.loads(proc.stdout)
    assert proc.returncode == 1, proc.stderr
    return [json.loads(line) for line in proc.stderr.splitlines()]


def field(name, kind="I", **extra):
    return dict(name=name, dbfield=name, dataType=kind, isDimension=kind != "N", **extra)


def expected_cast(value):
    if value is None or value < -(2 ** 31) or value > 2 ** 31 - 1 or int(value) != value:
        return None
    return int(value)


def main():
    key = field("station")
    reading = field("reading]raw", "N", length=14, decimal=2)
    price = field("price", "N", length=12, decimal=2)
    label = field("sensor", "C", length=16)
    qty = field("quantity")
    amount = field("amount", "N", length=18, decimal=2)
    cast = {"cast": {"col": reading["name"]}, "dataType": "I", "policy": "exact-i32-or-null"}
    cell = lambda value, kind: {"literal": value, "dataType": kind}
    # A deliberately repeated mapping row must survive with its multiplicity.
    maps = [[cell("A", "C"), cast, {"col": "price"}],
            [cell("B", "C"), cell(0, "I"), cell(None, "N")],
            [cell("C", "C"), cell(None, "I"), cell(None, "N")],
            [cell("A", "C"), cast, {"col": "price"}]]
    pivot = dict(op="unpivot", keep=["station"], columns=[label, qty, amount],
                 rows=maps, emptyGroups="keep")
    doc = dict(authorVersion=1, sources={"stations": "stations.tbl"}, **{"from": "stations"},
               steps=[pivot], output=[key, label, qty, amount])
    values = [0, 1, -1, 2 ** 31 - 1, -(2 ** 31), 1.5, 2 ** 31, -(2 ** 31) - 1, None]
    rows = [{"station": i, "reading]raw": v, "price": None if i % 2 else 12.5}
            for i, v in enumerate(values)]
    rows.append(rows[0].copy())
    source = {"dimensions": [key], "measures": [reading, price]}
    summary = {}
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        path = work / "stations.tbl"
        path.write_text(json.dumps(source))
        for policy in ("keep", {"dropWhenAllNull": ["quantity", "amount"]}):
            doc["steps"][0]["emptyGroups"] = policy
            wire = compile_doc(work, doc)
            expected = []
            for row in rows:
                item = (row["station"], "A", expected_cast(row["reading]raw"]), row["price"])
                candidates = [item, (row["station"], "B", 0, None),
                              (row["station"], "C", None, None), item]
                expected.extend(r for r in candidates if policy == "keep" or r[2:] != (None, None))
            oracle = WireRows(wire, {"stations": ([key, reading, price], rows)})
            columns, actual = oracle.result()
            oracle.close()
            assert columns == ["station", "sensor", "quantity", "amount"]
            assert Counter(actual) == Counter(expected), (actual, expected)
            summary["keep" if policy == "keep" else "drop_all_null"] = len(actual)
        bad = copy.deepcopy(source)
        bad["measures"][0].update(dataType="C", length=30)
        del bad["measures"][0]["decimal"]
        path.write_text(json.dumps(bad))
        errors = compile_doc(work, doc, success=False)
        assert any(e["path"].startswith("/steps/0/rows/0/1") for e in errors), errors
    print("SQLite unpivot reference passed: " + json.dumps(summary)
          + "; duplicate rows/mappings, zero, NULL, i32 bounds, fractions and text schema rejection")


if __name__ == "__main__":
    main()
