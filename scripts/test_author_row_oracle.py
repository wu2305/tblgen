"""Hand-written counterexamples for the limited, stepwise SQLite row oracle.

These fixtures do not prove SuccBI precision or the engine's physical order.
"""
from collections import Counter
import copy
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from author_row_oracle import WireRows
from author_test_support import ROOT, compiler_command
from test_author_rows import cli, rows


def filter_step(predicate):
    return {"type": "Filter", "fields": ["x"], "filter": predicate}


def add_step(name, expr):
    return {"type": "AddField", "fields": [name], "addField": {"name": name, "exp": expr}}


def rename_step(old, new):
    return {"type": "Refactor", "fields": [old], "refactor": {"rename": new}}


def wire(steps, output=("x",)):
    return {"dataFlow": {"nodes": {
        "source": {"type": "ModelTable", "moduleTablePath": "source.tbl",
                   "fields": [{"name": "x"}]},
        "select": {"type": "Select", "inputNodes": ["source"], "steps": steps,
                   "fields": [{"name": name} for name in output]},
        "default": {"type": "Output", "inputNodes": ["select"],
                    "fields": [{"name": name, "inputField": name} for name in output]},
    }}}


class MaterializedRows(unittest.TestCase):
    inputs = {"source": ([{"name": "x"}],
                         [{"x": value} for value in (None, 0, 1, 2, 2, 3)])}

    def test_every_filter_is_applied(self):
        positive = wire([filter_step("[x] > 0")])
        self.assertEqual(rows(positive, self.inputs), Counter([(1,), (2,), (2,), (3,)]))
        negative = copy.deepcopy(positive)
        negative["dataFlow"]["nodes"]["select"]["steps"].insert(0, filter_step("0=1"))
        self.assertEqual(rows(negative, self.inputs), Counter())

    def test_filters_observe_values_before_and_after_replacement(self):
        value = wire([
            filter_step("[x] > 1"),
            add_step("replacement", "[x] + 10"),
            {"type": "RemoveField", "fields": ["x"]},
            rename_step("replacement", "x"),
            filter_step("[x] < 13"),
        ])
        # The two original x=2 rows survive as x=12. Combining the predicates
        # at either end of the Select cannot reproduce this sequence.
        self.assertEqual(rows(value, self.inputs), Counter([(12,), (12,)]))

    def test_filter_then_rename_then_reuse_old_name(self):
        value = wire([
            filter_step("[x] >= 1"),
            rename_step("x", "original"),
            add_step("x", "0"),
            filter_step("[original] > [x]"),
        ], ("original", "x"))
        self.assertEqual(rows(value, self.inputs), Counter([(1, 0), (2, 0), (2, 0), (3, 0)]))

    def test_derived_fields_are_available_to_later_adds_and_filters(self):
        value = wire([
            add_step("twice", "[x] * 2"),
            filter_step("[twice] >= 4"),
            add_step("delta", "[twice] - [x]"),
            filter_step("[delta] = 2"),
        ], ("delta", "twice"))
        self.assertEqual(rows(value, self.inputs), Counter([(2, 4), (2, 4)]))

    def test_null_filter_is_evaluated_before_null_replacement(self):
        value = wire([
            filter_step("[x] IS NULL"),
            add_step("replacement", "COALESCE([x], 0)"),
            {"type": "RemoveField", "fields": ["x"]},
            rename_step("replacement", "x"),
            filter_step("[x] = 0"),
        ])
        self.assertEqual(rows(value, self.inputs), Counter([(0,)]))

    def test_unknown_steps_nodes_and_refactors_fail_explicitly(self):
        bad = [wire([{"type": "Unsupported"}]),
               wire([{"type": "Refactor", "fields": ["x"],
                      "refactor": {"rename": "renamed", "cast": "I"}}])]
        unknown_node = wire([])
        unknown_node["dataFlow"]["nodes"]["select"]["type"] = "Unsupported"
        bad.append(unknown_node)
        for value in bad:
            with self.subTest(value=value):
                oracle = WireRows(value, self.inputs)
                try:
                    with self.assertRaises(AssertionError):
                        oracle.result()
                finally:
                    oracle.close()


class CompilerSelection(unittest.TestCase):
    def test_explicit_binary_is_used_by_the_rows_and_relations_cli(self):
        with tempfile.TemporaryDirectory() as tmp:
            binary = Path(tmp) / "compiler with spaces"
            binary.write_text("#!/bin/sh\nprintf '%s\\n' '{\"selected\":true}'\n")
            binary.chmod(0o755)
            with patch.dict(os.environ, {"TBLGEN": str(binary)}):
                self.assertEqual(compiler_command(), [str(binary.resolve())])
                self.assertEqual(cli("--version"), {"selected": True})

    def test_invalid_override_does_not_fall_back(self):
        with tempfile.TemporaryDirectory() as tmp:
            for value in ("", str(Path(tmp) / "missing"), tmp):
                with self.subTest(value=value), patch.dict(os.environ, {"TBLGEN": value}):
                    with self.assertRaises((ValueError, FileNotFoundError)):
                        compiler_command()
        with patch.dict(os.environ, {"TBLGEN": "./missing-compiler"}), \
                patch("author_test_support.shutil.which") as search_path:
            with self.assertRaises(FileNotFoundError):
                compiler_command()
            search_path.assert_not_called()

    def test_unset_override_uses_this_checkout(self):
        with patch.dict(os.environ, {}, clear=True):
            command = compiler_command()
        self.assertEqual(command[:4], ["cargo", "run", "--quiet", "--locked"])
        self.assertEqual(command[4:], ["--manifest-path", str(ROOT / "Cargo.toml"), "--"])


class AggregateGroupingRows(unittest.TestCase):
    inputs = {"source": ([{"name": "straße"}, {"name": "amount"}],
                         [{"straße": "g", "amount": 2}, {"straße": "g", "amount": 3}])}

    def aggregate_wire(self, groups, global_count=False):
        source_fields = [{"name": "straße"}, {"name": "amount"}]
        fields = ([{"name": "total", "inputField": "amount", "aggType": "SUM"},
                   {"name": "count", "inputField": "amount", "aggType": "COUNT"}]
                  if global_count else
                  [{"name": "straße", "inputField": "straße"},
                   {"name": "total", "inputField": "amount", "aggType": "SUM"}])
        nodes = {
            "source": {"type": "ModelTable", "moduleTablePath": "source.tbl", "fields": source_fields},
            "agg": {"type": "Agg", "inputNodes": ["source"], "fields": fields, "groupFields": groups},
            "default": {"type": "Output", "inputNodes": ["agg"],
                        "fields": [{"name": f["name"], "inputField": f["name"]} for f in fields]},
        }
        if global_count:
            marker = {"name": "marker", "dataType": "I", "isDimension": True, "exp": "1"}
            nodes["copies"] = {"type": "Select", "inputNodes": ["source"],
                               "steps": [{"type": "AddField", "fields": ["marker"], "addField": marker}],
                               "fields": [*source_fields, {"name": "marker", "inputField": "marker"}]}
            nodes["agg"]["inputNodes"] = ["copies"]
        return {"dataFlow": {"nodes": nodes}}

    def result(self, value):
        oracle = WireRows(value, self.inputs)
        try:
            return oracle.result()
        finally:
            oracle.close()

    def test_group_references_use_unicode_name_folding_and_preserve_output_names(self):
        for reference in ("straße", "STRASSE"):
            with self.subTest(reference=reference):
                self.assertEqual(self.result(self.aggregate_wire([reference])),
                                 (["straße", "total"], [("g", 5)]))

    def test_unknown_duplicate_or_partly_unprojected_groups_are_rejected(self):
        for groups in ([], ["missing"], ["STRASSE", "missing"], ["straße", "STRASSE"],
                       ["[source].[straße]"]):
            with self.subTest(groups=groups), self.assertRaises(AssertionError):
                self.result(self.aggregate_wire(groups))
        duplicate = self.aggregate_wire(["STRASSE"])
        duplicate["dataFlow"]["nodes"]["agg"]["fields"][1]["name"] = "STRASSE"
        with self.assertRaises(AssertionError):
            self.result(duplicate)

    def test_unprojected_group_requires_a_proven_constant_marker(self):
        for marker in ("marker", "MARKER"):
            self.assertEqual(self.result(self.aggregate_wire([marker], global_count=True)),
                             (["total", "count"], [(5, 2)]))
        cleanup = self.aggregate_wire(["MARKER"], global_count=True)
        parent = cleanup["dataFlow"]["nodes"]["copies"]
        parent["steps"].append({"type": "RemoveField", "fields": ["straße"]})
        parent["fields"] = [f for f in parent["fields"] if f["name"] != "straße"]
        self.assertEqual(self.result(cleanup), (["total", "count"], [(5, 2)]))
        for groups in ([], ["missing"], ["MARKER", "missing"]):
            with self.subTest(groups=groups), self.assertRaises(AssertionError):
                self.result(self.aggregate_wire(groups, global_count=True))
        mutant = self.aggregate_wire(["MARKER"], global_count=True)
        mutant["dataFlow"]["nodes"]["copies"]["steps"][0]["addField"]["exp"] = "2"
        with self.assertRaises(AssertionError):
            self.result(mutant)


if __name__ == "__main__":
    unittest.main()
