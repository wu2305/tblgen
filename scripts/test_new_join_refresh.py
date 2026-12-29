"""Bounded Join refresh replay: branch bindings and row expectations are independent.

Covers generated two-input equality joins with keepRepeatFields, not the BI runtime.
"""
import json
import os
from pathlib import Path
import re
import sqlite3
import subprocess
import tempfile
import unittest

from author_output_refresh_oracle import Table, saved_overrides, select
from author_test_support import resolve_binary


class NewJoinRefresh(unittest.TestCase):
    def test_full_projection_and_duplicate_right_preserve_bag_after_two_refreshes(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            db = sqlite3.connect(":memory:")
            self.addCleanup(db.close)
            for role, measure, entries in (("l", "actual", [("A", 80), ("B", 20)]),
                                           ("r", "budget", [("A", 100), ("C", 50), ("D", 60)])):
                (path / (role + ".tbl")).write_text(json.dumps({
                    "dimensions": [{"name": "code", "dataType": "C", "dbfield": "CODE", "length": 5}],
                    "measures": [{"name": measure, "dataType": "N", "dbfield": measure.upper(), "length": 18, "decimal": 2}],
                }))
                db.execute(f"CREATE TABLE {role} (code TEXT, {measure} INTEGER)")
                db.executemany(f"INSERT INTO {role} VALUES (?, ?)", entries)
            def build(kind, fields, expected, suffix):
                dest = path / (suffix + ".tbl")
                args = [resolve_binary(os.environ.get("TBLGEN")), "new", "dsl", "--table", "summary",
                        "--extract", "false", "--input", "l=l.tbl", "--input", "r=r.tbl",
                        "--join-on", "l.code=r.code", "--join-type", kind, "-o", str(dest)]
                if fields:
                    args.extend(["--fields", fields])
                subprocess.run(args, cwd=tmp, check=True, capture_output=True)
                nodes = json.loads(dest.read_text())["dataFlow"]["nodes"]
                join, projection, output = [next(n for n in nodes.values() if n["type"] == k)
                                            for k in ("Join", "Select", "Output")]
                condition, = join["joinConditions"]
                clause, = condition["clauses"]
                def sql_ref(expr):
                    m = re.fullmatch(r"\[(l|r)\]\.\[(code)\]", expr)
                    self.assertIsNotNone(m)
                    return ".".join(m.groups())
                self.assertEqual(clause["operator"], "=")
                op = {"LeftJoin": "LEFT", "FullJoin": "FULL", "InnerJoin": "INNER"}[condition["joinType"]]
                self.assertTrue(join["keepRepeatFields"])
                operands = [(nodes[k]["alias"], f["name"]) for k in join["inputNodes"]
                            for f in nodes[k]["fields"]]
                sql = ("SELECT " + ",".join(".".join(o) for o in operands) +
                       f" FROM l {op} JOIN r ON " + sql_ref(clause["leftExp"]) + "=" + sql_ref(clause["rightExp"]))
                rows = tuple(db.execute(sql))
                fields_cache = join["fields"]
                for _ in range(2):
                    # Rebuild candidates from inputs, NOT from the cache. Saved
                    # bindings can rename a candidate, but cannot suppress it.
                    saved = {(f["inputNode"], f["inputField"]): f["name"] for f in fields_cache}
                    used, ordered, fields_cache = set(), [], []
                    for role, source in operands:
                        column = saved.get((role, source), source)
                        n = 0
                        while column.upper() in used:
                            n += 1
                            column = f"{source}({n})"
                        used.add(column.upper())
                        ordered.append(column)
                        fields_cache.append(dict(name=column, inputField=source, inputNode=role))
                    table = Table(tuple(ordered), rows)
                    for stage in [projection, output]:
                        table = saved_overrides(select(table, stage.get("steps", [])), stage["fields"])
                    self.assertEqual(table.columns, expected[0])
                    self.assertCountEqual(table.rows, expected[1])
                return len(rows)
            # The two right-only groups keep separate rows but a null *left*
            # key. Exposing a unified grouping key requires an explicit COALESCE.
            build("FullJoin", "r.budget,l.code,l.actual",
                  (("budget", "code", "actual"), [(100, "A", 80), (None, "B", 20),
                                                    (50, None, None), (60, None, None)]), "full")
            # Multiple matching rows are still multiple rows with no RHS output.
            db.execute("INSERT INTO r VALUES ('A', 101)")
            for op, exp in [("LeftJoin", [("A", 80), ("A", 80), ("B", 20)]),
                            ("InnerJoin", [("A", 80), ("A", 80)])]:
                build(op, None, (("code", "actual"), exp), op)


if __name__ == "__main__":
    unittest.main()
