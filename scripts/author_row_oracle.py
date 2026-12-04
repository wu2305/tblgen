"""Execute a deliberately limited wire subset on synthetic SQLite data.

This checks row values and multiplicity, not SuccBI execution or physical
projection order. Each operation is materialized so later steps see earlier
results. Unsupported nodes/steps fail rather than being treated as passthroughs.
Only callers' synthetic data are read; no model paths or databases are opened.
"""

import math
from pathlib import Path
import sqlite3

from author_output_refresh_oracle import UnsupportedRefresh, global_control, global_marker


def ident(name):
    # Backticks are always identifiers in SQLite, unlike double quotes which
    # can silently turn an unresolved identifier into a string literal.
    return "`" + name.replace("`", "``") + "`"


def expression(text):
    """Translate known platform literals and bracket identifiers for SQLite.

    Typed author strings escape apostrophes and backslashes with a backslash.
    SQLite instead doubles apostrophes and treats backslashes literally. Other
    escape/quotation conventions are intentionally outside this row oracle.
    """
    out = []
    i = 0
    while i < len(text):
        ch = text[i]
        if ch == "'":
            i += 1
            value = []
            while i < len(text):
                if text[i] == "\\":
                    if i + 1 >= len(text) or text[i + 1] not in ("\\", "'"):
                        raise AssertionError("unsupported expression string escape")
                    value.append(text[i + 1])
                    i += 2
                elif text[i] == "'":
                    i += 1
                    if i < len(text) and text[i] == "'":
                        raise AssertionError("unsupported adjacent expression strings")
                    break
                else:
                    value.append(text[i])
                    i += 1
            else:
                raise AssertionError("unclosed expression string")
            literal = "".join(value)
            if "\x00" in literal:
                raise AssertionError("unsupported NUL in expression string")
            out.append("'" + literal.replace("'", "''") + "'")
        elif ch == '"':
            raise AssertionError("unsupported double-quoted expression string")
        elif ch == "[":
            i += 1
            name = []
            while i < len(text):
                if text[i] == "]":
                    i += 1
                    if i < len(text) and text[i] == "]":
                        name.append("]")
                        i += 1
                        continue
                    break
                name.append(text[i])
                i += 1
            else:
                raise AssertionError("unclosed bracket identifier")
            out.append(ident("".join(name)))
        else:
            out.append(ch)
            i += 1
    return "".join(out)


class WireRows:
    """ModelTable inputs map a reference (or its stem) to (fields, rows).

    Rows are dictionaries keyed by source logical names. Missing values are
    NULL. The result uses Output.fields to name columns, so it must not be
    used as evidence that a platform honors that array's physical order.
    """

    def __init__(self, wire, inputs):
        self.nodes = wire["dataFlow"]["nodes"]
        self.inputs = inputs
        self.conn = sqlite3.connect(":memory:")
        self.conn.create_function("FLOOR", 1, lambda v: None if v is None else math.floor(v))
        self.conn.create_function("TOINT", 1, lambda v: None if v is None else int(v))
        self.tables = {}
        self.active = set()
        self.sequence = 0

    def close(self):
        self.conn.close()

    def materialize(self, sql, parameters=()):
        name = f"oracle_{self.sequence}"
        self.sequence += 1
        self.conn.execute(f"CREATE TEMP TABLE {ident(name)} AS {sql}", parameters)
        return name

    def columns(self, table):
        return [f[1] for f in self.conn.execute(f"PRAGMA table_info({ident(table)})")]

    def project(self, table, fields):
        return self.materialize("SELECT " + ", ".join(fields) + " FROM " + ident(table))

    def resolve(self, table, reference):
        assert isinstance(reference, str) and reference.strip(), "expected a column reference"
        matches = [n for n in self.columns(table) if n.upper() == reference.upper()]
        assert len(matches) == 1, f"unknown or ambiguous column {reference!r}"
        return matches[0]

    def aggregate_groups(self, table, node, parent):
        fields = node["fields"]
        projected = {f["name"].upper(): f for f in fields}
        assert len(projected) == len(fields), "duplicate aggregate output names"
        groups = node.get("groupFields")
        assert isinstance(groups, list) and groups, "aggregate needs explicit grouping or marker"
        assert all(isinstance(group, str) and group.strip() for group in groups)
        group_keys = [group.upper() for group in groups]
        assert len(set(group_keys)) == len(group_keys), "duplicate aggregate group reference"
        if any("exp" in projected[group] or "isAggFun" in projected[group]
               for group in group_keys if group in projected):
            try:
                global_control(node)
            except UnsupportedRefresh as error:
                raise AssertionError(str(error)) from error
            assert {column.upper() for column in self.columns(table)} == {
                field["inputField"].upper() for field in fields[1:]
            }, "computed global predecessor must contain only metric operands"
            return []
        if not any(group in projected for group in group_keys):
            try:
                marker = global_marker(node, parent)
            except UnsupportedRefresh as error:
                raise AssertionError(str(error)) from error
            marker = self.resolve(table, marker)
            assert all(type(value) is int and value == 1 for value, in self.conn.execute(
                f"SELECT {ident(marker)} FROM {ident(table)}"
            )), "global aggregate marker must remain the constant integer 1"
            return []
        assert all(group in projected for group in group_keys), "partly unprojected grouping"
        assert all("aggType" not in projected[group] and "exp" not in projected[group]
                   for group in group_keys), "only direct grouping fields are supported"
        return [self.resolve(table, projected[group]["inputField"]) for group in group_keys]

    def require_control_projection(self, table, parent, fields, output=False):
        """A computed grouping control cannot disappear through saved metadata."""
        if parent.get("type") != "Agg" or not any("exp" in f for f in parent.get("fields", [])):
            return
        control = global_control(parent)["name"].upper()
        if control in {column.upper() for column in self.columns(table)}:
            projected = {f["inputField" if output else "name"].upper() for f in fields}
            assert control in projected, "computed global control needs executable RemoveField cleanup"

    def build(self, key="default"):
        if key in self.tables:
            return self.tables[key]
        if key in self.active:
            raise AssertionError("cyclic wire")
        self.active.add(key)
        node = self.nodes[key]
        kind = node["type"]
        if kind == "ModelTable":
            ref = node["moduleTablePath"]
            fields, rows = self.inputs[ref] if ref in self.inputs else self.inputs[Path(ref).stem]
            names = [f["name"] for f in fields]
            assert len({n.upper() for n in names}) == len(names)
            table = f"oracle_{self.sequence}"
            self.sequence += 1
            self.conn.execute(f"CREATE TEMP TABLE {ident(table)} ({', '.join(map(ident, names))})")
            self.conn.executemany(
                f"INSERT INTO {ident(table)} VALUES ({', '.join('?' for _ in names)})",
                [[row.get(n) for n in names] for row in rows],
            )
            table = self.project(table, [ident(f["name"]) for f in node["fields"]])
        elif kind == "Join":
            left, right = node["inputNodes"]
            condition, = node["joinConditions"]
            assert [left, right] == [condition["leftTable"], condition["rightTable"]]
            join = {"LeftJoin": "LEFT JOIN", "InnerJoin": "INNER JOIN"}[condition["joinType"]]
            selected = [
                f"{ident(f['inputNode'])}.{ident(f['inputField'])} AS {ident(f['name'])}"
                for f in node["fields"]
            ]
            clauses = []
            for c in condition["clauses"]:
                if c["clauseType"] == 5:
                    clauses.append(expression(c["exp"]))
                else:
                    assert c["clauseType"] == 0
                    assert c["operator"] in ("=", "!=", "<>", "<", "<=", ">", ">=")
                    clauses.append(expression(c["leftExp"]) + c["operator"] + expression(c["rightExp"]))
            table = self.materialize(
                f"SELECT {', '.join(selected)} FROM {ident(self.build(left))} AS {ident(left)} "
                f"{join} {ident(self.build(right))} AS {ident(right)} ON "
                + " AND ".join(f"({c})" for c in clauses)
            )
        else:
            parent, = node["inputNodes"]
            table = self.build(parent)
            fields = node["fields"]
            if kind == "Select":
                for step in node.get("steps", []):
                    op = step["type"]
                    names = self.columns(table)
                    if op == "Filter":
                        table = self.materialize(
                            f"SELECT * FROM {ident(table)} WHERE {expression(step['filter'])}"
                        )
                    elif op == "AddField":
                        f = step["addField"]
                        assert f["name"].upper() not in {n.upper() for n in names}
                        table = self.project(table, [*map(ident, names), f"{expression(f['exp'])} AS {ident(f['name'])}"])
                    elif op == "RemoveField":
                        removed = {n.upper() for n in step["fields"]}
                        assert removed <= {n.upper() for n in names}
                        table = self.project(table, [ident(n) for n in names if n.upper() not in removed])
                    elif op == "Refactor":
                        old, = step["fields"]
                        assert set(step["refactor"]) == {"rename"}
                        new = step["refactor"]["rename"]
                        assert old in names
                        table = self.project(table, [f"{ident(n)} AS {ident(new if n == old else n)}" for n in names])
                    else:
                        raise AssertionError(f"unsupported Select step {op}")
                self.require_control_projection(table, self.nodes[parent], fields)
                table = self.project(table, [ident(f["name"]) for f in fields])
            elif kind == "ColToRow":
                info = node["colToRowInfo"]
                headers = info["headers"]
                assert len(set(headers)) == len(headers)
                arms, parameters = [], []
                for row in info["valuesArray"]:
                    assert len(row) == len(headers)
                    mapping = dict(zip(headers, row))
                    selected = []
                    for f in fields:
                        if f["name"] not in mapping:
                            value = ident(f.get("inputField", f["name"]))
                        else:
                            cell = mapping[f["name"]]
                            if isinstance(cell, dict):
                                value = ident(cell["name"])
                            elif cell is None or isinstance(cell, str):
                                value = "?"
                                parameters.append(cell)
                            else:
                                raise AssertionError(f"unsupported pivot cell {cell!r}")
                        selected.append(f"{value} AS {ident(f['name'])}")
                    arms.append(f"SELECT {', '.join(selected)} FROM {ident(table)}")
                table = self.materialize(" UNION ALL ".join(arms), parameters)
            elif kind in ("Output", "Agg"):
                if kind == "Output":
                    self.require_control_projection(table, self.nodes[parent], fields, output=True)
                groups = self.aggregate_groups(table, node, self.nodes[parent]) if kind == "Agg" else []
                selected = []
                for f in fields:
                    if kind == "Agg" and "exp" in f:
                        # aggregate_groups already validated this exact local control.
                        assert f is fields[0] and f["exp"] == "MAX(1)" and f["isAggFun"] is True
                        selected.append(f"MAX(1) AS {ident(f['name'])}")
                        continue
                    source = self.resolve(table, f["inputField"]) if kind == "Agg" else f["inputField"]
                    value = ident(source)
                    if kind == "Agg" and "aggType" in f:
                        assert f["aggType"] in ("SUM", "COUNT")
                        value = f"{f['aggType']}({value})"
                    selected.append(f"{value} AS {ident(f['name'])}")
                suffix = " GROUP BY " + ", ".join(map(ident, groups)) if groups else ""
                table = self.materialize(f"SELECT {', '.join(selected)} FROM {ident(table)}{suffix}")
            else:
                raise AssertionError(f"unsupported node {kind}")
        self.active.remove(key)
        self.tables[key] = table
        return table

    def result(self):
        table = self.build()
        return self.columns(table), list(self.conn.execute(f"SELECT * FROM {ident(table)}"))
