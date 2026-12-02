"""Run generated joins, including composite-key, duplicate and NULL counterexamples."""
from collections import Counter
import json
from pathlib import Path
import shutil
import sqlite3
import tempfile
from test_author_rows import ROOT, cli, query


def run():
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
        conn = sqlite3.connect(":memory:")
        conn.executescript("""
            CREATE TABLE trades(id INTEGER, buyer_id INTEGER, seller_id INTEGER, revision INTEGER);
            CREATE TABLE accounts(id INTEGER, revision INTEGER, name TEXT, region_id INTEGER);
            CREATE TABLE regions(id INTEGER, name TEXT);
            INSERT INTO trades VALUES (1,7,8,1),(2,7,7,2),(3,NULL,7,1),(4,9,7,1);
            INSERT INTO accounts VALUES (7,1,'Alpha',5),(7,2,'Beta',6),(8,1,'Gamma',NULL);
            INSERT INTO regions VALUES (5,'West'),(5,'West'),(6,'East');
        """)

        def rows(spec, filename):
            file = author / filename
            file.write_text(json.dumps(spec))
            out = model / (file.stem + ".tbl")
            cli("author", "gen", file, "-o", out)
            cli("check", out)
            wire = json.loads(out.read_text())
            return Counter(conn.execute(query(wire["dataFlow"]["nodes"])))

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
        # Changing just the key declaration makes the reference oracle fail.
        catalog = json.loads((author / "trading.relations.json").read_text())
        del catalog["relations"][0]["keys"][1]
        doc["steps"].pop()
        doc["catalog"] = catalog
        assert rows(doc, "partial-key.json") != baseline
    print("SQLite reference: role values, composite keys, nested prefix reuse, LEFT JOIN ON/post-filter, NULLs and duplicates passed")


if __name__ == "__main__":
    run()
