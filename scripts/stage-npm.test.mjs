#!/usr/bin/env node
// Verifies scripts/stage-npm.mjs packaging layout, npm pack dry-run, and npm/repo-atlas/bin/run.js shim behavior.
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { PLATFORMS, stageAll, workspaceVersion } from './stage-npm.mjs';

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

function runNpmPackDryRun(pkgDir) {
  const res =
    process.platform === 'win32'
      ? spawnSync(process.env.ComSpec || 'cmd.exe', ['/d', '/s', '/c', 'npm pack --dry-run --json'], {
          cwd: pkgDir,
          encoding: 'utf8',
        })
      : spawnSync('npm', ['pack', '--dry-run', '--json'], {
          cwd: pkgDir,
          encoding: 'utf8',
        });
  assert.equal(res.status, 0, `npm pack failed in ${pkgDir}: ${res.stderr}`);
  const parsed = JSON.parse(res.stdout);
  return parsed[0].files.map((f) => f.path);
}

function testRuntimeShim(outDir, version) {
  const host = PLATFORMS.find((p) => p.os === process.platform && p.cpu === process.arch);
  assert.ok(host, `Host ${process.platform}/${process.arch} must be in PLATFORMS`);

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
    // Hardlink (or copy) node.exe so spawnSync runs a real native PE executable on Windows.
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

    // 3) Bundled @bitefoundry/repo-atlas-clang-* optional package wires LIBCLANG_PATH unless user set it
    const clangPkgDir = path.join(outDir, 'repo-atlas', 'node_modules', '@bitefoundry', `repo-atlas-clang-${host.os}-${host.cpu}`);
    const clangBinDir = path.join(clangPkgDir, 'bin');
    fs.mkdirSync(clangBinDir, { recursive: true });
    fs.writeFileSync(path.join(clangBinDir, 'libclang.dll'), 'stub', 'utf8');
    const cleanEnv = { ...process.env };
    for (const k of Object.keys(cleanEnv)) {
      if (k.toLowerCase() === 'libclang_path') delete cleanEnv[k];
    }
    const autoClang = spawnSync(
      process.execPath,
      [
        path.join(outDir, 'repo-atlas', 'bin', 'repo-atlas.js'),
        '-e',
        'process.stdout.write(process.env.LIBCLANG_PATH || "");',
      ],
      { encoding: 'utf8', env: cleanEnv }
    );
    assert.equal(autoClang.status, 0, autoClang.stderr);
    assert.equal(autoClang.stdout.toLowerCase(), clangBinDir.toLowerCase());

    const overrideClang = spawnSync(
      process.execPath,
      [
        path.join(outDir, 'repo-atlas', 'bin', 'repo-atlas.js'),
        '-e',
        'process.stdout.write(process.env.LIBCLANG_PATH || "");',
      ],
      { encoding: 'utf8', env: { ...cleanEnv, LIBCLANG_PATH: 'C:\\custom\\llvm' } }
    );
    assert.equal(overrideClang.status, 0, overrideClang.stderr);
    assert.equal(overrideClang.stdout, 'C:\\custom\\llvm');
  } else {
    fs.writeFileSync(atlasBin, '#!/bin/sh\nprintf "args:%s" "$*"\nexit 42\n', 'utf8');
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
}

try {
  const version = workspaceVersion(root);
  const tag = `v${version}`;
  const distDir = path.join(tmp, 'dist');
  const outDir = path.join(tmp, 'dist-npm');
  fs.mkdirSync(distDir, { recursive: true });

  for (const p of PLATFORMS) makeArchive(distDir, tag, p);
  const staged = stageAll({ distDir, outDir, version, tag });
  assert.equal(staged.order.length, 7);
  assert.equal(staged.order[staged.order.length - 1], 'repo-atlas');

  const meta = JSON.parse(fs.readFileSync(path.join(outDir, 'repo-atlas', 'package.json'), 'utf8'));
  assert.equal(meta.name, '@bitefoundry/repo-atlas');
  assert.equal(meta.version, version);
  assert.equal(meta.license, 'SEE LICENSE IN LICENSE');
  assert.equal(meta.repository.url, 'git+https://github.com/bitefoundry/repo-atlas.git');
  assert.deepEqual(Object.keys(meta.bin).sort(), ['atlas-harness', 'repo-atlas']);
  assert.equal(Object.keys(meta.optionalDependencies).length, 6);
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

  const metaFiles = runNpmPackDryRun(path.join(outDir, 'repo-atlas'));
  for (const want of ['bin/run.js', 'bin/repo-atlas.js', 'bin/atlas-harness.js', 'skills/repo-atlas/SKILL.md', 'LICENSE', 'THIRD-PARTY-NOTICES.md', 'README.md']) {
    assert.ok(metaFiles.includes(want), `meta tarball missing ${want}`);
  }
  const host = PLATFORMS.find((p) => p.os === process.platform && p.cpu === process.arch);
  const platFiles = runNpmPackDryRun(path.join(outDir, host.dir));
  const exe = process.platform === 'win32' ? '.exe' : '';
  for (const want of [`bin/repo-atlas${exe}`, `bin/atlas-harness${exe}`, 'LICENSE', 'THIRD-PARTY-NOTICES.md', 'README.md']) {
    assert.ok(platFiles.includes(want), `platform tarball missing ${want}`);
  }

  testRuntimeShim(outDir, version);
  console.log(`stage-npm.test.mjs: PASS (${PLATFORMS.length} platform packages + meta, host=${host.dir})`);
} finally {
  fs.rmSync(tmp, { recursive: true, force: true });
}
