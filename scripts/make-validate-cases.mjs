// Writes fixtures/validate/cases.json: a small valid atlas and one broken copy per issue code,
// each with the codes the validator must report, in order. Expectations are written here by hand;
// cargo test (crates/atlas-model/tests/golden_validate.rs) runs the validator against them.
// usage: node scripts/make-validate-cases.mjs
import { writeFileSync, mkdirSync } from 'node:fs';
import { bodyHash } from './lib/hash.mjs';

const fn = (id, name, crate, code) => ({ id, symbol: 'rust-analyzer cargo mini 0.1.0 ' + id + '().', name, crate, file: 'src/' + crate + '.rs', line: 1, summary: name + ' 함수', code, hash: bodyHash(code) });
const mini = () => ({
  schema: 'repo-atlas/1',
  repo: { name: 'mini', version: '0.1.0' },
  crates: [{ id: 'a', name: 'mini-a' }, { id: 'b', name: 'mini-b' }],
  base: {
    commit: { sha: 'aaaaaaa', title: 'base', mergedAt: '2026-01-01' },
    functions: [fn('h', 'handle', 'a', 'fn handle() { work(); }'), fn('w', 'work', 'a', 'fn work() { util(); }'), fn('u', 'util', 'b', 'fn util() {}')],
    edges: [{ from: 'h', to: 'w', kind: 'call' }, { from: 'w', to: 'u', kind: 'call' }],
    commands: [{ id: 'run', group: 'cli', verb: 'run', label: 'mini run', root: 'h', reg: 'src/main.rs:1' }],
  },
  commits: [{ sha: 'bbbbbbb', title: 'work twice', mergedAt: '2026-01-02', files: [{ path: 'src/a.rs', add: 1, del: 1 }],
    delta: { functions: { modified: [fn('w', 'work', 'a', 'fn work() { util(); util(); }')] } } }],
  tests: [{ name: 'work_calls_util', crate: 'a', kind: 'unit', entry: ['w'] }],
  couplings: [{ id: 'g', label: 'work/util', functions: ['w', 'u'] }],
  policy: { fullRunPaths: ['(^|/)Cargo\\.toml$'] },
  ui: { start: { command: 'run', function: 'w' } },
});

const C = [];
const add = (name, mutate, errors = [], warnings = [], infos = []) => { const data = mini(); mutate(data); C.push({ name, expect: infos.length ? { errors, warnings, infos } : { errors, warnings }, data }); };
const delta = d => d.commits[0].delta;
const F = d => d.base.functions;

add('ok', () => {});
// errors
add('schema_mismatch', d => { d.schema = 'repo-atlas/2'; }, ['schema_mismatch']);
add('repo_name_missing', d => { delete d.repo.name; }, ['repo_name_missing']);
add('repo_lang_invalid', d => { d.repo.lang = 'cobol'; }, ['repo_lang_invalid']);
add('repo.lang cpp', d => { d.repo.lang = 'cpp'; }, []);
add('field_type_invalid (repo.lang)', d => { d.repo.lang = 3; }, ['field_type_invalid']);
add('crate_duplicate', d => { d.crates.push({ id: 'a', name: 'mini-a2' }); }, ['crate_duplicate']);
add('crate_name_missing', d => { d.crates[1].name = ''; }, ['crate_name_missing']);
add('base_commit_missing', d => { delete d.base.commit.sha; }, ['base_commit_missing']);
add('fn_field_missing', d => { delete F(d)[1].file; }, ['fn_field_missing']);
add('id_numeric', d => { F(d).push(fn('42', 'answer', 'b', 'fn answer() {}')); d.base.edges.push({ from: 'w', to: '42', kind: 'call' }); }, ['id_numeric']);
add('fn_line_not_int', d => { F(d)[1].line = 1.5; }, ['fn_line_not_int']);
add('fn_crate_unknown', d => { F(d)[2].crate = 'z'; }, ['fn_crate_unknown']);
add('fn_code_missing', d => { delete F(d)[2].code; }, ['fn_code_missing']);
add('fn_hash_mismatch', d => { F(d)[2].hash = '0000000000000000'; }, ['fn_hash_mismatch']);
add('fn_duplicate', d => { F(d).push(Object.assign({}, F(d)[2])); }, ['fn_duplicate']);
add('edge_from_unknown', d => { d.base.edges.push({ from: 'x', to: 'u', kind: 'call' }); }, ['edge_from_unknown']);
add('edge_to_unknown', d => { d.base.edges.push({ from: 'h', to: 'x', kind: 'call' }); }, ['edge_to_unknown']);
add('edge_kind_invalid', d => { d.base.edges[1].kind = 'jump'; }, ['edge_kind_invalid']);
add('edge_conf_invalid', d => { d.base.edges[1].conf = 'maybe'; }, ['edge_conf_invalid']);
add('cmd_field_missing', d => { delete d.base.commands[0].verb; }, ['cmd_field_missing']);
add('cmd_root_unknown', d => { d.base.commands.push({ id: 'stop', group: 'cli', verb: 'stop', label: 'mini stop', root: 'x', reg: 'src/main.rs:2' }); }, ['cmd_root_unknown']);
add('cmd_duplicate', d => { d.base.commands.push(Object.assign({}, d.base.commands[0])); }, ['cmd_duplicate']);
add('cmd_none', d => { d.base.commands = []; delete d.ui; }, ['cmd_none'], ['fn_unreachable']);
add('commit_sha_invalid', d => { d.commits[0].sha = 'aaaaaaa'; }, ['commit_sha_invalid']);
add('commit_files_invalid', d => { d.commits[0].files[0].add = '1'; }, ['commit_files_invalid']);
add('delta_fn_add_exists', d => { delta(d).functions.added = [fn('h', 'handle', 'a', 'fn handle() {}')]; }, ['delta_fn_add_exists']);
add('delta_fn_mod_unknown', d => { delta(d).functions.modified.push(fn('x', 'ghost', 'a', 'fn ghost() {}')); }, ['delta_fn_mod_unknown']);
add('delta_fn_del_unknown', d => { delta(d).functions.removed = ['x']; }, ['delta_fn_del_unknown']);
add('delta_edge_del_unknown', d => { delta(d).edges = { removed: [{ from: 'h', to: 'u' }] }; }, ['delta_edge_del_unknown']);
add('delta_cmd_add_exists', d => { delta(d).commands = { added: [Object.assign({}, d.base.commands[0])] }; }, ['delta_cmd_add_exists']);
add('delta_cmd_del_unknown', d => { delta(d).commands = { removed: ['zz'] }; }, ['delta_cmd_del_unknown']);
add('cmd_root_vanished', d => { delta(d).functions.removed = ['h']; }, ['cmd_root_vanished']);
add('test_name_missing', d => { d.tests[0].name = ''; }, ['test_name_missing']);
add('test_since_unknown', d => { d.tests[0].since = 'ccccccc'; }, ['test_since_unknown']);
add('test_entry_unknown', d => { d.tests[0].entry = ['x']; }, ['test_entry_unknown']);
add('coupling_fn_unknown', d => { d.couplings[0].functions.push('x'); }, ['coupling_fn_unknown']);
add('policy_regex_invalid (syntax)', d => { d.policy.fullRunPaths.push('(unclosed'); }, ['policy_regex_invalid']);
add('policy_regex_invalid (lookbehind)', d => { d.policy.fullRunPaths.push('(?<=src/)lib\\.rs$'); }, ['policy_regex_invalid']);
add('policy_regex_invalid (backreference)', d => { d.policy.fullRunPaths.push('(a)\\1'); }, ['policy_regex_invalid']);
add('ui_start_cmd_unknown', d => { d.ui.start.command = 'zz'; }, ['ui_start_cmd_unknown']);
add('ui_start_fn_unknown', d => { d.ui.start.function = 'x'; }, ['ui_start_fn_unknown']);
add('field_unknown (function)', d => { F(d)[1].owner = 'team-a'; }, ['field_unknown']);
add('field_unknown (root and commit)', d => { d.extra = 1; d.commits[0].delta.functions.modified[0].hub = { callers: 3, sites: [] }; }, ['field_unknown', 'field_unknown']);
add('field_unknown (numeric key first)', d => { d.ui.zz = 1; d.ui['7'] = 1; }, ['field_unknown', 'field_unknown']);
add('field_type_invalid (optional field)', d => { F(d)[1].keywords = 'k'; }, ['field_type_invalid']);
add('field_type_invalid (array item)', d => { d.ui.samples = ['a', 3]; }, ['field_type_invalid']);
add('field_type_invalid (negative number)', d => { d.commits[0].pr = -1; }, ['field_type_invalid']);
add('field_type_invalid (null is absent)', d => { F(d)[1].note = null; d.commits[0].pr = null; }, []);
add('field_missing (coupling label)', d => { delete d.couplings[0].label; }, ['field_missing']);
add('field_missing (crate id)', d => { delete d.crates[1].id; }, ['fn_crate_unknown', 'field_missing']);
add('fn_line_not_int (negative)', d => { F(d)[1].line = -1; }, ['fn_line_not_int']);
add('commit_files_invalid (negative)', d => { d.commits[0].files[0].del = -2; }, ['commit_files_invalid']);
// warnings
add('fn_symbol_missing', d => { delete F(d)[2].symbol; }, [], ['fn_symbol_missing']);
add('fn_summary_missing', d => { delete F(d)[2].summary; }, [], ['fn_summary_missing']);
add('cmd_reg_missing', d => { delete d.base.commands[0].reg; }, [], ['cmd_reg_missing']);
add('commit_title_missing', d => { delete d.commits[0].title; }, [], ['commit_title_missing']);
add('test_entry_empty', d => { d.tests[0].entry = []; }, [], ['test_entry_empty']);
add('fn_unreachable', d => { F(d).push(fn('o', 'orphan', 'b', 'fn orphan() {}')); }, [], ['fn_unreachable']);
// a method of a trait from outside the workspace (libTrait) and what only it reaches: library code calls them
add('fn_library_called', d => {
  F(d).push(Object.assign(fn('d', 'Item::fmt', 'b', 'fn fmt(&self) { show(); }'), { libTrait: 'core::fmt::Display' }), fn('s', 'show', 'b', 'fn show() {}'));
  d.base.edges.push({ from: 'd', to: 's', kind: 'call' });
}, [], [], ['fn_library_called']);
add('fn_unreachable beside fn_library_called', d => {
  F(d).push(Object.assign(fn('d', 'Item::fmt', 'b', 'fn fmt(&self) {}'), { libTrait: 'core::fmt::Display' }), fn('o', 'orphan', 'b', 'fn orphan() {}'));
}, [], ['fn_unreachable'], ['fn_library_called']);
add('field_type_invalid (libTrait)', d => { F(d).push(Object.assign(fn('d', 'Item::fmt', 'b', 'fn fmt(&self) {}'), { libTrait: 7 })); }, ['field_type_invalid'], ['fn_unreachable']);
// stage 1 optional refactoring metadata fields
add('stage1 optional metadata ok', d => {
  d.snapshot = { id: 'P4:14679153', label: 'post-fix', toolVersion: '0.2.0' };
  Object.assign(F(d)[0], {
    endLine: 10,
    unresolvedCalls: 0,
    indirectCalls: 0,
    meta: {
      access: 'public',
      qualifiers: ['virtual', 'const'],
      declSite: { file: 'include/a.h', line: 4, col: 3 },
      overrides: [{ symbol: 'c:@S@Base@F@handle#', name: 'Base::handle' }],
    },
  });
  d.base.edges[0].sites = [{ line: 3, col: 5 }];
}, []);
add('field_type_invalid (snapshot and stage1 metadata)', d => {
  d.snapshot = { id: 123 };
  F(d)[0].endLine = '10';
  F(d)[0].meta = { overrides: [{ symbol: 'u', name: 7 }] };
  d.base.edges[0].sites = [{ line: 'bad' }];
}, ['field_type_invalid', 'field_type_invalid', 'field_type_invalid', 'field_type_invalid']);
add('stage2a valid fields', d => {
  d.compileConfig = { target: 'x86_64-linux-gnu', stds: ['cpp:c++17'], defines: ['NDEBUG'], defineSets: 1 };
  F(d)[0].partial = true;
  d.base.edges[0].candidates = 3;
}, []);
add('field_type_invalid (stage2a fields)', d => {
  d.compileConfig = { defineSets: -1 };
  F(d)[0].partial = 'yes';
  d.base.edges[0].candidates = 'many';
}, ['field_type_invalid', 'field_type_invalid', 'field_type_invalid']);
add('stage2b surfaces valid', d => {
  d.surfaces = [{ kind: 'tcl_command', name: 'report_timing', handlers: ['h'], reg: 'src/a.rs:1', detail: 'cmd' }];
}, []);
add('field_type_invalid (surfaces)', d => {
  d.surfaces = [{ kind: 1, name: 'x', handlers: [2] }];
}, ['field_type_invalid', 'field_type_invalid']);
// an edge added before its target exists stays in the list and is not reported as removable twice
add('edge_to_unknown, then added', d => {
  delta(d).edges = { added: [{ from: 'w', to: 'late', kind: 'call' }] };
  d.commits.push({ sha: 'ccccccc', title: 'add late', files: [], delta: { functions: { added: [fn('late', 'late', 'b', 'fn late() {}')] }, edges: { removed: [{ from: 'w', to: 'late' }] } } });
}, ['edge_to_unknown']);
add('edge removed after its target was removed', d => {
  delta(d).functions.removed = ['u'];
  d.commits.push({ sha: 'ccccccc', title: 'drop edge', files: [], delta: { edges: { removed: [{ from: 'w', to: 'u' }] } } });
  d.couplings = [];
}, ['delta_edge_del_unknown']);
// the state chart (DATA-SCHEMA 11장): mini with a two-state chart
const sc = () => ({
  name: 'Mini',
  variables: [{ name: 'phase', maps: ['mini::Phase'] }],
  states: [{ id: '1', label: 'phase = "idle"', init: true }, { id: '2', label: 'phase = "busy"' }],
  transitions: [{ from: '1', to: '2', action: 'Start' }, { from: '2', to: '1', action: 'Stop' }],
  actions: [{ name: 'Start', functions: ['h', 'w'] }, { name: 'Stop', functions: ['u'], note: 'util이 상태를 되돌림' }],
  invariants: [{ name: 'TypeOK', functions: ['u'], tests: ['work_calls_util'] }],
  bug: { invariant: 'TypeOK', states: ['1', '2', '1'], actions: ['Start', 'Stop'] },
});
const addSc = (name, mutate, errors = [], warnings = []) => add(name, d => { d.statechart = sc(); mutate(d.statechart, d); }, errors, warnings);
addSc('statechart ok', () => {});
addSc('sc_state_duplicate', s => { s.states.push({ id: '2', label: 'again' }); }, ['sc_state_duplicate']);
addSc('sc_state_unknown', s => { s.transitions[1].to = '9'; s.bug = undefined; }, ['sc_state_unknown']);
addSc('sc_action_duplicate', s => { s.actions.push({ name: 'Stop', functions: ['w'] }); }, ['sc_action_duplicate']);
addSc('sc_action_unknown', s => { s.transitions.push({ from: '1', to: '1', action: 'Jump' }); }, ['sc_action_unknown']);
addSc('sc_fn_unknown', s => { s.actions[0].functions.push('x'); s.invariants[0].functions.push('y'); }, ['sc_fn_unknown', 'sc_fn_unknown']);
addSc('sc_fn_unknown (removed function still known)', (s, d) => { delta(d).functions.removed = ['u']; }, []);
addSc('sc_test_unknown', s => { s.invariants[0].tests = ['no_such_test']; }, ['sc_test_unknown']);
addSc('sc_bug_invalid (step)', s => { s.bug.actions = ['Stop', 'Stop']; }, ['sc_bug_invalid']);
addSc('sc_bug_invalid (lengths and invariant)', s => { s.bug.states.pop(); s.bug.invariant = 'Other'; }, ['sc_bug_invalid', 'sc_bug_invalid']);
addSc('sc_init_missing', s => { delete s.states[0].init; }, [], ['sc_init_missing']);
addSc('sc_action_unmapped', s => { s.actions[1].functions = []; s.actions[1].note = 'TLA+ 쪽 환경 동작'; }, [], ['sc_action_unmapped']);
addSc('field_missing (statechart)', s => { delete s.transitions; s.bug = undefined; }, ['field_missing']);
addSc('field_unknown (statechart)', s => { s.states[0].color = 'red'; }, ['field_unknown']);
addSc('field_type_invalid (statechart)', s => { s.states[0].init = 'yes'; s.actions[0].functions = ['h', 3]; }, ['field_type_invalid', 'field_type_invalid'], ['sc_init_missing']);
add('refs ok', d => {
  d.refs = {
    symbols: [{ symbol: 'c:@S@Foo@FI@x', name: 'Foo::x', kind: 'field', file: 'src/a.h', line: 7 }],
    byFn: { h: [{ sym: 0, access: 3, lines: [12] }] },
  };
  F(d)[0].semHash = '0123456789abcdef';
  F(d)[0].semLines = 12;
  F(d)[0].depHash = 'fedcba9876543210';
}, []);
add('ref_sym_unknown', d => {
  d.refs = {
    symbols: [],
    byFn: { h: [{ sym: 0, access: 1, lines: [12] }] },
  };
}, ['ref_sym_unknown']);
add('no_code ok', d => {
  d.noCode = true;
  F(d)[0].code = '';
  F(d)[0].signature = 'fn h()';
  F(d)[0].metrics = { cyclomatic: 1, maxNesting: 0, params: 0 };
}, []);
add('no_code bad hash', d => {
  d.noCode = true;
  F(d)[0].code = '';
  F(d)[0].hash = 'not-a-hex-hash';
}, ['fn_hash_mismatch']);
add('normal empty code fails without noCode', d => {
  F(d)[0].code = '';
}, ['fn_hash_mismatch']);
// several issues in one file, reported in check order
add('several', d => { F(d)[2].crate = 'z'; d.base.edges[1].kind = 'jump'; d.tests[0].since = 'ccccccc'; delete d.commits[0].title; },
  ['fn_crate_unknown', 'edge_kind_invalid', 'test_since_unknown'], ['commit_title_missing']);

mkdirSync(new URL('../fixtures/validate/', import.meta.url), { recursive: true });
writeFileSync(new URL('../fixtures/validate/cases.json', import.meta.url), JSON.stringify({
  about: 'One small atlas per validator issue code. expect lists the codes in the order the validator reports them.',
  cases: C }, null, 1) + '\n');
console.log('cases ' + C.length);
