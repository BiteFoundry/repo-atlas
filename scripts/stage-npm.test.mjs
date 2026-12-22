#!/usr/bin/env node
// Verifies scripts/stage-npm.mjs + scripts/stage-npm-clang.mjs packaging layout, npm pack,
// and npm/repo-atlas/bin/run.js shim behavior (including bundled @bitefoundry/repo-atlas-clang-*).
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { gunzipSync, gzipSync } from 'node:zlib';
import {
  CLANG_PLATFORMS, PLATFORMS, clangVersion, inspectTarballModes, isExecutableEntry,
  normalizeTarballModes, npmPack, packAndVerify, stageAll, verifyTarballModes, workspaceVersion,
} from './stage-npm.mjs';
import { stageClangAll } from './stage-npm-clang.mjs';
import { diagnoseLaunchError } from '../npm/repo-atlas/bin/run.js';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'repo-atlas-npm-test-'));

function makeArchive(distDir, tag, p) {
  const folder = `repo-atlas-${tag}-${p.target}`;
  const stageDir = path.join(tmp, 'src', p.target);
  const inner = path.join(stageDir, folder);
  fs.mkdirSync(inner, { recursive: true });
  const isWin = p.os === 'win32';
  for (const bin of ['repo-atlas', 'atlas-harness']) {
    const file = path.join(inner, isWin ? `${bin}.exe` : bin);
    fs.writeFileSync(file, `dummy-${bin}-${p.target}\n`, 'utf8');
    if (!isWin) fs.chmodSync(file, 0o755);
  }
  const archive = path.join(distDir, `${folder}.${p.ext}`);
  if (p.ext === 'tar.gz') {
    execFileSync('tar', ['-czf', archive, '-C', stageDir, folder]);
  } else if (process.platform === 'win32') {
    execFileSync('tar', ['-a', '-cf', archive, '-C', stageDir, folder]);
  } else {
    execFileSync('python3', ['-m', 'zipfile', '-c', archive, folder], { cwd: stageDir });
  }
}

function makeClangArchive(distDir, tag, p) {
  const stageDir = path.join(tmp, 'clang-src', p.target);
  const libPath = path.join(stageDir, p.libRel);
  const incDir = path.join(stageDir, 'lib', 'clang', '21', 'include');
  fs.mkdirSync(path.dirname(libPath), { recursive: true });
  fs.mkdirSync(incDir, { recursive: true });
  fs.writeFileSync(libPath, `dummy-libclang-${p.target}\n`, 'utf8');
  fs.writeFileSync(path.join(incDir, 'stddef.h'), '/* builtin */\n', 'utf8');
  fs.writeFileSync(path.join(stageDir, 'LLVM-LICENSE.txt'), 'Apache-2.0 WITH LLVM-exception\n', 'utf8');
  const archive = path.join(distDir, `libatlas-clang-${tag}-${p.target}.tar.gz`);
  execFileSync('tar', ['-czf', archive, '-C', stageDir, '.']);
}

// T-A01-1: check the same seven archives the release job will publish.
function testPackedModes(outDir, staged) {
  const packed = packAndVerify(outDir);
  assert.deepEqual(JSON.parse(fs.readFileSync(path.join(outDir, 'tarballs.json'), 'utf8')), packed);
  assert.deepEqual(packed.map((t) => t.dir), staged.order);
  for (const { dir, pkg, version, file } of packed) {
    assert.equal(pkg, `@bitefoundry/${dir}`);
    assert.equal(version, staged.version);
    const tgz = path.join(outDir, file);
    const entries = inspectTarballModes(tgz);
    const listing = execFileSync('tar', ['-tvzf', tgz], { encoding: 'utf8' }).split(/\r?\n/);
    const meta = dir === 'repo-atlas';
    const windows = dir.startsWith('repo-atlas-win32-');
    const suffix = meta ? '.js' : windows ? '.exe' : '';
    for (const bin of meta ? ['repo-atlas', 'atlas-harness', 'run'] : ['repo-atlas', 'atlas-harness']) {
      const name = `package/bin/${bin}${suffix}`;
      const executable = !windows && bin !== 'run';
      assert.equal(isExecutableEntry(dir, name), executable);
      const entry = entries.find((e) => e.path === name);
      assert.ok(entry, `${file} missing ${name}`);
      if (windows) continue;
      assert.equal(entry.mode & 0o7777, executable ? 0o755 : 0o644, `${file} ${name}`);
      const line = listing.find((s) => s.endsWith(` ${name}`));
      assert.equal(line?.slice(0, 10), executable ? '-rwxr-xr-x' : '-rw-r--r--', `${file} ${name}`);
    }
  }
  return path.join(outDir, packed.at(-1).file);
}

function tarMember(name, { type = '0', prefix = '', mode = 0o644, data = 'payload', size = Buffer.byteLength(data) } = {}) {
  const header = Buffer.alloc(512);
  header.write(name);
  header.write(mode.toString(8).padStart(7, '0'), 100);
  header.write('0000000', 108);
  header.write('0000000', 116);
  header.write(size.toString(8).padStart(11, '0'), 124);
  header.write('00000000000', 136);
  header.fill(0x20, 148, 156);
  header.write(type, 156);
  header.write('ustar', 257);
  header.write('00', 263);
  header.write(prefix, 345);
  const sum = header.reduce((total, byte) => total + byte, 0);
  header.write(sum.toString(8).padStart(6, '0') + '\0 ', 148);
  const body = Buffer.from(data);
  return Buffer.concat([header, body, Buffer.alloc((512 - body.length % 512) % 512)]);
}

function paxRecord(text) {
  let len = 0;
  let record;
  do {
    record = `${len} ${text}\n`;
    len = Buffer.byteLength(record);
  } while (!record.startsWith(`${len} `));
  return record;
}

// T-A01-2: use independently constructed headers, including overrides of both name and size.
function testSyntheticModes() {
  const dir = 'repo-atlas-linux-x64';
  const atlas = 'package/bin/repo-atlas';
  const harness = 'package/bin/atlas-harness';
  const file = path.join(tmp, 'synthetic.tgz');
  const end = Buffer.alloc(1024);
  const write = (...blocks) => fs.writeFileSync(file, gzipSync(Buffer.concat(blocks)));
  const pax = (type, name, size) => tarMember('PaxHeader', {
    type, data: paxRecord('comment=é') + paxRecord(`path=${name}`) + paxRecord(`size=${size}`),
  });
  const cases = {
    plain: [tarMember(atlas)],
    legacy: [tarMember(atlas, { type: '\0' })],
    prefix: [tarMember('repo-atlas', { prefix: 'package/bin' })],
    x: [pax('x', atlas, 513), tarMember('short', { data: 'a'.repeat(513), size: 1 })],
    g: [pax('g', atlas, 7), tarMember('short'), pax('x', harness, 7)],
    L: [tarMember('././@LongLink', { type: 'L', data: `${atlas}\0` }), tarMember('short')],
  };
  for (const [kind, members] of Object.entries(cases)) {
    write(...members, tarMember(harness), end);
    assert.deepEqual(inspectTarballModes(file), [{ path: atlas, mode: 0o644 }, { path: harness, mode: 0o644 }], kind);
    assert.throws(() => verifyTarballModes(dir, file), /expected 0755/);
    normalizeTarballModes(dir, file);
    verifyTarballModes(dir, file);
    assert.deepEqual(inspectTarballModes(file), [{ path: atlas, mode: 0o755 }, { path: harness, mode: 0o755 }], kind);
    execFileSync('tar', ['-tzf', file]);
  }

  // Global defaults persist past a one-file override, including a size spanning two blocks.
  write(
    pax('g', atlas, 513), pax('x', harness, 7), tarMember('one'),
    tarMember('two', { data: 'b'.repeat(513), size: 1 }), end
  );
  normalizeTarballModes(dir, file);
  verifyTarballModes(dir, file);

  const privileged = tarMember(atlas, { mode: 0o4755 });
  write(
    privileged, tarMember(harness, { type: '2', data: '' }),
    tarMember(`${harness}.js`), tarMember(`${atlas}.bak`), end
  );
  assert.throws(() => verifyTarballModes(dir, file), /4755/);
  const original = fs.readFileSync(file);
  normalizeTarballModes('repo-atlas-win32-x64', file);
  assert.deepEqual(fs.readFileSync(file), original);
  normalizeTarballModes(dir, file);
  assert.throws(() => verifyTarballModes(dir, file), /missing executable package\/bin\/atlas-harness/);
  assert.deepEqual(inspectTarballModes(file).map((e) => e.mode), [0o755, 0o644, 0o644]);
  const tar = gunzipSync(fs.readFileSync(file));
  assert.equal(tar.toString('ascii', 100, 108), '0000755\0');
  assert.match(tar.toString('ascii', 148, 156), /^[0-7]{6}\0 $/);
  assert.equal(tar.toString('ascii', privileged.length + 100, privileged.length + 108), '0000644\0');
  assert.equal(isExecutableEntry('repo-atlas', atlas), false);
  assert.equal(isExecutableEntry(dir, 'package/other/repo-atlas'), false);

  const bad = tarMember(atlas);
  bad[0] ^= 1;
  write(bad, end);
  assert.throws(() => normalizeTarballModes(dir, file), /checksum mismatch/);
  write(pax('x', atlas, -1), end);
  assert.throws(() => inspectTarballModes(file), /Invalid TAR PAX size/);
  write(tarMember('PaxHeader', { type: 'x', data: '99 path=short\n' }), end);
  assert.throws(() => inspectTarballModes(file), /Invalid TAR PAX record/);
  for (const type of ['S', 'M']) {
    write(tarMember(atlas, { type }), end);
    assert.throws(() => inspectTarballModes(file), /Unsupported TAR typeflag/);
  }
  for (const block of [bad.subarray(0, 511), tarMember(atlas).subarray(0, 513), Buffer.alloc(512)]) {
    write(block);
    assert.throws(() => inspectTarballModes(file), /Truncated TAR/);
  }
}

// T-A01-3: exercise both operating systems independently of the test host.
function testLaunchDiagnostics() {
  const platform = Object.getOwnPropertyDescriptor(process, 'platform');
  const stat = fs.statSync;
  const denied = Object.assign(new Error('permission denied'), { code: 'EACCES' });
  const diagnose = () => diagnoseLaunchError('/my bin', denied);
  try {
    Object.defineProperty(process, 'platform', { value: 'linux' });
    fs.statSync = () => ({ mode: 0o644 });
    const missing = diagnose();
    assert.match(missing, /chmod u\+x '\/my bin'/);
    assert.match(missing, /reinstall/i);
    assert.doesNotMatch(missing, /sudo|noexec/);
    fs.statSync = () => ({ mode: 0o755 });
    const executable = diagnose();
    assert.match(executable, /noexec.*findmnt -T.*ls -ld.*SELinux.*AppArmor/);
    assert.doesNotMatch(executable, /sudo|chmod/);
    fs.statSync = () => { throw new Error('stat failed'); };
    assert.match(diagnose(), /permission denied.*\n.*stat failed/);
    Object.defineProperty(process, 'platform', { value: 'win32' });
    const windows = diagnose();
    assert.match(windows, /ACL.*security policy.*reinstall/);
    assert.doesNotMatch(windows, /sudo|chmod|stat failed/);
    assert.equal(diagnoseLaunchError('bin', new Error('gone')), 'failed to launch bin: gone');
  } finally {
    fs.statSync = stat;
    Object.defineProperty(process, 'platform', platform);
  }
}

function stripLibclangEnv() {
  const env = { ...process.env };
  for (const k of Object.keys(env)) {
    if (k.toLowerCase() === 'libclang_path') delete env[k];
  }
  return env;
}

function testBundledClangShim(outDir, clangOutDir, hostClang) {
  const clangPkgRoot = path.join(outDir, 'repo-atlas', 'node_modules', '@bitefoundry', hostClang.dir);
  fs.cpSync(path.join(clangOutDir, hostClang.dir), clangPkgRoot, { recursive: true });
  const expectedDir = path.dirname(path.join(clangPkgRoot, hostClang.libRel));
  const cleanEnv = stripLibclangEnv();
  const isWin = process.platform === 'win32';
  const runnerArgs = isWin
    ? [path.join(outDir, 'repo-atlas', 'bin', 'repo-atlas.js'), '-e', 'process.stdout.write(process.env.LIBCLANG_PATH || "");']
    : [path.join(outDir, 'repo-atlas', 'bin', 'repo-atlas.js'), '--print-libclang'];

  const autoClang = spawnSync(process.execPath, runnerArgs, { encoding: 'utf8', env: cleanEnv });
  assert.equal(autoClang.status, 0, autoClang.stderr);
  assert.equal(autoClang.stdout.trim().toLowerCase(), expectedDir.toLowerCase());

  const customVal = isWin ? 'C:\\custom\\llvm' : '/custom/llvm/lib';
  const overrideClang = spawnSync(process.execPath, runnerArgs, {
    encoding: 'utf8',
    env: { ...cleanEnv, LIBCLANG_PATH: customVal },
  });
  assert.equal(overrideClang.status, 0, overrideClang.stderr);
  assert.equal(overrideClang.stdout.trim(), customVal);

  // an empty LIBCLANG_PATH counts as unset: the bundled libclang is wired in
  const emptyClang = spawnSync(process.execPath, runnerArgs, {
    encoding: 'utf8',
    env: { ...cleanEnv, LIBCLANG_PATH: '' },
  });
  assert.equal(emptyClang.status, 0, emptyClang.stderr);
  assert.equal(emptyClang.stdout.trim().toLowerCase(), expectedDir.toLowerCase());
}

function testRuntimeShim(outDir, clangOutDir, version) {
  const host = PLATFORMS.find((p) => p.os === process.platform && p.cpu === process.arch);
  const hostClang = CLANG_PLATFORMS.find((p) => p.os === process.platform && p.cpu === process.arch);
  assert.ok(host && hostClang, `Host ${process.platform}/${process.arch} must be in PLATFORMS`);

  // 1) Missing optionalDependency error: 0 bytes on stdout, actionable message on stderr, exit 1
  const missingRes = spawnSync(process.execPath, [path.join(outDir, 'repo-atlas', 'bin', 'repo-atlas.js'), '--version'], {
    cwd: tmp,
    encoding: 'utf8',
  });
  assert.equal(missingRes.status, 1);
  assert.equal(missingRes.stdout, '', 'stdout must remain empty on shim error (MCP safety)');
  assert.match(missingRes.stderr, new RegExp(host.pkg.replace('/', '\\/')));

  // 2) Wire staged platform package under node_modules/@bitefoundry/... with a real runnable binary
  const pkgRoot = path.join(outDir, 'repo-atlas', 'node_modules', '@bitefoundry', host.dir);
  fs.cpSync(path.join(outDir, host.dir), pkgRoot, { recursive: true });
  const isWin = process.platform === 'win32';
  const binDir = path.join(pkgRoot, 'bin');
  const atlasBin = path.join(binDir, isWin ? 'repo-atlas.exe' : 'repo-atlas');
  const harnessBin = path.join(binDir, isWin ? 'atlas-harness.exe' : 'atlas-harness');

  if (isWin) {
    for (const target of [atlasBin, harnessBin]) {
      fs.rmSync(target, { force: true });
      try {
        fs.linkSync(process.execPath, target);
      } catch {
        fs.copyFileSync(process.execPath, target);
      }
    }
    const ok = spawnSync(
      process.execPath,
      [
        path.join(outDir, 'repo-atlas', 'bin', 'repo-atlas.js'),
        '-e',
        'process.stdout.write("v=" + process.argv[1]); process.exit(42);',
        version,
      ],
      { encoding: 'utf8' }
    );
    assert.equal(ok.status, 42, `exit code must propagate: ${ok.stderr}`);
    assert.equal(ok.stdout, `v=${version}`);

    const pathCheck = spawnSync(
      process.execPath,
      [
        path.join(outDir, 'repo-atlas', 'bin', 'atlas-harness.js'),
        '-e',
        'const k = Object.keys(process.env).find((x) => x.toLowerCase() === "path"); process.stdout.write(process.env[k].split(";")[0]);',
      ],
      { encoding: 'utf8' }
    );
    assert.equal(pathCheck.status, 0, pathCheck.stderr);
    assert.equal(pathCheck.stdout.toLowerCase(), binDir.toLowerCase());
  } else {
    fs.writeFileSync(
      atlasBin,
      '#!/bin/sh\nif [ "$1" = "--print-libclang" ]; then printf "%s" "$LIBCLANG_PATH"; exit 0; fi\nprintf "args:%s" "$*"\nexit 42\n',
      'utf8'
    );
    fs.chmodSync(atlasBin, 0o644);
    const denied = spawnSync(process.execPath, [path.join(outDir, 'repo-atlas', 'bin', 'repo-atlas.js'), '--version'], {
      encoding: 'utf8',
    });
    assert.equal(denied.status, 1);
    assert.equal(denied.stdout, '');
    assert.match(denied.stderr, /EACCES[\s\S]*chmod u\+x/);
    assert.equal(fs.statSync(atlasBin).mode & 0o7777, 0o644);
    fs.chmodSync(atlasBin, 0o755);
    fs.writeFileSync(harnessBin, '#!/bin/sh\ncommand -v repo-atlas\n', 'utf8');
    fs.chmodSync(harnessBin, 0o755);

    const ok = spawnSync(
      process.execPath,
      [path.join(outDir, 'repo-atlas', 'bin', 'repo-atlas.js'), 'mcp', 'a.json'],
      { encoding: 'utf8' }
    );
    assert.equal(ok.status, 42, ok.stderr);
    assert.equal(ok.stdout, 'args:mcp a.json');

    const pathCheck = spawnSync(
      process.execPath,
      [path.join(outDir, 'repo-atlas', 'bin', 'atlas-harness.js')],
      { encoding: 'utf8' }
    );
    assert.equal(pathCheck.status, 0, pathCheck.stderr);
    assert.equal(pathCheck.stdout.trim(), atlasBin);
  }

  // 3) Bundled @bitefoundry/repo-atlas-clang-* auto-wires LIBCLANG_PATH unless user set it
  testBundledClangShim(outDir, clangOutDir, hostClang);
}

try {
  testSyntheticModes();
  testLaunchDiagnostics();
  const version = workspaceVersion(root);
  const clangVer = clangVersion(root);
  const tag = `v${version}`;
  const clangTag = `clang-v${clangVer}`;
  const distDir = path.join(tmp, 'dist');
  const outDir = path.join(tmp, 'dist-npm');
  const clangDistDir = path.join(tmp, 'dist-clang');
  const clangOutDir = path.join(tmp, 'dist-npm-clang');
  fs.mkdirSync(distDir, { recursive: true });
  fs.mkdirSync(clangDistDir, { recursive: true });

  for (const p of PLATFORMS) makeArchive(distDir, tag, p);
  for (const p of CLANG_PLATFORMS) makeClangArchive(clangDistDir, clangTag, p);

  const staged = stageAll({ distDir, outDir, version, tag });
  assert.equal(staged.order.length, 7);
  assert.equal(staged.order[staged.order.length - 1], 'repo-atlas');

  const stagedClang = stageClangAll({ distDir: clangDistDir, outDir: clangOutDir, version: clangVer, tag: clangTag });
  assert.equal(stagedClang.order.length, 6);

  const meta = JSON.parse(fs.readFileSync(path.join(outDir, 'repo-atlas', 'package.json'), 'utf8'));
  assert.equal(meta.name, '@bitefoundry/repo-atlas');
  assert.equal(meta.version, version);
  assert.equal(meta.license, 'SEE LICENSE IN LICENSE');
  assert.equal(meta.repository.url, 'git+https://github.com/bitefoundry/repo-atlas.git');
  assert.deepEqual(Object.keys(meta.bin).sort(), ['atlas-harness', 'repo-atlas']);
  assert.equal(Object.keys(meta.optionalDependencies).length, 12);
  for (const p of PLATFORMS) {
    assert.equal(meta.optionalDependencies[p.pkg], version);
    const plat = JSON.parse(fs.readFileSync(path.join(outDir, p.dir, 'package.json'), 'utf8'));
    assert.equal(plat.name, p.pkg);
    assert.equal(plat.version, version);
    assert.deepEqual(plat.os, [p.os]);
    assert.deepEqual(plat.cpu, [p.cpu]);
    if (p.libc) assert.deepEqual(plat.libc, [p.libc]);
    else assert.equal(plat.libc, undefined);
  }
  for (const p of CLANG_PLATFORMS) {
    assert.equal(meta.optionalDependencies[p.pkg], clangVer);
    const cp = JSON.parse(fs.readFileSync(path.join(clangOutDir, p.dir, 'package.json'), 'utf8'));
    assert.equal(cp.name, p.pkg);
    assert.equal(cp.version, clangVer);
    assert.deepEqual(cp.os, [p.os]);
    assert.deepEqual(cp.cpu, [p.cpu]);
    if (p.libc) assert.deepEqual(cp.libc, [p.libc]);
    else assert.equal(cp.libc, undefined);
  }

  const metaDir = path.join(outDir, 'repo-atlas');
  const guide = 'docs/P4-RSI-GUIDE.md';
  assert.ok(meta.files.includes('docs/'));
  assert.deepEqual(fs.readFileSync(path.join(metaDir, guide)), fs.readFileSync(path.join(root, guide)));
  const metaTarball = testPackedModes(outDir, staged);
  const listing = execFileSync('tar', ['-tzf', metaTarball], { encoding: 'utf8' });
  const metaFiles = listing.split(/\r?\n/).map((name) => name.replace(/^package\//, ''));
  for (const want of ['bin/run.js', 'bin/repo-atlas.js', 'bin/atlas-harness.js', 'skills/repo-atlas/SKILL.md', guide, 'LICENSE', 'THIRD-PARTY-NOTICES.md', 'README.md']) {
    assert.ok(metaFiles.includes(want), `meta tarball missing ${want}`);
  }
  const host = PLATFORMS.find((p) => p.os === process.platform && p.cpu === process.arch);
  const hostClang = CLANG_PLATFORMS.find((p) => p.os === process.platform && p.cpu === process.arch);
  const platFiles = npmPack(path.join(outDir, host.dir), true).files.map((f) => f.path);
  const exe = process.platform === 'win32' ? '.exe' : '';
  for (const want of [`bin/repo-atlas${exe}`, `bin/atlas-harness${exe}`, 'LICENSE', 'THIRD-PARTY-NOTICES.md', 'README.md']) {
    assert.ok(platFiles.includes(want), `platform tarball missing ${want}`);
  }
  const clangFiles = npmPack(path.join(clangOutDir, hostClang.dir), true).files.map((f) => f.path);
  for (const want of [hostClang.libRel, 'lib/clang/21/include/stddef.h', 'LICENSE', 'LLVM-LICENSE.txt', 'README.md']) {
    assert.ok(clangFiles.includes(want), `clang platform tarball missing ${want}`);
  }

  testRuntimeShim(outDir, clangOutDir, version);
  console.log(`stage-npm.test.mjs: PASS (${PLATFORMS.length} binary + ${CLANG_PLATFORMS.length} clang + meta, host=${host.dir})`);
} finally {
  fs.rmSync(tmp, { recursive: true, force: true });
}
