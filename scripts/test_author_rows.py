"""Execute the single-table example's lowered operations on a synthetic row set.

This checks values and multiplicity, not SuccBI precision or physical column order.
"""
from collections import Counter
import json
from pathlib import Path
import subprocess
import tempfile

from author_row_oracle import WireRows
from author_test_support import ROOT, compiler_command, report_compiler

EXAMPLE = ROOT / "examples" / "orders.author.json"


def cli(*args):
    result = subprocess.run([*compiler_command(), *args], cwd=ROOT,
                            capture_output=True, text=True, check=True)
    return json.loads(result.stdout) if result.stdout else None


def rows(wire, inputs):
    oracle = WireRows(wire, inputs)
    try:
        _, actual = oracle.result()
        return Counter(actual)
    finally:
        oracle.close()


def main():
    report_compiler()
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        cli("new", "ods", "--table", "orders", "--source-table", "orders",
            "--source-datasource", "db", "--extract", "false", "--fields",
            "订单号=id:I,门店=store:C:40,金额=amt:N:14.2:m,备注=note:C:120", "-o", work / "orders.tbl")
        wire = cli("author", "gen", EXAMPLE, "--model-path", work / "total.tbl")
        names = ["订单号", "门店", "金额", "备注"]
        fields = [{"name": name} for name in names]
        data = [dict(zip(names, (*row, None))) for row in
                [(1, "A", 4), (2, "A", 4), (3, None, 10), (4, "B", None), (None, "C", 0)]]
        assert rows(wire, {"orders": (fields, data)}) == Counter(
            [("A", 2, 10), ("B", 1, None), ("C", 0, 1)])
        empty = {"orders": (fields, [])}
        assert rows(wire, empty) == Counter()
        doc = json.loads(EXAMPLE.read_text())
        doc["steps"][-1]["groupBy"] = []
        del doc["output"][0]
        author = work / "global.json"
        author.write_text(json.dumps(doc))
        wire = cli("author", "gen", author)
        assert rows(wire, empty) == Counter([(0, None)])
    print("SQLite reference: grouped rows, duplicate values, zero, NULL and empty global aggregate passed")


if __name__ == "__main__":
    main()
