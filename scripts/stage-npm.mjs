#!/usr/bin/env node
// Stages publishable npm packages for @bitefoundry/repo-atlas and its 6 platform packages
// from release archives built by .github/workflows/release.yml.
// Usage: node scripts/stage-npm.mjs --dist <dir> --out <dir> [--version <ver>] [--tag <tag>] [--pack]
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { gunzipSync, gzipSync } from 'node:zlib';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
export const SCOPE = '@bitefoundry';
export const REPO_URL = 'git+https://github.com/bitefoundry/repo-atlas.git';
export const HOMEPAGE = 'https://github.com/bitefoundry/repo-atlas';
export const LICENSE_FIELD = 'SEE LICENSE IN LICENSE';
const BINS = ['repo-atlas', 'atlas-harness'];

export const PLATFORMS = [
  { dir: 'repo-atlas-linux-x64', pkg: `${SCOPE}/repo-atlas-linux-x64`, target: 'x86_64-unknown-linux-gnu', ext: 'tar.gz', os: 'linux', cpu: 'x64', libc: 'glibc' },
  { dir: 'repo-atlas-linux-arm64', pkg: `${SCOPE}/repo-atlas-linux-arm64`, target: 'aarch64-unknown-linux-gnu', ext: 'tar.gz', os: 'linux', cpu: 'arm64', libc: 'glibc' },
  { dir: 'repo-atlas-win32-x64', pkg: `${SCOPE}/repo-atlas-win32-x64`, target: 'x86_64-pc-windows-msvc', ext: 'zip', os: 'win32', cpu: 'x64' },
  { dir: 'repo-atlas-win32-arm64', pkg: `${SCOPE}/repo-atlas-win32-arm64`, target: 'aarch64-pc-windows-msvc', ext: 'zip', os: 'win32', cpu: 'arm64' },
  { dir: 'repo-atlas-darwin-arm64', pkg: `${SCOPE}/repo-atlas-darwin-arm64`, target: 'aarch64-apple-darwin', ext: 'tar.gz', os: 'darwin', cpu: 'arm64' },
  { dir: 'repo-atlas-darwin-x64', pkg: `${SCOPE}/repo-atlas-darwin-x64`, target: 'x86_64-apple-darwin', ext: 'tar.gz', os: 'darwin', cpu: 'x64' },
];

export const CLANG_PLATFORMS = PLATFORMS.map((p) => {
  const suffix = `${p.os}-${p.cpu}`;
  const libRel =
    p.os === 'win32'
      ? 'bin/libclang.dll'
      : p.os === 'darwin'
        ? 'lib/libclang.dylib'
        : 'lib/libclang.so';
  return {
    dir: `repo-atlas-clang-${suffix}`,
    pkg: `${SCOPE}/repo-atlas-clang-${suffix}`,
    target: p.target,
    suffix,
    os: p.os,
    cpu: p.cpu,
    ...(p.libc ? { libc: p.libc } : {}),
    libRel,
  };
});

export function clangVersion(repoRoot = root) {
  const ver = fs.readFileSync(path.join(repoRoot, 'atlas-clang', 'VERSION'), 'utf8').trim();
  if (!ver) throw new Error('Empty atlas-clang/VERSION');
  return ver;
}

export function clangLlvmVersion(repoRoot = root) {
  const raw = fs.readFileSync(path.join(repoRoot, 'atlas-clang', 'LLVM_VERSION'), 'utf8').trim();
  return raw.replace(/^llvmorg-/, '');
}

export function workspaceVersion(repoRoot = root) {
  const cargo = fs.readFileSync(path.join(repoRoot, 'Cargo.toml'), 'utf8');
  const start = cargo.indexOf('[workspace.package]');
  if (start === -1) throw new Error('Missing [workspace.package] in Cargo.toml');
  const rest = cargo.slice(start + '[workspace.package]'.length);
  const next = rest.search(/\r?\n\[/);
  const block = next === -1 ? rest : rest.slice(0, next);
  const ver = block.match(/^\s*version\s*=\s*"([^"]+)"/m)?.[1];
  if (!ver) throw new Error('Could not read [workspace.package].version from Cargo.toml');
  return ver;
}

function parseArgs(argv) {
  const opts = {};
  for (let i = 0; i < argv.length; i += 1) {
    const k = argv[i];
    if (k === '--dist' || k === '--out' || k === '--version' || k === '--tag') {
      opts[k.slice(2)] = argv[++i];
    } else if (k === '--pack') {
      opts.pack = true;
    } else {
      throw new Error(`Unknown argument: ${k}`);
    }
  }
  if (!opts.dist || !opts.out) {
    throw new Error('Usage: node scripts/stage-npm.mjs --dist <dir> --out <dir> [--version <ver>] [--tag <tag>] [--pack]');
  }
  return opts;
}

export function extractArchive(archivePath, destDir, ext) {
  fs.mkdirSync(destDir, { recursive: true });
  if (ext === 'tar.gz') {
    execFileSync('tar', ['-xzf', archivePath, '-C', destDir], { stdio: 'inherit' });
    return;
  }
  if (process.platform === 'win32') {
    execFileSync('tar', ['-xf', archivePath, '-C', destDir], { stdio: 'inherit' });
    return;
  }
  execFileSync('python3', ['-m', 'zipfile', '-e', archivePath, destDir], { stdio: 'inherit' });
}

export function writeJson(filePath, obj) {
  fs.writeFileSync(filePath, `${JSON.stringify(obj, null, 2)}\n`, 'utf8');
}

function copyExecutable(src, dst, isWin) {
  fs.copyFileSync(src, dst);
  if (!isWin) fs.chmodSync(dst, 0o755);
}

function stagePlatform(p, { distDir, outDir, version, tag, tmpRoot }) {
  const archiveName = `repo-atlas-${tag}-${p.target}.${p.ext}`;
  const archivePath = path.join(distDir, archiveName);
  if (!fs.existsSync(archivePath)) {
    throw new Error(`Missing release archive: ${archivePath}`);
  }
  const unpackDir = path.join(tmpRoot, p.target);
  extractArchive(archivePath, unpackDir, p.ext);

  const innerDir = path.join(unpackDir, `repo-atlas-${tag}-${p.target}`);
  const pkgDir = path.join(outDir, p.dir);
  const binDir = path.join(pkgDir, 'bin');
  fs.mkdirSync(binDir, { recursive: true });

  const isWin = p.os === 'win32';
  for (const bin of BINS) {
    const file = isWin ? `${bin}.exe` : bin;
    const src = path.join(innerDir, file);
    if (!fs.existsSync(src) || fs.statSync(src).size === 0) {
      throw new Error(`Archive ${archiveName} missing non-empty binary: ${file}`);
    }
    copyExecutable(src, path.join(binDir, file), isWin);
  }

  fs.copyFileSync(path.join(root, 'LICENSE'), path.join(pkgDir, 'LICENSE'));
  fs.copyFileSync(path.join(root, 'THIRD-PARTY-NOTICES.md'), path.join(pkgDir, 'THIRD-PARTY-NOTICES.md'));
  fs.writeFileSync(
    path.join(pkgDir, 'README.md'),
    `# ${p.pkg}\n\nPrebuilt \`repo-atlas\` and \`atlas-harness\` binaries for \`${p.target}\`.\nInstall via \`${SCOPE}/repo-atlas\` instead of directly.\n`,
    'utf8'
  );

  const manifest = {
    name: p.pkg,
    version,
    description: `Prebuilt repo-atlas and atlas-harness binaries for ${p.os}-${p.cpu}`,
    license: LICENSE_FIELD,
    os: [p.os],
    cpu: [p.cpu],
    ...(p.libc ? { libc: [p.libc] } : {}),
    files: ['bin/', 'LICENSE', 'README.md', 'THIRD-PARTY-NOTICES.md'],
    repository: { type: 'git', url: REPO_URL },
    homepage: HOMEPAGE,
    publishConfig: { access: 'public' },
  };
  writeJson(path.join(pkgDir, 'package.json'), manifest);
}

function stageMeta({ outDir, version, clangVer }) {
  const pkgDir = path.join(outDir, 'repo-atlas');
  const binDir = path.join(pkgDir, 'bin');
  const skillDir = path.join(pkgDir, 'skills', 'repo-atlas');
  const docsDir = path.join(pkgDir, 'docs');
  fs.mkdirSync(binDir, { recursive: true });
  fs.mkdirSync(skillDir, { recursive: true });
  fs.mkdirSync(docsDir, { recursive: true });

  const srcBin = path.join(root, 'npm', 'repo-atlas', 'bin');
  for (const file of ['run.js', 'repo-atlas.js', 'atlas-harness.js']) {
    const dst = path.join(binDir, file);
    // A Windows checkout mounted on Linux can report every source file as executable.
    fs.writeFileSync(dst, fs.readFileSync(path.join(srcBin, file)), { mode: 0o644 });
    if (file !== 'run.js') fs.chmodSync(dst, 0o755);
  }

  fs.copyFileSync(path.join(root, 'npm', 'repo-atlas', 'README.md'), path.join(pkgDir, 'README.md'));
  fs.copyFileSync(path.join(root, 'LICENSE'), path.join(pkgDir, 'LICENSE'));
  fs.copyFileSync(path.join(root, 'THIRD-PARTY-NOTICES.md'), path.join(pkgDir, 'THIRD-PARTY-NOTICES.md'));
  fs.copyFileSync(path.join(root, 'docs', 'skills', 'repo-atlas', 'SKILL.md'), path.join(skillDir, 'SKILL.md'));
  fs.copyFileSync(path.join(root, 'docs', 'P4-RSI-GUIDE.md'), path.join(docsDir, 'P4-RSI-GUIDE.md'));

  const optionalDependencies = {
    ...Object.fromEntries(PLATFORMS.map((p) => [p.pkg, version])),
    ...Object.fromEntries(CLANG_PLATFORMS.map((p) => [p.pkg, clangVer])),
  };
  const manifest = {
    name: `${SCOPE}/repo-atlas`,
    version,
    description: 'Static call-graph explorer, MCP server, and refactoring/perf agent harness for Rust and C/C++ repositories',
    license: LICENSE_FIELD,
    bin: {
      'repo-atlas': 'bin/repo-atlas.js',
      'atlas-harness': 'bin/atlas-harness.js',
    },
    files: ['bin/', 'skills/', 'docs/', 'LICENSE', 'README.md', 'THIRD-PARTY-NOTICES.md'],
    engines: { node: '>=18.0.0' },
    optionalDependencies,
    keywords: ['repo-atlas', 'call-graph', 'mcp', 'rust', 'cpp', 'static-analysis', 'refactoring', 'bitefoundry'],
    repository: { type: 'git', url: REPO_URL },
    homepage: HOMEPAGE,
    publishConfig: { access: 'public' },
  };
  writeJson(path.join(pkgDir, 'package.json'), manifest);
}

export function stageAll({ distDir, outDir, version, tag, clangVer }) {
  const resolvedVersion = version || workspaceVersion();
  const resolvedClangVer = clangVer || clangVersion();
  const resolvedTag = tag || `v${resolvedVersion}`;
  fs.rmSync(outDir, { recursive: true, force: true });
  fs.mkdirSync(outDir, { recursive: true });

  const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'repo-atlas-stage-npm-'));
  try {
    for (const p of PLATFORMS) {
      stagePlatform(p, { distDir, outDir, version: resolvedVersion, tag: resolvedTag, tmpRoot });
    }
    stageMeta({ outDir, version: resolvedVersion, clangVer: resolvedClangVer });
    const order = [...PLATFORMS.map((p) => p.dir), 'repo-atlas'];
    writeJson(path.join(outDir, 'publish-order.json'), order);
    return { version: resolvedVersion, clangVersion: resolvedClangVer, tag: resolvedTag, order };
  } finally {
    fs.rmSync(tmpRoot, { recursive: true, force: true });
  }
}

function executableEntries(pkgDir) {
  const meta = pkgDir === 'repo-atlas';
  if (!meta && !PLATFORMS.some((p) => p.dir === pkgDir && p.os !== 'win32')) return [];
  return BINS.map((bin) => `package/bin/${bin}${meta ? '.js' : ''}`);
}

export function isExecutableEntry(pkgDir, entryPath) {
  return executableEntries(pkgDir).includes(entryPath);
}

function tarString(buf, start, end) {
  return buf.toString('utf8', start, end).split('\0', 1)[0];
}

function octal(header, start, end) {
  const value = tarString(header, start, end).trim();
  if (!/^[0-7]+$/.test(value)) throw new Error(`Invalid TAR octal field at ${start}`);
  return parseInt(value, 8);
}

function checksum(header) {
  return header.reduce((sum, byte, i) => sum + (i >= 148 && i < 156 ? 0x20 : byte), 0);
}

function readPax(data, fields) {
  // Record lengths include the decimal length itself and count bytes, not characters.
  for (let pos = 0; pos < data.length;) {
    const space = data.indexOf(0x20, pos);
    const end = pos + Number(data.toString('utf8', pos, space));
    const eq = data.indexOf(0x3d, space + 1);
    if (space <= pos || !Number.isInteger(end) || eq <= space || eq >= end - 1 || data[end - 1] !== 10) {
      throw new Error('Invalid TAR PAX record');
    }
    const key = data.toString('utf8', space + 1, eq);
    const value = data.toString('utf8', eq + 1, end - 1);
    if (key === 'path') fields.path = value;
    if (key === 'size') {
      if (!/^\d*$/.test(value) || !Number.isSafeInteger(Number(value))) throw new Error('Invalid TAR PAX size');
      fields.size = value === '' ? null : Number(value);
    }
    pos = end;
  }
}

function* tarFiles(tar) {
  const zero = Buffer.alloc(512);
  const defaults = {};
  let next = {};
  let zeros = 0;
  for (let pos = 0; pos + 512 <= tar.length;) {
    const header = tar.subarray(pos, pos + 512);
    pos += 512;
    if (header.equals(zero)) {
      if (++zeros === 2) return;
      continue;
    }
    zeros = 0;
    if (octal(header, 148, 156) !== checksum(header)) throw new Error(`TAR checksum mismatch at ${pos - 512}`);
    const type = header[156] === 0 ? '0' : String.fromCharCode(header[156]);
    if (!'0123456xgL'.includes(type)) throw new Error(`Unsupported TAR typeflag: ${type}`);
    // Extension headers always describe their own payload, even under a global PAX size.
    const extension = 'xgL'.includes(type);
    const fields = extension ? {} : { ...defaults, ...next };
    const size = fields.size ?? octal(header, 124, 136);
    const data = tar.subarray(pos, pos + size);
    pos += Math.ceil(size / 512) * 512;
    if (pos > tar.length) throw new Error('Truncated TAR data block');
    if (extension) {
      if (type === 'L') next.path = tarString(data, 0, size);
      else readPax(data, type === 'g' ? defaults : next);
      continue;
    }
    next = {};
    if (type !== '0') continue;
    const prefix = tarString(header, 257, 263) === 'ustar' ? tarString(header, 345, 500) : '';
    const name = tarString(header, 0, 100);
    yield { path: fields.path || (prefix ? `${prefix}/${name}` : name), mode: octal(header, 100, 108), header };
  }
  throw new Error('Truncated TAR header or end blocks');
}

export function inspectTarballModes(file) {
  return Array.from(tarFiles(gunzipSync(fs.readFileSync(file))), ({ path, mode }) => ({ path, mode }));
}

export function normalizeTarballModes(pkgDir, file) {
  const tar = gunzipSync(fs.readFileSync(file));
  let changed = false;
  for (const entry of tarFiles(tar)) {
    if (!isExecutableEntry(pkgDir, entry.path)) continue;
    entry.header.write('0000755\0', 100);
    entry.header.write(checksum(entry.header).toString(8).padStart(6, '0') + '\0 ', 148);
    changed = true;
  }
  if (changed) fs.writeFileSync(file, gzipSync(tar));
}

export function verifyTarballModes(pkgDir, file) {
  const missing = new Set(executableEntries(pkgDir));
  for (const entry of inspectTarballModes(file)) {
    if (!isExecutableEntry(pkgDir, entry.path)) continue;
    if ((entry.mode & 0o7777) !== 0o755) {
      throw new Error(`${file}: ${entry.path} mode ${entry.mode.toString(8)}, expected 0755`);
    }
    missing.delete(entry.path);
  }
  if (missing.size) throw new Error(`${file}: missing executable ${[...missing].join(', ')}`);
}

export function npmPack(pkgDir, dryRun = false) {
  const args = dryRun ? ['pack', '--dry-run', '--json'] : ['pack', '--json'];
  const opts = { cwd: pkgDir, encoding: 'utf8' };
  const output =
    process.platform === 'win32'
      ? execFileSync(process.env.ComSpec || 'cmd.exe', ['/d', '/s', '/c', 'npm', ...args], opts)
      : execFileSync('npm', args, opts);
  return Object.values(JSON.parse(output))[0];
}

export function packAndVerify(outDir) {
  const order = JSON.parse(fs.readFileSync(path.join(outDir, 'publish-order.json'), 'utf8'));
  const tarballs = order.map((dir) => {
    const { name: pkg, version, filename } = npmPack(path.join(outDir, dir));
    const file = path.join(dir, filename);
    const tgz = path.join(outDir, file);
    normalizeTarballModes(dir, tgz);
    verifyTarballModes(dir, tgz);
    return { dir, pkg, version, file };
  });
  writeJson(path.join(outDir, 'tarballs.json'), tarballs);
  return tarballs;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const opts = parseArgs(process.argv.slice(2));
  const result = stageAll({
    distDir: path.resolve(opts.dist),
    outDir: path.resolve(opts.out),
    version: opts.version,
    tag: opts.tag,
  });
  if (opts.pack) packAndVerify(path.resolve(opts.out));
  console.log(`staged ${result.order.length} npm packages for v${result.version} (${result.tag}) -> ${path.resolve(opts.out)}`);
}
