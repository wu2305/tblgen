"""Run separately with BI_SOURCE_ROOT at the documented git commit and Node >= 24."""
import copy
import json
import os
from pathlib import Path
import subprocess
import unittest

from test_union_semantics import UnionSemantics, field, model
from author_output_refresh_oracle import Table
from save_consistency import compare_wire
from save_consistency_oracle import compare_raw, evaluate


class DesignerReplay(unittest.TestCase):
    setUp = UnionSemantics.setUp
    cli = UnionSemantics.cli

    def test_actual_candidate_refresh_preserves_rows_and_consumer(self):
        spec = model(consumer=False)
        a, b, union, output = spec['nodes']
        for parent, kind, width in ((a, 'I', 8), (b, 'N', 40)):
            parent['fields'] = [field('Qty', kind, length=width)]
        union['fields'] = [field('Qty', 'N', inputNode='a', inputField='Qty', length=40)]
        union['config']['unionMapArray'] = [{'visible': True, 'values': ['QTY', 'QTY']}]
        data = {'A': Table(('Qty',), ((2,), (2,), (None,))),
                'B': Table(('Qty',), ((3,), (None,)))}
        expected = {'columns': ['Qty'], 'types': ['N'], 'rows': [[2],[2],[None],[3],[None]]}
        wire = self.cli('gen', spec, 'before.json')
        run = subprocess.run(['node', Path(__file__).with_name('union_designer_probe.mjs'),
                              os.environ['BI_SOURCE_ROOT'], '--wire'], input=json.dumps(wire),
                             capture_output=True, text=True)
        self.assertEqual(run.returncode, 0, run.stderr)
        stages = json.loads(run.stdout)
        self.assertEqual(len(stages), 2)
        self.assertEqual(stages[0], stages[1])
        products = [wire]
        for stage in stages:
            refreshed = copy.deepcopy(spec)
            u = refreshed['nodes'][2]
            u['config']['unionMapArray'] = stage['mappings']
            self.assertEqual(len(stage['fields']), 1)
            # Compare the candidate contract independently from row equality.
            keys = ('name', 'inputNode', 'inputField', 'length', 'dataType')
            f = stage['fields'][0]
            self.assertEqual(tuple(f[k] for k in keys), ('Qty', 'a', 'Qty', 40, 'N'))
            u['fields'] = [{k: f[k] for k in keys} | {'isDimension': bool(f.get('isDimension'))}]
            products.append(self.cli('gen', refreshed, 'candidate.json'))
        for product in products:
            self.assertEqual(compare_wire(wire, product)['differences'], [])
            typed = self.cli('decompile', product, 'candidate.tbl')
            self.assertIn('nodes', typed)
            self.assertTrue(all('rawNode' not in n for n in typed['nodes']))
            again = self.cli('gen', typed, 'typed.json')
            self.assertEqual(compare_wire(product, again)['differences'], [])
            for candidate in (product, again):
                result = evaluate(candidate, data)
                compare_raw(result.columns, result.rows, expected)


if __name__ == '__main__':
    unittest.main(defaultTest='DesignerReplay')
