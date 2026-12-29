"""M2 synthetic Union semantics on real generated and typed-regenerated wire."""
import copy
from decimal import Decimal
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

from author_output_refresh_oracle import Table
from author_test_support import decode_json, resolve_binary
from save_consistency import compare_wire
from save_consistency_oracle import SyntheticMismatch, compare_raw, evaluate


# Source column order differs. The same LABEL has two independent branch bindings.
LONG = "abcdefghijklmnop"
DATA = {
    "A": Table(("LABEL", "QTY"), (("a", 2), ("a", 2), ("b", 2), (None, 0), (None, None))),
    "B": Table(("QTY", "LABEL"), ((Decimal("2.125"), LONG), (None, None))),
}
COLUMNS = ("RIGHT_LABEL", "AMOUNT", "LEFT_LABEL")
TYPES = ("C", "N", "C")
# Written from the input relation, independently of map rows or generated wire.
BAG = [(None, Decimal(2), "a")] * 2 + [
    (None, Decimal(2), "b"), (None, Decimal(0), None), (None, None, None),
    (LONG, Decimal("2.125"), None), (None, None, None),
]


def field(name, kind, **binding):
    return dict(name=name, dataType=kind, isDimension=kind == "C", **binding)


def model(operation="UnionAll", reverse=False, consumer=False):
    branches = ["b", "a"] if reverse else ["a", "b"]
    src = []
    for key, qty_kind, width in (("a", "I", 8), ("b", "N", 40)):
        fields = [field("LABEL", "C", length=width), field("QTY", qty_kind)]
        src.append(dict(key=key, alias=key, type="FileInput",
                        config={"fileName": key.upper()},
                        fields=fields if key == "a" else fields[::-1]))
    bindings = [{"b": "LABEL"}, {"a": "QTY", "b": "QTY"}, {"a": "LABEL"}]
    maps, fields = [], []
    for output, kind, binding in zip(COLUMNS, TYPES, bindings):
        first = next(key for key in branches if key in binding)
        fields.append(field(output, kind, inputField=binding[first], inputNode=first))
        maps.append({"visible": True, "values": [binding.get(key) for key in branches]})
    src.append(dict(key="u", alias="u", type="Union", inputs=branches, fields=fields,
                    config={"unionType": operation, "unionMapArray": maps[::-1]}))
    if consumer:
        src.append(dict(key="s", alias="s", type="Select", inputs=["u"], steps=[
            {"type": "RemoveField", "fields": ["LEFT_LABEL"]},
        ]))
    src.append(dict(key="out", alias="out", type="Output", inputs=["s" if consumer else "u"]))
    return {"format": 1, "properties": {"extractDataEnabled": False}, "nodes": src}


class UnionSemantics(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.directory = Path(tmp.name)
        self.compiler = resolve_binary(os.environ.get("TBLGEN"))

    def cli(self, op, document, filename):
        path = self.directory / filename
        path.write_text(json.dumps(document), encoding="utf8")
        proc = subprocess.run([self.compiler, op, path], capture_output=True, text=True)
        self.assertEqual(proc.returncode, 0, proc.stderr + proc.stdout)
        return decode_json(proc.stdout)

    def test_relational_laws_and_typed_roundtrip(self):
        for op in ("UnionAll", "Union"):
            for reverse in (False, True):
                for consumer in (False, True):
                    with self.subTest(op=op, reverse=reverse, consumer=consumer):
                        wire = self.cli("gen", model(op, reverse, consumer), "model.json")
                        typed = self.cli("decompile", wire, "model.tbl")
                        self.assertIn("nodes", typed)
                        self.assertTrue(all("rawNode" not in n for n in typed["nodes"]))
                        regenerated = self.cli("gen", typed, "typed.json")
                        diff = compare_wire(wire, regenerated)
                        self.assertEqual(diff["differences"], [])
                        expected = BAG if op == "UnionAll" else list(dict.fromkeys(BAG))
                        for stage in (wire, regenerated):
                            self.cli("check", stage, "stage.tbl")
                            result = evaluate(stage, DATA)
                            compare_raw(result.columns, result.rows, {
                                "columns": ("RIGHT_LABEL", "AMOUNT") if consumer else COLUMNS,
                                "types": TYPES[:2] if consumer else TYPES,
                                "rows": [r[:2] for r in expected] if consumer else expected,
                            })
                            amount = stage["dataFlow"]["nodes"]["u"]["fields"][1]
                            self.assertEqual(amount["dataType"], "N")
                            self.assertTrue(all(isinstance(r[1], Decimal)
                                                for r in result.rows if r[1] is not None))

    def test_exact_decimal_capacity_is_order_independent(self):
        values = {
            "A": (Decimal("-9999999999999999.99"),),
            "B": tuple(map(Decimal, ["999999999999.999999", "0.000001", "0.000002", "0.000002"])),
        }
        for op in ("Union", "UnionAll"):
            for reverse in (False, True):
                for precision, expected in ((18, 22), (8, 18)):
                    with self.subTest(op=op, reverse=reverse, precision=precision):
                        spec = model(op, reverse)
                        a, b, u, _ = spec["nodes"]
                        a["fields"] = [field("V", "N", length=precision, decimal=2)]
                        b["fields"] = [field("V", "N", length=18, decimal=6)]
                        u["fields"] = [field("V", "N", inputNode=u["inputs"][0], inputField="V")]
                        u["config"]["unionMapArray"] = [{"visible": True, "values": ["V", "V"]}]
                        wire = self.cli("gen", spec, "dec.json")
                        uf = wire["dataFlow"]["nodes"]["u"]["fields"][0]
                        self.assertEqual(uf["modifiedInfo"], {"length": expected, "decimal": 6})
                        typed = self.cli("decompile", wire, "dec.tbl")
                        rebuilt = self.cli("gen", typed, "typed-dec.json")
                        self.assertEqual(compare_wire(wire, rebuilt)["differences"], [])
                        rows = dict(values)
                        if precision == 8:
                            rows["A"] = (Decimal("-999999.99"),)
                        data = {k: Table(("V",), tuple((v,) for v in vs)) for k, vs in rows.items()}
                        for stage in (wire, rebuilt):
                            for node in ("u", "default"):
                                f = stage["dataFlow"]["nodes"][node]["fields"][0]
                                self.assertEqual((f["length"], f["decimal"]), (expected, 6))
                            report = self.cli("check", stage, "dec-check.tbl")["files"][0]
                            self.assertFalse(any(w["rule"] == "warn.union.precision.narrow" for w in report["warnings"]))
                            result = evaluate(stage, data)
                            expected_rows = list(rows["A"] + rows["B"])
                            if op == "Union":
                                expected_rows = list(dict.fromkeys(expected_rows))
                            self.assertCountEqual(result.rows, [(v,) for v in expected_rows])
                        if precision == 18:
                            u["fields"][0].update(length=18, decimal=6)
                            narrow = self.cli("gen", spec, "narrow.json")
                            self.assertEqual(narrow["dataFlow"]["nodes"]["u"]["fields"][0]["length"], 18)
                            warnings = self.cli("check", narrow, "narrow.tbl")["files"][0]["warnings"]
                            self.assertTrue(any(w["rule"] == "warn.union.precision.narrow" for w in warnings))

    def test_incomplete_and_unrepresentable_precision(self):
        spec = model()
        a, b, u, _ = spec["nodes"]
        a["fields"] = [field("V", "N", length=18, decimal=2)]
        b["fields"] = [field("V", "N", length=18)]
        u["fields"] = [field("V", "N", inputNode="a", inputField="V")]
        u["config"]["unionMapArray"] = [{"visible": True, "values": ["V", "V"]}]
        wire = self.cli("gen", spec, "unknown.json")
        self.assertNotIn("modifiedInfo", wire["dataFlow"]["nodes"]["u"]["fields"][0])
        checks = self.cli("check", wire, "unknown.tbl")["files"][0]
        self.assertIn("warn.union.precision.unknown", {w["rule"] for w in checks["warnings"]})
        a["fields"][0].update(length=2**64-1, decimal=0)
        b["fields"][0].update(length=18, decimal=6)
        path = self.directory / "overflow.json"
        path.write_text(json.dumps(spec))
        proc = subprocess.run([self.compiler, "gen", path], capture_output=True, text=True)
        self.assertNotEqual(proc.returncode, 0)
        self.assertIn("union.precision.overflow", proc.stderr + proc.stdout)

    def test_empty_branch_and_single_null_multiplicity(self):
        for op in ("Union", "UnionAll"):
            wire = self.cli("gen", model(op), "minimal.json")
            for left, right in ((0, 0), (0, 1), (1, 0), (1, 1), (2, 1)):
                with self.subTest(op=op, left=left, right=right):
                    inputs = {k: Table(DATA[k].columns, ((None, None),) * count)
                              for k, count in (("A", left), ("B", right))}
                    result = evaluate(wire, inputs)
                    count = left + right if op == "UnionAll" else int(left + right > 0)
                    compare_raw(result.columns, result.rows, {
                        "columns": COLUMNS, "types": TYPES, "rows": [(None, None, None)] * count,
                    })

    def test_designer_diagnostics_and_mapping_only_repair(self):
        spec = model()
        row = spec['nodes'][2]['config']['unionMapArray'][0]
        row['values'][0] = 'Label'
        del row['visible']
        wire = self.cli('gen', spec, 'case.json')
        report = self.cli('check', wire, 'before.tbl')['files'][0]
        required = {
            ('warn.union.refresh.mapcase', '/dataFlow/nodes/u/unionMapArray/0/values/0'),
            ('warn.union.refresh.visibility', '/dataFlow/nodes/u/unionMapArray/0/visible'),
        }
        self.assertTrue(required <= {(w['rule'], w['path']) for w in report['warnings']})
        row.update(visible=True, values=['LABEL', None])
        fixed = self.cli('gen', spec, 'fixed.json')
        warnings = self.cli('check', fixed, 'fixed.tbl')['files'][0]['warnings']
        self.assertFalse(any(w['rule'].startswith('warn.union.refresh.') for w in warnings))
        for product in (wire, fixed):
            data = evaluate(product, DATA)
            compare_raw(data.columns, data.rows, {'columns': COLUMNS, 'types': TYPES, 'rows': BAG})

    def test_legal_rebinding_and_operation_mutants(self):
        wire = self.cli("gen", model(), "model.json")
        for mutation in ("deduplicate", "crossfeed", "swapcolumns"):
            with self.subTest(mutation=mutation):
                changed = copy.deepcopy(wire)
                node = changed["dataFlow"]["nodes"]["u"]
                if mutation == "deduplicate":
                    node["unionType"] = "Union"
                elif mutation == "crossfeed":
                    # A second independent output now consumes B.LABEL too.
                    node["unionMapArray"][0]["values"][1] = "LABEL"
                else:
                    node["fields"].reverse()
                self.cli("check", changed, "mutated.tbl")
                self.assertEqual(compare_wire(wire, changed)["status"], "failed")
                result = evaluate(changed, DATA)
                with self.assertRaises(SyntheticMismatch):
                    compare_raw(result.columns, result.rows,
                                {"columns": COLUMNS, "types": TYPES, "rows": BAG})


if __name__ == "__main__":
    unittest.main()
