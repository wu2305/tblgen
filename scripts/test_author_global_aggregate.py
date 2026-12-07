#!/usr/bin/env python3
"""Real author CLI global-aggregate regressions on independent synthetic data.

Small integer/string cases have hand-written SQL and explicit expected results.
SQLite is a row reference, not evidence of SuccBI decimal precision or live
designer saves. The bounded refresh oracle must refuse filters and joins it
cannot execute, rather than report those paths as refresh acceptance.
Agg and Output local-intent assertions are a separate emitted-metadata contract: the
mathematical saved_overrides oracle does not replay designer modifiedInfo edits.
"""

import copy
from contextlib import closing
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import unittest

from author_output_refresh_oracle import (
    RefreshMismatch, Table, UnsupportedRefresh, check_output, global_control, refresh,
)
from author_row_oracle import WireRows, ident
from author_test_support import ROOT, decode_json, encode_json, report_compiler, resolve_binary


if sys.flags.optimize:
    raise SystemExit("Global aggregate gate requires assertions; remove -O/PYTHONOPTIMIZE")


def integer(name, measure=False):
    return {"name": name, "dbfield": name, "dataType": "I", "isDimension": not measure}


def count_output(name, source=None):
    return {"name": name, "source": source or name, "dbfield": "out_" + name,
            "dataType": "I", "length": 19, "decimal": 0, "isDimension": False}


def sum_output(name, source=None):
    return {**count_output(name, source), "dataType": "N"}


def global_step(metrics):
    return {"op": "aggregate", "groupBy": [], "metrics": metrics}


def metric(function, column, name):
    return {"fn": function, "column": column, "name": name}


FIELDS = [integer("id"), integer("amount", measure=True),
          {"name": "text", "dbfield": "text", "dataType": "C", "length": 32, "isDimension": True},
          integer("author_s1_operand0"), integer("author_s2_global")]
DATA = [(1, 2, None, 101, 201), (2, 3, "", 102, 202),
        (3, None, "x", 103, 203), (4, 0, "x", 104, 204),
        (5, None, "x", 105, 205)]
MULTI = [metric("SUM", "amount", "total"), metric("COUNT", "amount", "present"),
         metric("COUNT", "amount", "again")]
MULTI_OUTPUT = [sum_output("total"), count_output("present"), count_output("again")]


def source_table(fields, rows):
    return Table(tuple(field["name"] for field in fields), tuple(map(tuple, rows)))


def sqlite_reference(inputs, sql):
    with closing(sqlite3.connect(":memory:")) as database:
        for table_name, table in inputs.items():
            database.execute(f"CREATE TABLE {ident(table_name)} "
                             f"({', '.join(map(ident, table.columns))})")
            database.executemany(f"INSERT INTO {ident(table_name)} VALUES "
                                 f"({', '.join('?' for _ in table.columns)})", table.rows)
        result = database.execute(sql)
        return Table(tuple(column[0] for column in result.description), tuple(result.fetchall()))


class GlobalAggregate(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.binary = resolve_binary(os.environ.get("TBLGEN"))
        os.environ["TBLGEN"] = cls.binary
        report_compiler()
        temporary = tempfile.TemporaryDirectory(prefix="tblgen-global-aggregate-")
        cls.addClassCleanup(temporary.cleanup)
        cls.work = Path(temporary.name)
        cls.write_source("rows", FIELDS)
        cls.write_source("left_rows", [integer("id")])
        cls.write_source("right_rows", [integer("id"), FIELDS[2]])

    @classmethod
    def write_source(cls, role, fields):
        path = cls.work / (role + ".tbl")
        path.write_text(encode_json({"properties": {"extractDataEnabled": False},
            "dimensions": [f for f in fields if f["isDimension"]],
            "measures": [f for f in fields if not f["isDimension"]]}), encoding="utf-8")

    @classmethod
    def cli(cls, *args):
        result = subprocess.run([cls.binary, *map(str, args)], cwd=ROOT,
                                capture_output=True, text=True, check=False)
        if result.returncode:
            raise AssertionError(f"compiler command {args!r} failed: {result.stderr}")
        return decode_json(result.stdout)

    def document(self, steps=None, outputs=None):
        return {"authorVersion": 1, "sources": {"rows": "rows.tbl"}, "from": "rows",
                "steps": copy.deepcopy(steps if steps is not None else [global_step(MULTI)]),
                "output": copy.deepcopy(outputs if outputs is not None else MULTI_OUTPUT)}

    def compile(self, doc, name):
        author, output = self.work / (name + ".author.json"), self.work / (name + ".tbl")
        author.write_text(encode_json(doc), encoding="utf-8")
        wire = self.cli("author", "gen", author, "--model-path", output)
        output.write_text(encode_json(wire), encoding="utf-8")
        report = self.cli("check", output)
        self.assertEqual(len(report["files"]), 1)
        self.assertEqual(report["files"][0]["errors"], [])
        self.assertEqual(report["files"][0]["warnings"], [])
        self.require_local_output_intent(doc, wire)
        nodes = wire["dataFlow"]["nodes"]
        self.assertFalse(any(node["type"] == "Sql" for node in nodes.values()))
        for key, node in nodes.items():
            if node["type"] != "Agg":
                continue
            control = global_control(node)
            cleanup, = [n for n in nodes.values() if n.get("inputNodes") == [key]]
            self.assertEqual(cleanup["steps"],
                             [{"type": "RemoveField", "fields": [control["name"]]}])
            self.assertNotIn(control["name"].upper(),
                             {f["name"].upper() for f in nodes[node["inputNodes"][0]]["fields"]})
            for field in node["fields"][1:]:
                if field["aggType"] == "COUNT":
                    self.assertEqual((field["dataType"], field["length"], field["decimal"]),
                                     ("I", 19, 0))
                    self.assertIs(type(field["length"]), int)
                    self.assertIs(type(field["decimal"]), int)
                    self.assertIs(field["isDimension"], False)
        return wire, output

    def require_local_output_intent(self, doc, wire):
        """Check public metadata and local edits, without simulating a designer."""
        output = wire["dataFlow"]["nodes"]["default"]
        contract = doc["output"]
        arrays = [("Output.fields", output["fields"], contract)]
        for container, label in ((output, "Output"), (wire, "top")):
            for array, role in (("dimensions", True), ("measures", False)):
                arrays.append((label + "." + array, container.get(array, []),
                               [f for f in contract if f["isDimension"] is role]))
        for label, fields, expected_fields in arrays:
            self.assertEqual([f["name"] for f in fields], [f["name"] for f in expected_fields], label)
            for field, expected in zip(fields, expected_fields):
                expected_edits = {key: expected[key] for key in
                                  ("name", "dataType", "length", "decimal", "isDimension")
                                  if key in expected}
                expected_edits["hidden"] = False
                self.require_local_edits(field, expected_edits, label)
                self.assertEqual(field["dbfield"], expected["dbfield"], label)

    def require_local_edits(self, field, expected, label):
        edits = field.get("modifiedInfo")
        self.assertIsInstance(edits, dict, f"{label}: missing modifiedInfo")
        self.assertEqual(set(edits), set(expected), label)
        for key, value in expected.items():
            for actual, path in ((edits, f"{label}.modifiedInfo"), (field, label)):
                self.assertIs(type(actual.get(key)), type(value), f"{path}.{key}")
                self.assertEqual(actual[key], value, f"{path}.{key}")

    def test_global_count_and_decimal_sum_keep_local_intent_in_fields_and_measures(self):
        price = {"name": "price", "dbfield": "price", "dataType": "N", "length": 16,
                 "decimal": 3, "isDimension": False}
        self.write_source("prices", [FIELDS[2], price])
        doc = self.document([global_step([metric("COUNT", "text", "present"),
                                          metric("SUM", "price", "total")])],
                            [count_output("present"), {**sum_output("total"), "length": 16, "decimal": 3}])
        doc["sources"]["rows"] = "prices.tbl"
        wire, _ = self.compile(doc, "global_metric_intent")
        agg, = [node for node in wire["dataFlow"]["nodes"].values() if node["type"] == "Agg"]
        # Expectations come from the authored metric functions and source precision.
        contracts = [
            {"name": "present", "aggType": "COUNT", "hidden": False, "dataType": "I",
             "length": 19, "decimal": 0, "isDimension": False},
            {"name": "total", "aggType": "SUM", "hidden": False, "dataType": "N",
             "length": 16, "decimal": 3, "isDimension": False},
        ]
        for label, fields in (("Agg.fields", agg["fields"][1:]), ("Agg.measures", agg["measures"])):
            self.assertEqual([f["name"] for f in fields], [c["name"] for c in contracts], label)
            for field, expected in zip(fields, contracts):
                self.require_local_edits(field, expected, label)
            for field_index, key, value in ((0, "aggType", "SUM"), (1, "decimal", None),
                                            (1, "hidden", 0)):
                with self.subTest(array=label, key=key):
                    field = copy.deepcopy(fields[field_index])
                    if value is None:
                        del field["modifiedInfo"][key]
                    else:
                        field["modifiedInfo"][key] = value
                    with self.assertRaises(AssertionError):
                        self.require_local_edits(field, contracts[field_index], label)

    def wire_result(self, wire, inputs):
        rows = {role: ([{"name": name} for name in table.columns],
                       [dict(zip(table.columns, row)) for row in table.rows])
                for role, table in inputs.items()}
        with closing(WireRows(wire, rows)) as oracle:
            columns, values = oracle.result()
        return Table(tuple(columns), tuple(values))

    def accepted(self, doc, wire, inputs, expected, sql, refresh_supported=True):
        columns = tuple(field["name"] for field in doc["output"])
        reference = sqlite_reference(inputs, sql)
        self.assertEqual(reference, Table(columns, tuple(expected)))
        actual = self.wire_result(wire, inputs)
        check_output(actual, doc["output"], expected)
        if refresh_supported:
            check_output(refresh(wire, inputs), doc["output"], expected)
        else:
            with self.assertRaises(UnsupportedRefresh):
                refresh(wire, inputs)

    def test_character_count_preserves_null_empty_string_and_duplicate_semantics(self):
        doc = self.document([global_step([metric("COUNT", "text", "nonnull"),
                                         metric("COUNT", "amount", "amount_present"),
                                         metric("COUNT", "id", "row_count")])],
                            [count_output("nonnull"), count_output("amount_present"),
                             count_output("row_count")])
        wire, _ = self.compile(doc, "character_count")
        self.accepted(doc, wire, {"rows": source_table(FIELDS, DATA)}, [(4, 3, 5)],
                      "SELECT COUNT(text) AS nonnull, COUNT(amount) AS amount_present, "
                      "COUNT(id) AS row_count FROM rows")

    def test_independent_multi_metrics_empty_and_all_null_inputs(self):
        doc = self.document()
        wire, _ = self.compile(doc, "multi")
        agg, = [node for node in wire["dataFlow"]["nodes"].values() if node["type"] == "Agg"]
        self.assertEqual(len({f["inputField"] for f in agg["fields"][1:]}), 3)
        for label, values, expected in (
            ("mixed", DATA, [(5, 3, 3)]),
            ("empty", [], [(None, 0, 0)]),
            ("all_null", [(1, None, None, 1, 1), (2, None, None, 2, 2)], [(None, 0, 0)]),
        ):
            with self.subTest(case=label):
                self.accepted(doc, wire, {"rows": source_table(FIELDS, values)}, expected,
                              "SELECT SUM(amount) AS total, COUNT(amount) AS present, "
                              "COUNT(amount) AS again FROM rows")

    def test_filter_consumes_the_empty_global_result_and_repeated_global_counts_it(self):
        condition = lambda operation, column, value: {"op": operation, "args": [
            {"col": column}, {"literal": value, "dataType": "I"}]}
        filtered = self.document([
            {"op": "filter", "expr": condition("gt", "amount", 100)},
            global_step([metric("COUNT", "text", "counted")]),
            {"op": "filter", "expr": condition("eq", "counted", 0)},
        ], [count_output("counted")])
        wire, _ = self.compile(filtered, "filtered")
        self.accepted(filtered, wire, {"rows": source_table(FIELDS, DATA)}, [(0,)],
                      "SELECT counted FROM (SELECT COUNT(text) AS counted FROM rows "
                      "WHERE amount > 100) WHERE counted = 0", refresh_supported=False)
        repeated = self.document([
            global_step([metric("COUNT", "text", "counted")]),
            global_step([metric("COUNT", "counted", "result_rows")]),
        ], [count_output("result_rows")])
        wire, _ = self.compile(repeated, "repeated")
        for values in (DATA, []):
            with self.subTest(empty=not values):
                self.accepted(repeated, wire, {"rows": source_table(FIELDS, values)}, [(1,)],
                              "SELECT COUNT(counted) AS result_rows FROM "
                              "(SELECT COUNT(text) AS counted FROM rows)")

    def test_left_join_counts_only_non_null_right_values_with_join_multiplicity(self):
        doc = {"authorVersion": 1,
               "sources": {"left_rows": "left_rows.tbl", "right_rows": "right_rows.tbl"},
               "from": "left_rows", "catalog": {"relations": [
                   {"name": "right_rows", "from": "left_rows", "to": "right_rows",
                    "joinType": "LeftJoin", "keys": [{"left": "id", "right": "id"}]}]},
               "steps": [{"op": "relate", "path": ["right_rows"]}, global_step([
                   metric("COUNT", {"role": "right_rows", "name": "text"}, "matched"),
                   metric("COUNT", {"role": "left_rows", "name": "id"}, "joined_rows")])],
               "output": [count_output("matched"), count_output("joined_rows")]}
        wire, _ = self.compile(doc, "left_join")
        inputs = {"left_rows": Table(("id",), ((1,), (2,), (3,), (4,))),
                  "right_rows": Table(("id", "text"), ((1, "x"), (1, "x"), (2, None), (2, ""), (9, "z")))}
        self.accepted(doc, wire, inputs, [(3, 6)],
                      "SELECT COUNT(right_rows.text) AS matched, COUNT(left_rows.id) AS joined_rows "
                      "FROM left_rows LEFT JOIN right_rows ON left_rows.id = right_rows.id",
                      refresh_supported=False)

    def test_output_order_subsets_aliases_and_target_name_collision(self):
        for label, outputs, expected, sql in (
            ("reverse", [count_output("again"), count_output("present"), sum_output("total")],
             [(3, 3, 5)], "SELECT COUNT(amount) AS again, COUNT(amount) AS present, SUM(amount) AS total FROM rows"),
            ("subset", [sum_output("total")], [(5,)], "SELECT SUM(amount) AS total FROM rows"),
            ("aliases", [sum_output("first", "total"), sum_output("present", "total"),
                         count_output("total", "present")], [(5, 5, 3)],
             "SELECT SUM(amount) AS first, SUM(amount) AS present, COUNT(amount) AS total FROM rows"),
        ):
            with self.subTest(case=label):
                doc = self.document(outputs=outputs)
                wire, _ = self.compile(doc, "output_" + label)
                self.accepted(doc, wire, {"rows": source_table(FIELDS, DATA)}, expected, sql)

    def test_internal_operand_and_control_names_avoid_source_and_metric_collisions(self):
        colliding_fields = [*FIELDS, integer("author_s1_global"), integer("AUTHOR_S1_GLOBAL_")]
        self.write_source("colliding", colliding_fields)
        public_name = "author_s1_global__"
        doc = self.document([global_step([metric("COUNT", "text", public_name)])],
                            [count_output(public_name)])
        doc["sources"]["rows"] = "colliding.tbl"
        wire, _ = self.compile(doc, "collisions")
        agg, = [n for n in wire["dataFlow"]["nodes"].values() if n["type"] == "Agg"]
        source_names = {f["name"].upper() for f in colliding_fields}
        self.assertTrue(agg["fields"][0]["name"].startswith("author_s1_global"))
        self.assertNotIn(agg["fields"][0]["name"].upper(), source_names | {public_name.upper()})
        self.assertNotIn(agg["fields"][1]["inputField"].upper(), source_names)
        data = [(*row, 301, 401) for row in DATA]
        self.accepted(doc, wire, {"colliding": source_table(colliding_fields, data)}, [(4,)],
                      "SELECT COUNT(text) AS author_s1_global__ FROM colliding")

    def test_output_local_intent_pins_rename_widening_and_role_separately_from_row_math(self):
        renamed = {**sum_output("renamed_total", "total"), "length": 22, "decimal": 2,
                   "isDimension": True}
        doc = self.document(outputs=[renamed, count_output("renamed_count", "present")])
        wire, _ = self.compile(doc, "local_output_intent")
        inputs = {"rows": source_table(FIELDS, DATA)}
        self.accepted(doc, wire, inputs, [(5, 3)],
                      "SELECT SUM(amount) AS renamed_total, COUNT(amount) AS renamed_count FROM rows")
        for mutation in ("missing_map", "missing_name", "length", "decimal", "role", "hidden", "scalar"):
            with self.subTest(mutation=mutation):
                mutant = copy.deepcopy(wire)
                field = mutant["dataFlow"]["nodes"]["default"]["fields"][0]
                if mutation == "missing_map":
                    del field["modifiedInfo"]
                elif mutation == "missing_name":
                    del field["modifiedInfo"]["name"]
                else:
                    key, value = {"length": ("length", 19), "decimal": ("decimal", 0),
                                  "role": ("isDimension", False), "hidden": ("hidden", True),
                                  "scalar": ("decimal", "2")}[mutation]
                    field["modifiedInfo"][key] = value
                # This oracle uses saved field.name and does not replay local
                # edits. Correct math must not count as proving refresh intent.
                check_output(refresh(mutant, inputs), doc["output"], [(5, 3)])
                with self.assertRaises(AssertionError):
                    self.require_local_output_intent(doc, mutant)
        for location in ("Output.dimensions", "Output.measures", "top.dimensions", "top.measures"):
            with self.subTest(missing_local_intent=location):
                mutant = copy.deepcopy(wire)
                container, array = location.split(".")
                target = mutant["dataFlow"]["nodes"]["default"] if container == "Output" else mutant
                del target[array][0]["modifiedInfo"]
                check_output(refresh(mutant, inputs), doc["output"], [(5, 3)])
                with self.assertRaises(AssertionError):
                    self.require_local_output_intent(doc, mutant)

    def test_typed_decompile_generate_roundtrip_retains_global_behavior(self):
        doc = self.document()
        wire, path = self.compile(doc, "roundtrip")
        recovered = self.cli("decompile", path)
        self.assertIn("nodes", recovered)
        self.assertTrue(all("rawNode" not in node for node in recovered["nodes"]))
        recovered_path = self.work / "roundtrip.spec.json"
        recovered_path.write_text(encode_json(recovered), encoding="utf-8")
        regenerated = self.cli("gen", recovered_path)
        self.assertEqual(regenerated, wire)
        self.accepted(doc, regenerated, {"rows": source_table(FIELDS, [])}, [(None, 0, 0)],
                      "SELECT SUM(amount) AS total, COUNT(amount) AS present, COUNT(amount) AS again FROM rows")

    def test_invalid_control_and_missing_cleanup_cannot_pass_the_oracles(self):
        doc = self.document()
        wire, _ = self.compile(doc, "negative_controls")
        inputs = {"rows": source_table(FIELDS, DATA)}
        for mutation in ("flag", "binding", "missing_control", "missing_cleanup"):
            with self.subTest(mutation=mutation):
                mutant = copy.deepcopy(wire)
                nodes = mutant["dataFlow"]["nodes"]
                agg_key, = [key for key, node in nodes.items() if node["type"] == "Agg"]
                agg = nodes[agg_key]
                if mutation == "flag":
                    agg["fields"][0]["isAggFun"] = False
                elif mutation == "binding":
                    agg["fields"][0]["inputField"] = agg["fields"][1]["inputField"]
                elif mutation == "missing_control":
                    del agg["fields"][0]
                else:
                    cleanup, = [node for node in nodes.values() if node.get("inputNodes") == [agg_key]]
                    cleanup["steps"] = []
                with self.assertRaises(AssertionError):
                    self.wire_result(mutant, inputs)
                if mutation == "missing_cleanup":
                    with self.assertRaises(RefreshMismatch):
                        check_output(refresh(mutant, inputs), doc["output"], [(5, 3, 3)])
                else:
                    with self.assertRaises(UnsupportedRefresh):
                        refresh(mutant, inputs)


if __name__ == "__main__":
    unittest.main()
