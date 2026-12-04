#!/usr/bin/env python3
"""Validate the public author grammar with an independent Draft 7 validator.

Fixtures are complete author documents. Accepted examples are also compiled by
the selected CLI; scope and type errors deliberately remain compiler checks.
No schema-validation logic is reimplemented here.
"""

import copy
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

from jsonschema import Draft7Validator

from author_test_support import ROOT, compiler_command, report_compiler


def field(name, kind="I", **metadata):
    return {"name": name, "dbfield": name, "dataType": kind,
            "isDimension": kind != "N", **metadata}


def document():
    return {"authorVersion": 1, "sources": {"readings": "readings.tbl"},
            "from": "readings", "output": [field("id")]}


def unpivot_document():
    label = field("sensor", "C", length=16)
    quantity = field("quantity", isDimension=False)
    amount = field("amount", "N", length=18, decimal=2)
    value = document()
    value["steps"] = [{
        "op": "unpivot", "keep": ["id"], "columns": [label, quantity, amount],
        "rows": [
            [{"literal": "reading", "dataType": "C"},
             {"cast": {"col": "amount"}, "dataType": "I", "policy": "exact-i32-or-null"},
             {"op": "add", "args": [{"col": "amount"}, {"literal": 1, "dataType": "N"}]}],
            [{"literal": "empty", "dataType": "C"},
             {"literal": None, "dataType": "I"}, {"literal": None, "dataType": "N"}],
        ],
        "emptyGroups": "keep",
    }]
    value["output"] += [label, quantity, amount]
    return value


def replace(value, path, replacement):
    """Make a single fixture mutation, keeping all unrelated structure valid."""
    value = copy.deepcopy(value)
    target = value
    for key in path[:-1]:
        target = target[key]
    target[path[-1]] = replacement
    return value


class AuthorSchema(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        report_compiler()
        cls.command = compiler_command()
        cls.schema = cls.cli_json("author", "schema")
        if cls.schema.get("$schema") != "http://json-schema.org/draft-07/schema#":
            raise AssertionError("author schema must declare its public Draft 7 dialect")
        Draft7Validator.check_schema(cls.schema)
        cls.validator = Draft7Validator(cls.schema)
        cls.temp = tempfile.TemporaryDirectory(prefix="tblgen-schema-")
        cls.addClassCleanup(cls.temp.cleanup)
        cls.work = Path(cls.temp.name)
        cls.models = cls.work / "models"
        cls.authors = cls.work / "authors"
        cls.models.mkdir()
        cls.authors.mkdir()
        shutil.copyfile(ROOT / "examples/trading.relations.json",
                        cls.authors / "trading.relations.json")
        for name, fields in (
            ("orders", "订单号=id:I,门店=store:C:40,金额=amt:N:14.2:m,备注=note:C:120"),
            ("trades", "id:I,buyer_id:I,seller_id:I,revision:I"),
            ("accounts", "id:I,revision:I,name:C:40,region_id:I"),
            ("regions", "id:I,name:C:40"),
            ("readings", "id:I,amount:N:14.2:m"),
        ):
            cls.cli_json("new", "ods", "--table", name, "--source-table", name,
                         "--source-datasource", "db", "--extract", "false",
                         "--fields", fields, "-o", cls.models / (name + ".tbl"))

    @classmethod
    def cli_json(cls, *args):
        result = subprocess.run([*cls.command, *map(str, args)], cwd=ROOT,
                                capture_output=True, text=True, check=False)
        if result.returncode:
            raise AssertionError(f"CLI {args!r} exited {result.returncode}: {result.stderr}")
        return json.loads(result.stdout) if result.stdout else None

    def assert_accepted(self, value, name):
        self.validator.validate(value)
        path = self.authors / (name + ".author.json")
        path.write_text(json.dumps(value, ensure_ascii=False), encoding="utf-8")
        wire = self.cli_json("author", "gen", path, "--model-path",
                             self.models / (name + ".tbl"))
        output = wire["dataFlow"]["nodes"]["default"]
        self.assertEqual(output["type"], "Output")
        self.assertEqual([item["name"] for item in output["fields"]],
                         [item["name"] for item in value["output"]])

    def test_repository_examples_validate_and_compile(self):
        for name in ("orders", "trading"):
            with self.subTest(example=name):
                value = json.loads((ROOT / "examples" / (name + ".author.json")).read_text())
                self.assert_accepted(value, name)
        self.assert_accepted(document(), "minimal")

    def test_inline_catalog_relations_on_and_alias_validate_and_compile(self):
        value = json.loads((ROOT / "examples/trading.author.json").read_text())
        value["catalog"] = json.loads((ROOT / "examples/trading.relations.json").read_text())
        self.assert_accepted(value, "inline-catalog")
        condition = {"op": "eq", "args": [{"col": {"role": "left", "name": "revision"}},
                                             {"col": {"role": "right", "name": "revision"}}]}
        value["catalog"]["relations"][0].update(joinType="InnerJoin", on=condition)
        value["steps"] = [{"op": "relate", "path": ["buyer"], "as": "selected",
                           "on": condition}]
        value["output"] = [dict(field("account", "C", length=40),
                                source={"role": "selected", "name": "name"})]
        self.assert_accepted(value, "relation-on-alias")

    def test_expression_variants_validate_and_compile(self):
        expressions = (
            {"col": {"role": "readings", "name": "id"}},
            {"literal": "sample", "dataType": "C"},
            {"op": "add", "args": [{"col": "amount"}, {"literal": 1, "dataType": "N"}]},
            {"cast": {"col": "amount"}, "dataType": "I", "policy": "exact-i32-or-null"},
            {"opaque": "[id]", "dataType": "I"},
        )
        for index, expression in enumerate(expressions):
            with self.subTest(expression=expression):
                value = document()
                value["steps"] = [{"op": "derive", "name": "derived", "expr": expression,
                                   "isDimension": False, "dbfield": "derived_value", "replace": False}]
                self.assert_accepted(value, f"expression-{index}")

    def test_unpivot_policies_and_grain_evidence_validate_and_compile(self):
        evidence = (
            {"kind": "declared"},
            {"kind": "databaseConstraint", "reference": "readings_pk"},
            {"kind": "dataCheck", "scope": "synthetic fixture", "reference": "check-1", "result": "unique"},
            {"kind": "dataCheck", "scope": "synthetic fixture", "reference": "check-2", "result": "duplicates"},
        )
        for index, item in enumerate(evidence):
            with self.subTest(evidence=item):
                value = unpivot_document()
                if index % 2:
                    value["steps"][0]["emptyGroups"] = {"dropWhenAllNull": ["quantity", "amount"]}
                value["contracts"] = {
                    "sourceGrain": {"columns": ["id"], "evidence": item},
                    "targetGrain": ["id", "sensor"],
                    "metrics": [{"column": "amount", "kind": "additive", "policy": "per reading"}],
                }
                self.assert_accepted(value, f"unpivot-evidence-{index}")

    def test_required_fields_and_closed_top_level(self):
        for key in ("authorVersion", "sources", "from", "output"):
            with self.subTest(missing=key):
                value = document()
                del value[key]
                self.assertFalse(self.validator.is_valid(value))
        for path, invalid in (
            (("extra",), True), (("authorVersion",), 2), (("sources",), {}),
            (("sources", "readings"), 7), (("from",), ""), (("steps",), {}),
            (("properties",), []), (("output",), []), (("output", 0), "id"),
            (("output", 0, "unknown"), True), (("output", 0, "dataType"), "INT"),
            (("output", 0, "isDimension"), "true"), (("output", 0, "length"), "12"),
            (("output", 0, "source"), {"role": "readings"}),
            (("output", 0, "source"), {"role": "readings", "name": "id", "extra": True}),
        ):
            with self.subTest(path=path, invalid=invalid):
                self.assertFalse(self.validator.is_valid(replace(document(), path, invalid)))

    def test_malformed_steps_and_expressions_are_rejected(self):
        invalid_steps = (
            {"op": "unknown"}, {"op": "filter"},
            {"op": "filter", "expr": {"col": "id"}, "where": "id > 0"},
            {"op": "derive", "name": "x", "expr": {"col": "id"}},
            {"op": "derive", "name": "x", "expr": {"col": "id"}, "isDimension": True, "replace": 1},
            {"op": "rename", "column": "id"},
            {"op": "select", "columns": [7]}, {"op": "exclude", "columns": "id"},
            {"op": "aggregate", "groupBy": [], "metrics": []},
            {"op": "aggregate", "groupBy": [], "metrics": [{"fn": "AVG", "column": "id", "name": "n"}]},
            {"op": "aggregate", "groupBy": [], "metrics": [{"fn": "COUNT", "name": "n"}]},
            {"op": "relate", "path": []}, {"op": "relate", "path": ["buyer.region"]},
            {"op": "relate", "path": ["buyer"], "as": "buyer.alias"},
        )
        for step in invalid_steps:
            with self.subTest(step=step):
                value = document()
                value["steps"] = [step]
                self.assertFalse(self.validator.is_valid(value))
        invalid_expressions = (
            True, {}, {"col": {"name": "id"}}, {"col": ""},
            {"literal": True, "dataType": "I"}, {"literal": [], "dataType": "C"},
            {"literal": 1, "dataType": "X"}, {"literal": 1},
            {"op": "divide", "args": []}, {"op": "add", "args": "id"},
            {"cast": {"col": "amount"}, "dataType": "N", "policy": "exact-i32-or-null"},
            {"cast": {"col": "amount"}, "dataType": "I", "policy": "truncate"},
            {"opaque": "[id]"}, {"opaque": "[id]", "dataType": "INT"},
            {"col": "id", "literal": 1, "dataType": "I"},
        )
        for expression in invalid_expressions:
            with self.subTest(expression=expression):
                value = document()
                value["steps"] = [{"op": "derive", "name": "x", "expr": expression,
                                   "isDimension": True}]
                self.assertFalse(self.validator.is_valid(value))
        for path, invalid in (
            (("steps", 0, "emptyGroups"), "drop"),
            (("steps", 0, "emptyGroups"), {"dropWhenAllNull": [7]}),
            (("steps", 0, "rows", 0), {"literal": "row"}),
            (("steps", 0, "columns", 0, "isDimension"), None),
            (("steps", 0, "columns", 0, "source"), "id"),
        ):
            with self.subTest(path=path, invalid=invalid):
                self.assertFalse(self.validator.is_valid(replace(unpivot_document(), path, invalid)))

    def test_malformed_catalog_and_contracts_are_rejected(self):
        value = document()
        value["catalog"] = json.loads((ROOT / "examples/trading.relations.json").read_text())
        value["contracts"] = {
            "sourceGrain": {"columns": ["id"], "evidence": {"kind": "declared"}},
            "targetGrain": ["id"], "metrics": [{"column": "amount", "kind": "additive"}],
        }
        self.validator.validate(value)
        for path, invalid in (
            (("catalog",), {}), (("catalog", "relations"), {}),
            (("catalog", "relations", 0, "name"), "buyer.region"),
            (("catalog", "relations", 0, "joinType"), "OuterJoin"),
            (("catalog", "relations", 0, "keys"), []),
            (("catalog", "relations", 0, "keys", 0), {"left": "id"}),
            (("catalog", "relations", 0, "expectedCardinality"), "unique"),
            (("catalog", "relations", 0, "extra"), True),
            (("contracts", "extra"), True), (("contracts", "targetGrain"), [7]),
            (("contracts", "sourceGrain", "evidence"), {"kind": "databaseConstraint"}),
            (("contracts", "sourceGrain", "evidence"), {"kind": "declared", "scope": "all"}),
            (("contracts", "sourceGrain", "evidence"), {"kind": "dataCheck", "reference": "r", "result": "unique"}),
            (("contracts", "sourceGrain", "evidence"), {"kind": "dataCheck", "scope": "all", "reference": "r", "result": "ok"}),
            (("contracts", "metrics", 0, "kind"), "sum"),
            (("contracts", "metrics", 0, "column"), {}),
        ):
            with self.subTest(path=path, invalid=invalid):
                self.assertFalse(self.validator.is_valid(replace(value, path, invalid)))

    def test_binding_stays_a_compiler_responsibility(self):
        value = document()
        value["output"][0]["source"] = "missing-column"
        self.validator.validate(value)
        path = self.authors / "unknown-column.author.json"
        path.write_text(json.dumps(value), encoding="utf-8")
        result = subprocess.run([*self.command, "author", "gen", str(path), "--model-path",
                                 str(self.models / "unknown-column.tbl")], cwd=ROOT,
                                capture_output=True, text=True, check=False)
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertEqual(result.stdout, "")
        diagnostic = json.loads(result.stderr)
        self.assertEqual(diagnostic["rule"], "author.field.missing")
        self.assertEqual(diagnostic["path"], "/output/0/source")


if __name__ == "__main__":
    unittest.main(verbosity=2)
