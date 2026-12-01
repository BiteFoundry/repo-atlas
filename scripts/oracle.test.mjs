import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { after, test } from 'node:test';
import { main, makeIndex, resolveCallee } from './oracle.mjs';

const resolved = (id, name) => ({ resolved_path: { id, path: name, args: null } });
const ref = (type, is_mutable = false) => ({ borrowed_ref: { type, is_mutable, lifetime: "'a" } });
const args = type => ({ angle_bracketed: { args: [{ type }], constraints: [] } });
const file = 'lib.rs';
const functions = ['caller', 'callee', 'value', 'borrowed', 'mutable', 'nested', 'convert', 'eq', 'defaulted']
  .map((name, i) => ({ name, id: name, file, line: i + 1, code: 'fn ' + name + '() {}' }));
const items = Object.fromEntries(functions.map(fn => [fn.id, {
  name: fn.name, crate_id: 0, inner: { function: { has_body: true } },
  span: { filename: file, begin: [fn.line, 1], end: [fn.line, fn.code.length + 1] },
}]));
const entry = (kind, crate_id, ...path) => ({ kind, crate_id, path });
const wrap = resolved('T', 'T');
const doc = {
  root: 'root',
  paths: {
    caller: entry('function', 0, 'fixture', 'caller'), callee: entry('function', 0, 'fixture', 'callee'),
    T: entry('struct', 0, 'fixture', 'T'),
    U: entry('struct', 0, 'fixture', 'left', 'U'),
    Pick: entry('trait', 0, 'fixture', 'Pick'), Other: entry('trait', 0, 'fixture', 'other', 'Pick'),
    PartialEq: entry('trait', 1, 'core', 'cmp', 'PartialEq'),
  },
  index: { root: { name: 'fixture', crate_id: 0, inner: {} }, ...items },
};
doc.index.Pick = { crate_id: 0, inner: { trait: { items: [], generics: {
  params: [{ name: 'Rhs', kind: { type: { default: { generic: 'Self' } } } }],
} } } };
for (const [method, self, id, arg] of [
  ['value', wrap, 'Pick'], ['borrowed', ref(wrap), 'Pick'],
  ['mutable', ref(wrap, true), 'Pick'], ['nested', ref(ref(wrap)), 'Pick'],
  ['convert', wrap, 'Pick', { tuple: [resolved('U', 'U'), { primitive: 'bool' }] }],
  ['eq', wrap, 'PartialEq', ref({ primitive: 'str' })],
  ['defaulted', wrap, 'Pick', wrap],
]) {
  doc.index['impl_' + method] = { crate_id: 0, inner: { impl: {
    for: self, trait: { id, args: arg ? args(arg) : null }, items: [method], generics: { params: [] },
  } } };
}
function fixture() {
  const workspace = fs.mkdtempSync(path.join(os.tmpdir(), 'oracle-test-'));
  after(() => fs.rmSync(workspace, { recursive: true }));
  fs.writeFileSync(path.join(workspace, file), functions.map(fn => fn.code).join('\n'));
  const index = makeIndex(workspace, []), context = index.addDoc(doc);
  return { workspace, resolve: raw => resolveCallee(raw, context, index) };
}
const { workspace, resolve } = fixture();
test('trait impl lookup preserves each reference layer and mutability', () => {
  for (const [self, method] of [['T', 'value'], ["&'static T", 'borrowed'], ['&mut T', 'mutable'], ['&&T', 'nested']]) {
    assert.equal(resolve(`<${self} as Pick>::${method}`), `lib.rs:${functions.find(fn => fn.id === method).line}:${method}`);
  }
  assert.equal(resolve('<&T as Pick>::value'), undefined);
  assert.equal(resolve('<T as Pick>::borrowed'), undefined);
});
test('one impl still needs matching trait and args, including explicit defaults', () => {
  assert.equal(resolve('<T as Pick<(left::U, bool)>>::convert'), 'lib.rs:7:convert');
  for (const trait of ['Pick', 'Pick<(right::U, bool)>', 'other::Pick<(left::U, bool)>']) {
    assert.equal(resolve(`<T as ${trait}>::convert`), undefined);
  }
  assert.equal(resolve('<T as Pick>::defaulted'), 'lib.rs:9:defaulted');
});
test('external PartialEq blanket impl is separate from the value impl', () => {
  assert.equal(resolve('<T as std::cmp::PartialEq<&str>>::eq'), 'lib.rs:8:eq');
  assert.equal(resolve('<&T as std::cmp::PartialEq<&str>>::eq'), undefined);
});
test('deleting either endpoint from the atlas leaves the denominator intact', t => {
  const input = path.join(workspace, 'atlas.json'), mir = path.join(workspace, 'fixture.mir');
  fs.writeFileSync(mir, 'fn caller() -> () {\n    let mut _0: (); // return place in scope 0 at lib.rs:1:13: 1:13\n    _0 = callee() -> [return: bb1, unwind continue];\n}\n');
  const log = t.mock.method(console, 'log', () => {});
  for (const [drop, unmapped] of [[null, '0 (호출자 0, 피호출자 0)'], ['caller', '1 (호출자 1, 피호출자 0)'], ['callee', '1 (호출자 0, 피호출자 1)']]) {
    fs.writeFileSync(input, JSON.stringify({ schema: 'repo-atlas/1', base: {
      functions: functions.filter(fn => fn.id !== drop), edges: [{ from: 'caller', to: 'callee' }],
    } }));
    assert.equal(main({ paths: [workspace, input] }, function* (_workspace, _settings, index) {
      yield { file: mir, context: index.addDoc(doc) };
    }), drop ? 1 : 0);
    assert.equal(log.mock.calls.at(-1).arguments[0], `직접 호출 쌍 1, 지도에 있음 ${drop ? 0 : 1}, 누락 0, unmapped 쌍 ${unmapped}`);
  }
});
