#!/usr/bin/env node
// Verifies scripts/stage-npm.mjs + scripts/stage-npm-clang.mjs packaging layout, npm pack,
// and npm/repo-atlas/bin/run.js shim behavior (including bundled @bitefoundry/repo-atlas-clang-*).
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { CLANG_PLATFORMS, PLATFORMS, clangVersion, stageAll, workspaceVersion } from './stage-npm.mjs';
import { stageClangAll } from './stage-npm-clang.mjs';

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

function runNpmPack(pkgDir, dryRun = true) {
  const args = dryRun ? ['pack', '--dry-run', '--json'] : ['pack', '--json'];
  const res =
    process.platform === 'win32'
      ? spawnSync(process.env.ComSpec || 'cmd.exe', ['/d', '/s', '/c', 'npm', ...args], {
          cwd: pkgDir,
          encoding: 'utf8',
        })
      : spawnSync('npm', args, {
          cwd: pkgDir,
          encoding: 'utf8',
        });
  assert.equal(res.status, 0, `npm pack failed in ${pkgDir}: ${res.stderr}`);
  const parsed = JSON.parse(res.stdout);
  const entry = Array.isArray(parsed) ? parsed[0] : Object.values(parsed)[0];
  if (!dryRun) {
    const listing = execFileSync('tar', ['-tzf', entry.filename], { cwd: pkgDir, encoding: 'utf8' });
    return listing.split(/\r?\n/).map((name) => name.replace(/^package\//, ''));
  }
  return entry.files.map((f) => f.path);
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
  const metaFiles = runNpmPack(metaDir, false);
  for (const want of ['bin/run.js', 'bin/repo-atlas.js', 'bin/atlas-harness.js', 'skills/repo-atlas/SKILL.md', guide, 'LICENSE', 'THIRD-PARTY-NOTICES.md', 'README.md']) {
    assert.ok(metaFiles.includes(want), `meta tarball missing ${want}`);
  }
  const host = PLATFORMS.find((p) => p.os === process.platform && p.cpu === process.arch);
  const hostClang = CLANG_PLATFORMS.find((p) => p.os === process.platform && p.cpu === process.arch);
  const platFiles = runNpmPack(path.join(outDir, host.dir));
  const exe = process.platform === 'win32' ? '.exe' : '';
  for (const want of [`bin/repo-atlas${exe}`, `bin/atlas-harness${exe}`, 'LICENSE', 'THIRD-PARTY-NOTICES.md', 'README.md']) {
    assert.ok(platFiles.includes(want), `platform tarball missing ${want}`);
  }
  const clangFiles = runNpmPack(path.join(clangOutDir, hostClang.dir));
  for (const want of [hostClang.libRel, 'lib/clang/21/include/stddef.h', 'LICENSE', 'LLVM-LICENSE.txt', 'README.md']) {
    assert.ok(clangFiles.includes(want), `clang platform tarball missing ${want}`);
  }

  testRuntimeShim(outDir, clangOutDir, version);
  console.log(`stage-npm.test.mjs: PASS (${PLATFORMS.length} binary + ${CLANG_PLATFORMS.length} clang + meta, host=${host.dir})`);
} finally {
  fs.rmSync(tmp, { recursive: true, force: true });
}
