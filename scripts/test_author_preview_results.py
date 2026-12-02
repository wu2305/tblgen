"""Verify that the read-only engine gate cannot hide ordering or duplicate rows."""
import unittest

from preview_author_foundation import compare_rows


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


if __name__ == "__main__":
    unittest.main()
