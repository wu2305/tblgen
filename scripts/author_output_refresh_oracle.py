"""Bounded refresh oracle for the generated output-projection fixtures.

Select/Output field metadata may rename or hide a column, but omission is not
an executable projection. Only typed RemoveField steps remove unlisted inputs.
The supported subset is deliberately narrow and does not model a live engine.
"""

from collections import Counter
from dataclasses import dataclass
from decimal import Context, Decimal, MAX_EMAX, MIN_EMIN, localcontext
from pathlib import Path
import re

from author_test_support import decode_json


class UnsupportedRefresh(ValueError):
    """The fixture needs semantics this oracle cannot establish."""


class RefreshMismatch(AssertionError):
    """Known refresh semantics produce a different output contract."""


def require(condition, reason):
    if not condition:
        raise UnsupportedRefresh(reason)


def exact_sum(values):
    """Sum finite JSON numbers without binary floats or Decimal context rounding."""
    require(all(type(value) is int or isinstance(value, Decimal) for value in values),
            "SUM fixture contains a non-exact numeric input")
    if not values:
        return None
    if all(type(value) is int for value in values):
        return sum(values)
    decimals = [Decimal(value) for value in values]
    require(all(value.is_finite() for value in decimals), "SUM fixture contains non-finite input")
    whole = max(1, max(value.adjusted() + 1 for value in decimals))
    fraction = max(0, -min(value.as_tuple().exponent for value in decimals))
    # A caller may also narrow exponent limits or disable overflow traps.
    # Start from an independent context rather than inheriting those settings.
    with localcontext(Context(prec=whole + fraction + len(str(len(values))) + 1,
                              Emin=MIN_EMIN, Emax=MAX_EMAX, clamp=0)):
        return sum(decimals, Decimal(0))


def name(value):
    require(isinstance(value, str) and bool(value.strip()), "expected a field name")
    return value


@dataclass
class Table:
    columns: tuple
    rows: tuple

    def __post_init__(self):
        for column in self.columns:
            name(column)
        if len({n.upper() for n in self.columns}) != len(self.columns):
            raise RefreshMismatch("refresh produced duplicate logical column names")
        require(all(len(row) == len(self.columns) for row in self.rows), "row width mismatch")


def position(table, column):
    matches = [i for i, n in enumerate(table.columns) if n.upper() == name(column).upper()]
    require(len(matches) == 1, f"unknown or ambiguous input column {column!r}")
    return matches[0]


def operand(table, text):
    require(isinstance(text, str), "expected a fixture expression")
    if re.fullmatch(r"\[(?:[^\]]|\]\])*\]", text):
        index = position(table, text[1:-1].replace("]]", "]"))
        return lambda row: row[index]
    if text == "NULL":
        return lambda row: None
    try:
        literal = decode_json(text)
    except (ValueError, TypeError) as error:
        raise UnsupportedRefresh(f"unsupported fixture expression {text!r}") from error
    require(type(literal) is int or isinstance(literal, Decimal),
            "only direct references, exact numbers and NULL are supported expressions")
    return lambda row: literal


def saved_overrides(table, fields):
    require(isinstance(fields, list), "saved fields must be a list")
    mapped = {}
    for field in fields:
        require(isinstance(field, dict), "invalid saved field")
        target = name(field.get("name"))
        source = name(field.get("inputField") or target).upper()
        require(source not in mapped, "ambiguous saved direct-input mapping")
        mapped[source] = field
    columns, indices = [], []
    for index, column in enumerate(table.columns):
        field = mapped.get(column.upper())
        if field is not None:
            # Matches the known saved-field skip rule; 'disabled' is not it.
            if field.get("hidden") is True or (
                field.get("invalid") is True and field.get("isOriginalFieldInvalid") is not True
            ):
                continue
            column = field["name"]
        columns.append(column)
        indices.append(index)
    return Table(tuple(columns), tuple(tuple(row[i] for i in indices) for row in table.rows))


def select(table, steps):
    require(isinstance(steps, list), "Select steps must be a list")
    for step in steps:
        require(isinstance(step, dict), "invalid Select step")
        kind = step.get("type")
        columns = list(table.columns)
        if kind == "AddField":
            field = step.get("addField")
            require(isinstance(field, dict), "AddField needs its operand")
            added = name(field.get("name"))
            require(step.get("fields") == [added], "unsupported AddField dispatch")
            require(added.upper() not in {n.upper() for n in columns}, "AddField overwrites an input")
            evaluate = operand(table, field.get("exp"))
            table = Table((*table.columns, added), tuple((*row, evaluate(row)) for row in table.rows))
        elif kind == "RemoveField":
            removed = step.get("fields")
            require(isinstance(removed, list) and bool(removed), "RemoveField needs field names")
            keys = [name(n).upper() for n in removed]
            require(len(set(keys)) == len(keys), "duplicate RemoveField operand")
            require(set(keys) <= {n.upper() for n in columns}, "RemoveField names an unknown input")
            indices = [i for i, n in enumerate(columns) if n.upper() not in keys]
            table = Table(tuple(columns[i] for i in indices),
                          tuple(tuple(row[i] for i in indices) for row in table.rows))
        elif kind == "Refactor":
            fields, refactor = step.get("fields"), step.get("refactor")
            require(isinstance(fields, list) and len(fields) == 1, "unsupported Refactor dispatch")
            require(isinstance(refactor, dict) and set(refactor) == {"rename"},
                    "only a pure rename Refactor is supported")
            columns[position(table, fields[0])] = name(refactor["rename"])
            table = Table(tuple(columns), table.rows)
        else:
            raise UnsupportedRefresh(f"unsupported Select step {kind!r}")
    return table


def global_control(node):
    """Validate the one bounded, locally computed global grouping control."""
    fields, groups = node.get("fields"), node.get("groupFields")
    require(isinstance(fields, list) and len(fields) >= 2
            and all(isinstance(field, dict) for field in fields),
            "computed global aggregate needs its control and metrics")
    require(isinstance(groups, list) and len(groups) == 1,
            "computed global aggregate needs one grouping control")
    control = fields[0]
    control_name = name(control.get("name"))
    names = [name(field.get("name")).upper() for field in fields]
    require(len(set(names)) == len(names), "duplicate aggregate output names")
    require(name(groups[0]).upper() == control_name.upper(),
            "computed global grouping must resolve to its first declared control")
    require(control.get("exp") == "MAX(1)" and control.get("isAggFun") is True,
            "unsupported computed global control expression or aggregate flag")
    require(control.get("dbfield") == control_name and control.get("dataType") == "I"
            and type(control.get("length")) is int and control["length"] == 19
            and type(control.get("decimal")) is int and control["decimal"] == 0
            and control.get("isDimension") is True and control.get("hidden") is False
            and control.get("invalid") is not True,
            "computed global control metadata must remain visible I(19,0)")
    require(all(key not in control for key in
                ("inputField", "inputNode", "originalField", "originalNode", "aggType")),
            "computed global control must have no input binding or aggregation metadata")
    expected = {"name": control_name, "dataType": "I", "length": 19, "decimal": 0,
                "isDimension": True, "hidden": False}
    edits = control.get("modifiedInfo")
    require(isinstance(edits, dict) and set(edits) == set(expected)
            and all(type(edits[key]) is type(value) and edits[key] == value
                    for key, value in expected.items()),
            "computed global control must retain its six explicit local edits")
    metrics = fields[1:]
    require(all(field.get("aggType") in ("SUM", "COUNT")
                and "exp" not in field and "isAggFun" not in field
                and field.get("hidden") is not True and field.get("invalid") is not True
                for field in metrics), "only direct global SUM/COUNT metrics are supported")
    operands = [name(field.get("inputField")).upper() for field in metrics]
    require(len(set(operands)) == len(operands) and control_name.upper() not in operands,
            "computed global metrics need independent input operands")
    return control


def global_marker(node, parent):
    """Validate the legacy mathematical reference; this is not refresh evidence."""
    fields = node.get("fields")
    require(isinstance(fields, list) and bool(fields), "Agg needs output fields")
    # The legacy global fixture uses a single non-projected constant marker
    # to enable aggregate mode. Do not infer global semantics from an arbitrary
    # unprojected groupFields entry: require the proven marker-producing shape.
    require(all(isinstance(f, dict) and f.get("aggType") in ("SUM", "COUNT") for f in fields),
            "only global SUM/COUNT fixtures are supported")
    groups = node.get("groupFields", [])
    require(isinstance(groups, list) and len(groups) == 1,
            "only a single global aggregate marker is supported")
    marker = name(groups[0])
    output_names = {name(f.get("name")).upper() for f in fields}
    require(len(output_names) == len(fields), "duplicate aggregate output names")
    require(marker.upper() not in output_names, "grouped aggregate is unsupported")
    steps = parent.get("steps")
    require(parent.get("type") == "Select" and isinstance(steps, list) and bool(steps),
            "global aggregate needs its marker-producing Select")
    # The author may prune original inputs immediately after creating the
    # marker. Only that one explicit cleanup may follow the proven producer.
    producer = steps[-1]
    removed = set()
    if producer.get("type") == "RemoveField":
        cleanup = producer.get("fields")
        require(set(producer) == {"type", "fields"} and isinstance(cleanup, list) and bool(cleanup),
                "unsupported global aggregate cleanup")
        removed = {name(column).upper() for column in cleanup}
        protected = {marker.upper(), *(name(f.get("inputField")).upper() for f in fields)}
        require(len(removed) == len(cleanup) and removed.isdisjoint(protected),
                "global cleanup must retain its marker and aggregate operands")
        require(len(steps) >= 2, "global aggregate is missing its marker producer")
        producer = steps[-2]
    created = producer.get("addField", {})
    require(isinstance(created, dict), "unsupported global aggregate marker")
    created_name = name(created.get("name"))
    require(producer.get("type") == "AddField" and producer.get("fields") == [created_name]
            and created_name.upper() == marker.upper()
            and created.get("dataType") == "I" and created.get("isDimension") is True
            and created.get("exp") == "1", "unsupported global aggregate marker")
    parent_fields = parent.get("fields")
    require(isinstance(parent_fields, list) and all(isinstance(f, dict) for f in parent_fields),
            "global aggregate needs declared marker fields")
    require(removed.isdisjoint(name(f.get("name")).upper() for f in parent_fields),
            "global cleanup fields must be absent from the saved projection")
    declarations = [f for f in parent_fields if name(f.get("name")).upper() == marker.upper()]
    require(len(declarations) == 1
            and name(declarations[0].get("inputField") or declarations[0]["name"]).upper() == marker.upper(),
            "global aggregate marker must retain its own input binding")
    return marker


def aggregate(table, node, parent):
    fields = node["fields"]
    groups = node.get("groupFields", [])
    projected = {name(field.get("name")).upper() for field in fields}
    if any(name(group).upper() in projected for group in groups):
        global_control(node)
        metrics = fields[1:]
        require({column.upper() for column in table.columns}
                == {name(field.get("inputField")).upper() for field in metrics},
                "computed global predecessor must contain only metric operands")
        row = [1 if table.rows else None]
    else:
        # Mathematical reference for the old shape only. refresh() rejects it:
        # a designer would resurrect the upstream grouping marker.
        marker = global_marker(node, parent)
        marker_index = position(table, marker)
        require(all(type(r[marker_index]) is int and r[marker_index] == 1 for r in table.rows),
                "global aggregate marker must remain the constant integer 1")
        metrics, row = fields, []
    for field in metrics:
        index = position(table, field.get("inputField"))
        present = [r[index] for r in table.rows if r[index] is not None]
        if field["aggType"] == "COUNT":
            row.append(len(present))
        else:
            row.append(exact_sum(present))
    return Table(tuple(f["name"] for f in fields), (tuple(row),))


def unpivot(table, node):
    info, fields = node.get("colToRowInfo"), node.get("fields")
    require(isinstance(info, dict) and isinstance(fields, list), "invalid ColToRow fixture")
    require(all(isinstance(field, dict) for field in fields), "invalid ColToRow field")
    headers, mappings = info.get("headers"), info.get("valuesArray")
    require(isinstance(headers, list) and bool(headers), "unpivot needs headers")
    header_keys = [name(h).upper() for h in headers]
    require(len(set(header_keys)) == len(header_keys), "duplicate unpivot header mapping")
    require(isinstance(mappings, list) and bool(mappings), "unpivot needs mapping rows")
    columns = tuple(name(f.get("name")) for f in fields)
    require(set(header_keys) <= {n.upper() for n in columns}, "unpivot header is not projected")
    evaluated = []
    for cells in mappings:
        require(isinstance(cells, list) and len(cells) == len(headers), "unpivot mapping width mismatch")
        mapping = dict(zip(header_keys, cells))
        operands = []
        for field in fields:
            key = field["name"].upper()
            if key not in mapping:
                index = position(table, field.get("inputField") or field["name"])
                operands.append(lambda row, i=index: row[i])
            else:
                cell = mapping[key]
                if isinstance(cell, dict):
                    require(set(cell) == {"name", "dataType"}, "unsupported unpivot cell mapping")
                    require(cell["dataType"] == field.get("dataType"), "unpivot cell type mismatch")
                    index = position(table, cell["name"])
                    operands.append(lambda row, i=index: row[i])
                elif cell is None or isinstance(cell, str):
                    operands.append(lambda row, v=cell: v)
                else:
                    raise UnsupportedRefresh("unsupported unpivot literal cell")
        evaluated.append(operands)
    rows = tuple(tuple(op(row) for op in operations)
                 for row in table.rows for operations in evaluated)
    return Table(columns, rows)


def refresh(wire, inputs):
    """Execute bounded typed operations and retain unbound refresh columns.

    inputs maps declared ModelTable references (or their stems) to Tables.
    No source file or external database is opened.
    """
    nodes = wire.get("dataFlow", {}).get("nodes")
    require(isinstance(nodes, dict), "wire needs dataFlow nodes")
    active, completed = set(), {}

    def build(key):
        if key in completed:
            return completed[key]
        require(key not in active, "cyclic refresh fixture")
        require(key in nodes and isinstance(nodes[key], dict), "unknown input node")
        active.add(key)
        node = nodes[key]
        kind = node.get("type")
        if kind == "ModelTable":
            reference = name(node.get("moduleTablePath"))
            table = inputs.get(reference, inputs.get(Path(reference).stem))
            require(isinstance(table, Table), "missing synthetic source table")
        else:
            parents = node.get("inputNodes")
            require(isinstance(parents, list) and len(parents) == 1, "unsupported node arity")
            table = build(name(parents[0]))
            if kind == "Select":
                table = saved_overrides(select(table, node.get("steps", [])), node.get("fields"))
            elif kind == "Output":
                table = saved_overrides(table, node.get("fields"))
            elif kind == "Agg":
                global_control(node)
                table = aggregate(table, node, nodes[parents[0]])
            elif kind == "ColToRow":
                table = unpivot(table, node)
            else:
                raise UnsupportedRefresh(f"unsupported node {kind!r}")
        active.remove(key)
        completed[key] = table
        return table

    return build("default")


def typed_value(value, field):
    kind = field.get("dataType")
    if kind not in ("I", "N", "C"):
        raise UnsupportedRefresh(f"unsupported output type {kind!r}")
    if value is None:
        return ("null",)
    if kind == "I" and type(value) is int:
        return ("I", value)
    if kind == "N" and (type(value) is int or isinstance(value, Decimal)):
        return ("N", Decimal(value))
    if kind == "C" and isinstance(value, str):
        return ("C", value)
    raise RefreshMismatch(f"value {value!r} does not satisfy declared type {kind}")


def check_output(table, contract, expected_rows):
    columns = tuple(field["name"] for field in contract)
    if table.columns != columns:
        raise RefreshMismatch(f"expected output columns {columns!r}, got {table.columns!r}")

    def normalized(rows):
        result = []
        for row in rows:
            require(len(row) == len(contract), "expected-row width mismatch")
            result.append(tuple(typed_value(v, f) for v, f in zip(row, contract)))
        return Counter(result)

    if normalized(table.rows) != normalized(expected_rows):
        raise RefreshMismatch("refreshed output values or multiplicities differ from the contract")
