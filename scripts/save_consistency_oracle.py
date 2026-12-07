"""Bounded evaluator for synthetic CF-01/CF-02 regression fixtures.

This is not a designer-save or engine emulator. Aggregate expressions execute
independently, even when a shared operand would be risky in the real platform.
The checker must report that risk separately. Select/Output metadata may rename
or hide existing columns; it never reconstructs missing columns or sorts them
into the expected contract. Only explicitly supported fixture operations run.
"""

from collections import Counter
from decimal import Decimal
from pathlib import Path
import re

from author_output_refresh_oracle import (
    Table, UnsupportedRefresh, aggregate as global_aggregate, exact_sum, global_control, name, position,
    require, saved_overrides, select,
)


NODE_KEYS = {
    "ModelTable": {"moduleTablePath"},
    "FileInput": {"fileName", "originalFields"},
    "Select": {"inputNodes", "steps"},
    "Agg": {"inputNodes", "groupFields"},
    "Join": {"inputNodes", "joinConditions"},
    "Union": {"inputNodes", "unionType", "unionMapArray"},
    "Output": {"inputNodes"},
}
COMMON_NODE_KEYS = {"id", "type", "alias", "fields", "dimensions", "measures"}


class SyntheticMismatch(AssertionError):
    """A well-formed synthetic result violates a specific independent contract."""

    def __init__(self, code, message):
        self.code = code
        super().__init__(f"{code}: {message}")


def aggregate(table, node, parent):
    fields = node.get("fields")
    groups = node.get("groupFields")
    require(isinstance(fields, list) and bool(fields), "Agg fixture requires fields")
    require(isinstance(groups, list) and bool(groups), "Agg fixture requires explicit grouping/marker")
    require(all(isinstance(field, dict) and field.get("hidden") is not True
                and field.get("invalid") is not True for field in fields),
            "hidden or invalid Agg fixture fields are unsupported")
    projected = {name(field.get("name")).upper(): field for field in fields}
    require(len(projected) == len(fields), "duplicate Agg fixture names")
    group_keys = [name(group).upper() for group in groups]
    require(len(set(group_keys)) == len(group_keys), "duplicate aggregate group reference")
    if any("exp" in projected[group] or "isAggFun" in projected[group]
           for group in group_keys if group in projected):
        global_control(node)
        return global_aggregate(table, node, parent)
    require(all("exp" not in field for field in fields), "expression Agg fields are unsupported")
    if not any(group in projected for group in group_keys):
        # The existing bounded implementation checks the actual constant-marker
        # producer. A missing projected group must never silently become global.
        require(all(field.get("aggType") == "COUNT" for field in fields),
                "only global COUNT is supported by these fixtures")
        return global_aggregate(table, node, parent)
    require(all(group in projected for group in group_keys),
            "ambiguous or partly unprojected grouping")
    group_indices = []
    for group in group_keys:
        field = projected[group]
        require("aggType" not in field and "exp" not in field,
                "group fixture requires a direct unaggregated field")
        group_indices.append(position(table, field.get("inputField")))
    operations = []
    for field in fields:
        column = name(field.get("name")).upper()
        index = position(table, field.get("inputField"))
        if column in group_keys:
            operations.append(("group", group_keys.index(column)))
        else:
            function = field.get("aggType")
            require(function in ("COUNT", "MAX", "SUM"), "unsupported aggregate function")
            operations.append((function, index))
    buckets = {}
    for row in table.rows:
        key = tuple(row[index] for index in group_indices)
        buckets.setdefault(key, []).append(row)
    rows = []
    for key, members in buckets.items():
        result = []
        for function, index in operations:
            if function == "group":
                result.append(key[index])
                continue
            present = [row[index] for row in members if row[index] is not None]
            if function == "COUNT":
                result.append(len(present))
            elif function == "SUM":
                result.append(exact_sum(present))
            else:
                require(all(type(value) is int or isinstance(value, Decimal) for value in present),
                        "MAX fixture requires exact numeric input")
                result.append(max(present) if present else None)
        rows.append(tuple(result))
    return Table(tuple(field["name"] for field in fields), tuple(rows))


def join(left, right, node, nodes):
    parents = node["inputNodes"]
    require(len(parents) == 2, "Join fixture needs two inputs")
    require(all(nodes[parent].get("alias", parent) == parent for parent in parents),
            "Join fixture requires generated aliases identical to node keys")
    conditions = node.get("joinConditions")
    require(isinstance(conditions, list) and len(conditions) == 1, "unsupported join conditions")
    condition = conditions[0]
    require(set(condition) == {"joinType", "leftTable", "rightTable", "clauses"},
            "unsupported join condition configuration")
    require(condition.get("joinType") == "LeftJoin"
            and [condition.get("leftTable"), condition.get("rightTable")] == parents,
            "only explicit binary LeftJoin fixtures are supported")
    clauses = condition.get("clauses")
    require(isinstance(clauses, list) and bool(clauses), "missing join clauses")

    def bound_reference(text, parent, table):
        require(isinstance(text, str), "join operand must be qualified")
        match = re.fullmatch(r"\[((?:[^\]]|\]\])*)\]\.\[((?:[^\]]|\]\])*)\]", text)
        require(match is not None, "unsupported join reference")
        alias, column = (part.replace("]]", "]") for part in match.groups())
        require(alias == nodes[parent].get("alias", parent), "join operand alias mismatch")
        return position(table, column)

    keys = []
    for clause in clauses:
        require(set(clause) == {"clauseType", "leftExp", "operator", "rightExp"},
                "unsupported join clause configuration")
        require(clause.get("clauseType") == 0 and clause.get("operator") == "=",
                "only explicit equality join clauses are supported")
        keys.append((bound_reference(clause.get("leftExp"), parents[0], left),
                     bound_reference(clause.get("rightExp"), parents[1], right)))
    fields = node.get("fields")
    require(isinstance(fields, list) and bool(fields), "Join fixture requires fields")
    selected = []
    for field in fields:
        require(field.get("inputNode") in parents and "exp" not in field,
                "Join fixture requires a direct field binding")
        require(field.get("hidden") is not True and field.get("invalid") is not True,
                "hidden or invalid Join fixture fields are unsupported")
        side = parents.index(field["inputNode"])
        selected.append((side, position((left, right)[side], field.get("inputField"))))
    rows = []
    for first in left.rows:
        matches = [second for second in right.rows if all(
            first[li] is not None and second[ri] is not None and first[li] == second[ri]
            for li, ri in keys)]
        if not matches:
            matches = [(None,) * len(right.columns)]
        for second in matches:
            rows.append(tuple((first, second)[side][index] for side, index in selected))
    return Table(tuple(field["name"] for field in fields), tuple(rows))


def union(tables, node, parents):
    """Bounded explicit-map projection over unique ASCII fixture identifiers."""
    aliases = [parent["alias"].upper() for parent in parents]
    mappings = {}
    for mapping in node["unionMapArray"]:
        if mapping.get("visible", True) is False:
            continue
        cells = mapping["values"]
        require(len(cells) == len(tables), "unsupported Union map width")
        first = next((i for i, cell in enumerate(cells) if cell), None)
        if first is not None:
            key = (aliases[first], cells[first].upper())
            require(key not in mappings, "ambiguous Union fixture binding")
            mappings[key] = cells

    fields = [field for field in node["fields"] if not field.get("hidden")]
    rows = []
    for branch, table in enumerate(tables):
        parent_fields = parents[branch]["fields"]
        require(tuple(f["name"] for f in parent_fields) == table.columns,
                "Union fixture needs the exact upstream projected schema")
        projection = []
        for field in fields:
            require(not field.get("exp") and not field.get("invalid"), "unsupported Union field")
            cells = mappings[(field["inputNode"].upper(), field["inputField"].upper())]
            cell = cells[branch]
            index = position(table, cell) if cell else None
            source_type = parent_fields[index]["dataType"] if index is not None else None
            target = field["dataType"]
            require(target in ("C", "I", "N") and
                    (source_type in (None, target) or (source_type, target) == ("I", "N")),
                    "unsupported Union conversion")
            projection.append((index, target))
        for record in table.rows:
            output = []
            for index, target in projection:
                value = record[index] if index is not None else None
                if target == "N" and type(value) is int:
                    value = Decimal(value)
                output.append(value)
            rows.append(tuple(output))
    require(node["unionType"] in ("Union", "UnionAll"), "unsupported set operation")
    if node["unionType"] == "Union":
        rows = list(dict.fromkeys(rows))
    return Table(tuple(field["name"] for field in fields), tuple(rows))


def evaluate(wire, inputs):
    """Execute supported generated operations over supplied synthetic data only."""
    nodes = wire.get("dataFlow", {}).get("nodes")
    require(isinstance(nodes, dict), "wire fixture needs nodes")
    completed, active = {}, set()

    def build(key):
        if key in completed:
            return completed[key]
        require(key not in active and key in nodes, "cyclic or missing fixture node")
        active.add(key)
        node = nodes[key]
        kind = node.get("type")
        require(kind in NODE_KEYS, f"unsupported synthetic fixture node {kind!r}")
        require(set(node) <= COMMON_NODE_KEYS | NODE_KEYS[kind],
                "unsupported fixture node configuration, including filters")
        require(node.get("id") == key, "fixture node id differs from its key")
        if kind in ("ModelTable", "FileInput"):
            reference = name(node.get("moduleTablePath") if kind == "ModelTable" else node.get("fileName"))
            table = inputs.get(reference, inputs.get(Path(reference).stem))
            require(isinstance(table, Table), "fixture source is missing")
            require(tuple(field["name"] for field in node.get("fields", [])) == table.columns,
                    "fixture source schema differs from supplied data")
            require(all("exp" not in field for field in node["fields"]),
                    "source fixture expressions are unsupported")
            require(all(field.get("hidden") is not True and field.get("invalid") is not True
                        for field in node["fields"]),
                    "hidden or invalid source fixture fields are unsupported")
        else:
            parents = node.get("inputNodes")
            require(isinstance(parents, list) and bool(parents), "fixture node has no input")
            if kind == "Union":
                table = union([build(p) for p in parents], node, [nodes[p] for p in parents])
            elif kind == "Join":
                require(len(parents) == 2, "Join fixture needs two inputs")
                table = join(build(parents[0]), build(parents[1]), node, nodes)
            else:
                require(len(parents) == 1, "fixture node needs one input")
                table = build(parents[0])
                if kind == "Select":
                    step_keys = {"AddField": {"type", "fields", "addField"},
                                 "RemoveField": {"type", "fields"},
                                 "Refactor": {"type", "fields", "refactor"}}
                    require(all(step.get("type") in step_keys
                                and set(step) == step_keys[step["type"]]
                                for step in node.get("steps", [])),
                            "unsupported fixture Select step configuration")
                    additions = {step["addField"]["name"]: step["addField"]
                                 for step in node.get("steps", []) if step.get("type") == "AddField"}
                    require(all("exp" not in field or (
                        field.get("name") in additions
                        and field["exp"] == additions[field["name"]].get("exp"))
                        for field in node.get("fields", [])),
                        "saved Select expressions need their matching explicit AddField")
                    table = saved_overrides(select(table, node.get("steps", [])), node.get("fields"))
                elif kind == "Output":
                    require(all("exp" not in field for field in node.get("fields", [])),
                            "Output fixture expressions are unsupported")
                    table = saved_overrides(table, node.get("fields"))
                elif kind == "Agg":
                    table = aggregate(table, node, nodes[parents[0]])
                else:
                    raise UnsupportedRefresh(f"unsupported synthetic fixture node {kind!r}")
        active.remove(key)
        completed[key] = table
        return table

    return build("default")


def compare_raw(columns, rows, expected):
    """Compare raw positional values; do not select, rename, cast or reorder."""
    required = tuple(expected["columns"])
    require(len(required) == len(set(required)), "independent expected columns are duplicated")
    if tuple(columns) != required:
        raise SyntheticMismatch("columns", f"expected {required!r}, got {tuple(columns)!r}")
    types = expected["types"]
    require(len(types) == len(required) and all(kind in ("I", "N", "C") for kind in types),
            "invalid independent expected types")

    def normalized(values, actual):
        result = []
        for row in values:
            if len(row) != len(required):
                if actual:
                    raise SyntheticMismatch("width", "raw row does not match its columns")
                raise UnsupportedRefresh("independent expected row has wrong width")
            typed = []
            for value, kind in zip(row, types):
                if value is None:
                    typed.append(("null",))
                elif kind == "I" and type(value) is int:
                    typed.append(("I", value))
                elif kind == "N" and (type(value) is int or isinstance(value, Decimal)):
                    number = Decimal(value)
                    require(number.is_finite(), "non-finite synthetic input")
                    typed.append(("N", number))
                elif kind == "C" and isinstance(value, str):
                    typed.append(("C", value))
                elif actual:
                    raise SyntheticMismatch("type", f"{value!r} does not satisfy {kind}")
                else:
                    raise UnsupportedRefresh("independent expected value has wrong type")
            result.append(tuple(typed))
        return Counter(result)

    required_values = normalized(expected["rows"], False)
    if normalized(rows, True) != required_values:
        raise SyntheticMismatch("values", "raw values, NULLs or multiplicities differ")


def require_integer_count_metadata(wire):
    """Assert the CF-01 integer declaration independently from returned values."""
    nodes = wire["dataFlow"]["nodes"]
    counts = set()

    def check_field(field, path):
        if field.get("dataType") != "I":
            raise SyntheticMismatch("metadata", f"{path}/dataType must be I")
        if type(field.get("length")) is not int or field["length"] != 19:
            raise SyntheticMismatch("metadata", f"{path}/length must be integer 19")
        if type(field.get("decimal")) is not int or field["decimal"] != 0:
            raise SyntheticMismatch("metadata", f"{path}/decimal must be integer 0")
        if field.get("isDimension") is not False:
            raise SyntheticMismatch("metadata", f"{path}/isDimension must be false")

    for key, node in nodes.items():
        if node.get("type") == "Agg":
            local_counts = set()
            for index, field in enumerate(node["fields"]):
                if field.get("aggType") == "COUNT":
                    local_counts.add(field["name"])
                    check_field(field, f"/dataFlow/nodes/{key}/fields/{index}")
            for array in ("dimensions", "measures"):
                for index, field in enumerate(node.get(array, [])):
                    if field.get("name") in local_counts:
                        check_field(field, f"/dataFlow/nodes/{key}/{array}/{index}")
            counts.update(local_counts)
    require(bool(counts), "fixture does not contain COUNT")
    for obj, prefix, arrays in ((wire, "", ("dimensions", "measures")),
                               (nodes["default"], "/dataFlow/nodes/default", ("fields",))):
        present = set()
        for array in arrays:
            for index, field in enumerate(obj.get(array, [])):
                if field.get("name") in counts:
                    present.add(field["name"])
                    check_field(field, f"{prefix}/{array}/{index}")
        if present != counts:
            raise SyntheticMismatch("metadata", f"{prefix or '/'} is missing declared COUNT outputs")
    for array in ("dimensions", "measures"):
        for index, field in enumerate(nodes["default"].get(array, [])):
            if field.get("name") in counts:
                check_field(field, f"/dataFlow/nodes/default/{array}/{index}")
