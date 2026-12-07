// Replay three original BI methods. No production source is distributed.
// Usage: node scripts/union_designer_probe.mjs /path/to/bi
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { stripTypeScriptTypes } from 'node:module';
import vm from 'node:vm';
import {readFileSync, statSync} from 'node:fs';
import {createHash} from 'node:crypto';

const commit = '0b09a0845e3e4b63febefedfecd5c657037c5729';
const file = 'com.succez.bi/web/static-file/dw/dataflow/nodeimpl.ts';
const location = process.argv[2];
const bytes = statSync(location).isDirectory()
    ? execFileSync('git', ['-C', location, 'show', commit + ':' + file], {maxBuffer: 4 * 1024 * 1024})
    : readFileSync(location);
const hash = createHash('sha1').update('blob ' + bytes.length + '\0').update(bytes).digest('hex');
assert.equal(hash, '876fe3d370b4827b4046792592c130888591fbfd');
const source = bytes.toString('utf8');
const lines = source.split(/\r?\n/);
function method(first, signature) {
    assert.ok(lines[first - 1].includes(signature), 'unexpected source signature: ' + signature);
    const end = lines.indexOf('\t\t\t}', first);
    assert.ok(end > first);
    return lines.slice(first - 1, end + 1).join('\n');
}
const code = lines.slice(2735, 2740).join('\n') + '\n(class UnionProbe {\n' +
    [method(3026, 'sortUnionMapArray('), method(3065, 'updateUnionMapArray('),
     method(3130, 'getFields(')].join('\n') + '\n})';
const Probe = vm.runInNewContext(stripTypeScriptTypes(code), {
    FieldDataType: Object.fromEntries(Array.from('INDPTMC', k => [k, k])),
    DwTableReadyState: {Error: 'Error'}, clone: structuredClone,
});
async function run(names, kinds, maps) {
    const probe = new Probe();
    probe.nodeInfo = {unionMapArray: structuredClone(maps)};
    const parents = names.map((name, i) => {
        const field = {fieldInfo: {name, dataType: kinds[i], length: i ? 40 : 8},
                       isHidden: () => false, getName: () => name};
        return {getAlias: () => ['left', 'right'][i], getFields: () => ({
            getFields: () => [field],
            getField: key => key?.toUpperCase() === name.toUpperCase() ? field : undefined,
        })};
    });
    probe.node = {getInputNodes: () => parents};
    probe.waitMatchReady = () => Promise.resolve();
    const first = JSON.parse(JSON.stringify(await probe.getFields()));
    const rows = structuredClone(probe.nodeInfo.unionMapArray);
    const second = JSON.parse(JSON.stringify(await probe.getFields()));
    assert.deepEqual(second, first);
    assert.deepEqual(structuredClone(probe.nodeInfo.unionMapArray), rows);
    return first;
}
for (const [a,b,target] of [['I','N','N'],['D','P','P'],['D','T','T'],['I','C','C']]) {
    for (const kinds of [[a,b],[b,a]]) {
        const fields = await run(['Value','Value'], kinds, [{visible:true, values:['VALUE','VALUE']}]);
        assert.deepEqual(fields.map(f => [f.name,f.inputNode,f.inputField,f.dataType,f.length]),
                         [['Value','left','Value',target,40]]);
    }
}
const split = await run(['Key','Key'], ['C','C'], [
    {visible:true,values:['KEY',null]}, {visible:true,values:[null,'KEY']}]);
assert.deepEqual(split.map(f => [f.name,f.inputNode]), [['Key','left'],['Key(1)','right']]);
const doubled = await run(['Key','Key'], ['C','C'], [{visible:true,values:['Key','Key']}]);
assert.deepEqual(doubled.map(f => f.name), ['Key','Key(1)']);
assert.deepEqual(await run(['Key','Key'], ['C','C'], [{values:['KEY','KEY']}]), []);
console.error('11 original-method cases passed for two refreshes each at ' + commit);

// With a wire on stdin, drive getFields twice from its real inputs. Return the
// designer candidate fields and map rows. Model serialization is outside this probe.
if (process.argv.includes('--wire')) {
    const {readFileSync} = await import('node:fs');
    const nodes = JSON.parse(readFileSync(0, 'utf8')).dataFlow.nodes;
    const u = nodes.u;
    const probe = new Probe();
    probe.nodeInfo = u;
    const parents = u.inputNodes.map(id => {
        const n = nodes[id];
        const fields = n.fields.map(fieldInfo => ({
            fieldInfo, getName: () => fieldInfo.name, isHidden: () => !!fieldInfo.hidden,
        }));
        return {getAlias: () => n.alias, getFields: () => ({
            getFields: () => fields,
            getField: key => fields.find(f => f.getName().toUpperCase() === key?.toUpperCase()),
        })};
    });
    probe.node = {getInputNodes: () => parents};
    probe.waitMatchReady = () => Promise.resolve();
    const stages = [];
    for (let i = 0; i < 2; i++) {
        stages.push({fields: await probe.getFields(), mappings: structuredClone(u.unionMapArray)});
    }
    console.log(JSON.stringify(stages));
}
