"""Execute the single-table example's lowered operations on SQLite with a hand-written oracle."""
import json
from pathlib import Path
import sqlite3
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
EXAMPLE = ROOT / "examples" / "orders.author.json"


def cli(*args):
    result = subprocess.run(["cargo", "run", "--quiet", "--locked", "--", *args],
                            cwd=ROOT, capture_output=True, text=True, check=True)
    return json.loads(result.stdout) if result.stdout else None


def ident(name):
    return '"' + name.replace('"', '""') + '"'


def query(nodes, key="default"):
    node = nodes[key]
    if node["type"] == "ModelTable":
        return "SELECT * FROM " + ident(Path(node["moduleTablePath"]).stem)
    if node["type"] == "Join":
        condition, = node["joinConditions"]
        left, right = node["inputNodes"]
        assert [left, right] == [condition["leftTable"], condition["rightTable"]]
        join = {"LeftJoin": "LEFT JOIN", "InnerJoin": "INNER JOIN"}[condition["joinType"]]
        select = [ident(f["inputNode"]) + "." + ident(f["inputField"]) + " AS " + ident(f["name"])
                  for f in node["fields"]]
        clauses = [c["exp"] if c["clauseType"] == 5 else c["leftExp"] + c["operator"] + c["rightExp"]
                   for c in condition["clauses"]]
        return (f"SELECT {', '.join(select)} FROM ({query(nodes, left)}) AS {ident(left)} "
                f"{join} ({query(nodes, right)}) AS {ident(right)} ON " + " AND ".join(clauses))
    (parent,) = node["inputNodes"]
    source = query(nodes, parent)
    fields = node["fields"]
    if node["type"] == "Select":
        projection = {f["name"]: ident(f["name"]) for f in nodes[parent]["fields"]}
        condition = None
        for step in node.get("steps", []):
            op = step["type"]
            if op == "Filter":
                condition = step["filter"]
            elif op == "AddField":
                f = step["addField"]
                projection[f["name"]] = f["exp"]
            elif op == "RemoveField":
                for name in step["fields"]:
                    del projection[name]
            elif op == "Refactor":
                name, = step["fields"]
                projection[step["refactor"]["rename"]] = projection.pop(name)
            else:
                raise AssertionError(op)
        values = [projection[f["name"]] + " AS " + ident(f["name"]) for f in fields]
        suffix = (" WHERE " + condition) if condition else ""
    elif node["type"] in ("Output", "Agg"):
        values = []
        for f in fields:
            operand = ident(f["inputField"])
            if node["type"] == "Agg" and "aggType" in f:
                assert f["aggType"] in ("SUM", "COUNT")
                operand = f["aggType"] + "(" + operand + ")"
            values.append(operand + " AS " + ident(f["name"]))
        # The engine only groups projected group keys. The author global
        # marker selects aggregate mode but is absent from the projection.
        groups = [k for k in node.get("groupFields", []) if any(f["name"] == k for f in fields)]
        suffix = (" GROUP BY " + ", ".join(map(ident, groups))) if groups else ""
    else:
        raise AssertionError(node["type"])
    return "SELECT " + ", ".join(values) + " FROM (" + source + ")" + suffix


def main():
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        cli("new", "ods", "--table", "orders", "--source-table", "orders",
            "--source-datasource", "db", "--extract", "false", "--fields",
            "订单号=id:I,门店=store:C:40,金额=amt:N:14.2:m,备注=note:C:120", "-o", work / "orders.tbl")
        wire = cli("author", "gen", EXAMPLE, "--model-path", work / "total.tbl")
        conn = sqlite3.connect(":memory:")
        conn.execute('CREATE TABLE orders (订单号 INTEGER, 门店 TEXT, 金额 NUMERIC, 备注 TEXT)')
        conn.executemany('INSERT INTO orders VALUES (?, ?, ?, NULL)',
                         [(1, 'A', 4), (2, 'A', 4), (3, None, 10), (4, 'B', None), (None, 'C', 0)])
        sql = query(wire["dataFlow"]["nodes"])
        assert sorted(conn.execute(sql)) == [('A', 2, 10), ('B', 1, None), ('C', 0, 1)]
        conn.execute("DELETE FROM orders")
        assert list(conn.execute(sql)) == []
        doc = json.loads(EXAMPLE.read_text())
        doc["steps"][-1]["groupBy"] = []
        del doc["output"][0]
        author = work / 'global.json'
        author.write_text(json.dumps(doc))
        wire = cli("author", "gen", author)
        assert list(conn.execute(query(wire["dataFlow"]["nodes"]))) == [(0, None)]
    print("SQLite reference: grouped rows, duplicate values, zero, NULL and empty global aggregate passed")


if __name__ == "__main__":
    main()
