"""Verify that the read-only engine gate cannot hide ordering or duplicate rows."""
from collections import Counter
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

from author_row_oracle import WireRows
from preview_author_foundation import cases, compare_rows, sources, write


class PreviewResults(unittest.TestCase):
    fields = [{"name": "b"}, {"name": "a"}]

    def result(self, columns, rows, expected):
        return compare_rows({"columns": [{"name": name} for name in columns], "rows": rows},
                            self.fields, expected)

    def test_name_alignment_does_not_pass_an_order_mismatch(self):
        result = self.result(["a", "b"], [[11, 22]], [(22, 11)])
        self.assertTrue(result["values_match_by_name"])
        self.assertFalse(result["column_order_matches"])
        self.assertFalse(result["matches"])
        self.assertEqual(result["actual"], [[11, 22]])

    def test_matching_order_and_row_multiplicity_pass(self):
        result = self.result(["b", "a"], [[22, None], [22, None]], [(22, None), (22, None)])
        self.assertTrue(result["matches"])

    def test_a_lost_duplicate_row_fails(self):
        result = self.result(["b", "a"], [[22, None]], [(22, None), (22, None)])
        self.assertTrue(result["column_order_matches"])
        self.assertFalse(result["values_match_by_name"])
        self.assertFalse(result["matches"])

    def test_missing_duplicate_or_malformed_columns_fail(self):
        for columns, rows in [(["b"], [[22]]), (["b", "b"], [[22, 11]]),
                              (["b", "a"], [[22]])]:
            with self.subTest(columns=columns, rows=rows):
                self.assertFalse(self.result(columns, rows, [(22, 11)])["matches"])

    def test_empty_rows_still_require_the_correct_column_order(self):
        self.assertTrue(self.result(["b", "a"], [], [])["matches"])
        self.assertFalse(self.result(["a", "b"], [], [])["matches"])

    def test_order_preview_recipes_compile_and_match_their_synthetic_rows(self):
        # Offline smoke coverage of the exact author recipes to replay later on
        # SuccBI. It validates expected values, not actual engine column order.
        root = Path(__file__).resolve().parents[1]
        binary = os.environ.get("TBLGEN")
        command = [binary] if binary else ["cargo", "run", "--quiet", "--locked", "--"]
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp)
            fields, values = sources(work)["rows"]
            rows = [dict(zip(values, row)) for row in zip(*values.values())]
            for name, steps, output, expected in cases():
                if not name.startswith(("order_", "output_")):
                    continue
                with self.subTest(case=name):
                    author = work / (name + ".author.json")
                    write(author, {"authorVersion": 1, "sources": {"rows": "rows.tbl"},
                                   "from": "rows", "steps": steps, "output": output})
                    proc = subprocess.run([*command, "author", "gen", str(author)],
                                          cwd=root, capture_output=True, text=True)
                    self.assertEqual(proc.returncode, 0, proc.stderr)
                    oracle = WireRows(json.loads(proc.stdout), {"rows": (fields, rows)})
                    try:
                        columns, actual = oracle.result()
                    finally:
                        oracle.close()
                    self.assertEqual(columns, [f["name"] for f in output])
                    self.assertEqual(Counter(actual), Counter(expected))


if __name__ == "__main__":
    unittest.main()
