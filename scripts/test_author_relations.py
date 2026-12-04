"""Run generated joins, including composite-key, duplicate and NULL counterexamples."""
from collections import Counter
import json
from pathlib import Path
import shutil
import tempfile
from author_test_support import report_compiler
from test_author_rows import ROOT, cli, rows as wire_rows


def run():
    report_compiler()
    with tempfile.TemporaryDirectory() as tmp:
        author = Path(tmp) / "config"
        model = Path(tmp) / "models"
        author.mkdir()
        model.mkdir()
        for role, fields in [
            ("trades", "id:I,buyer_id:I,seller_id:I,revision:I"),
            ("accounts", "id:I,revision:I,name:C:40,region_id:I"),
            ("regions", "id:I,name:C:40"),
        ]:
            cli("new", "ods", "--table", role, "--source-table", role,
                "--source-datasource", "db", "--extract", "false", "--fields", fields,
                "-o", model / (role + ".tbl"))
        shutil.copy(ROOT / "examples/trading.relations.json", author)
        doc = json.loads((ROOT / "examples/trading.author.json").read_text())
        fixtures = {
            "trades": (["id", "buyer_id", "seller_id", "revision"],
                       [(1, 7, 8, 1), (2, 7, 7, 2), (3, None, 7, 1), (4, 9, 7, 1)]),
            "accounts": (["id", "revision", "name", "region_id"],
                         [(7, 1, "Alpha", 5), (7, 2, "Beta", 6), (8, 1, "Gamma", None)]),
            "regions": (["id", "name"], [(5, "West"), (5, "West"), (6, "East")]),
        }
        inputs = {role: ([{"name": name} for name in names],
                         [dict(zip(names, row)) for row in values])
                  for role, (names, values) in fixtures.items()}

        def rows(spec, filename):
            file = author / filename
            file.write_text(json.dumps(spec))
            out = model / (file.stem + ".tbl")
            cli("author", "gen", file, "-o", out)
            cli("check", out)
            wire = json.loads(out.read_text())
            return wire_rows(wire, inputs)

        baseline = Counter([(1, "Alpha", "Gamma", "West")] * 2 + [
            (2, "Beta", "Beta", "East"), (3, None, "Alpha", None), (4, None, "Alpha", None)])
        assert rows(doc, "report.json") == baseline
        condition = {"op": "eq", "args": [{"col": {"role": "right", "name": "name"}},
                                           {"literal": "Alpha", "dataType": "C"}]}
        doc["steps"][0]["on"] = condition
        on = baseline.copy()
        del on[(2, "Beta", "Beta", "East")]
        on[(2, None, "Beta", None)] = 1
        assert rows(doc, "filtered-buyer.json") == on
        del doc["steps"][0]["on"]
        doc["steps"].append({"op": "filter", "expr": condition})
        condition["args"][0]["col"]["role"] = "buyer"
        assert rows(doc, "post-filter.json") == Counter({(1, "Alpha", "Gamma", "West"): 2})
        # Literal logical names that look like qualified reads must keep their
        # own values even when the qualifier matches a generated source alias.
        literal_doc = json.loads((ROOT / "examples/trading.author.json").read_text())
        literal_doc["sources"]["trades"] = "literal_trades.tbl"
        special = ["[q].[m]", "[s0].[id]", "[s1].[id]"]
        fields = "id:I,buyer_id:I,seller_id:I,revision:I," + ",".join(
            f"{name}=special{i}:I" for i, name in enumerate(special))
        cli("new", "ods", "--table", "literal_trades", "--source-table", "literal_trades",
            "--source-datasource", "db", "--extract", "false", "--fields", fields,
            "-o", model / "literal_trades.tbl")
        names = [*fixtures["trades"][0], *special]
        inputs["literal_trades"] = ([{"name": name} for name in names],
                                    [dict(zip(names, (2, 7, 7, 2, 101, 202, 303)))])
        literal_doc["output"] = literal_doc["output"][:1] + [
            {"name": name, "source": {"role": "trades", "name": name}, "dbfield": f"v{i}",
             "dataType": "I", "isDimension": True} for i, name in enumerate(special)]
        assert rows(literal_doc, "literal-names.json") == Counter({(2, 101, 202, 303): 1})
        # Changing just the key declaration makes the reference oracle fail.
        catalog = json.loads((author / "trading.relations.json").read_text())
        del catalog["relations"][0]["keys"][1]
        doc["steps"].pop()
        doc["catalog"] = catalog
        assert rows(doc, "partial-key.json") != baseline
    print("SQLite reference: role values, composite keys, nested prefix reuse, LEFT JOIN ON/post-filter, NULLs and duplicates passed")


if __name__ == "__main__":
    run()
