#!/usr/bin/env node
// Stages publishable npm packages for @bitefoundry/repo-atlas and its 6 platform packages
// from release archives built by .github/workflows/release.yml.
// Usage: node scripts/stage-npm.mjs --dist <dir> --out <dir> [--version <ver>] [--tag <tag>]
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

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
    } else {
      throw new Error(`Unknown argument: ${k}`);
    }
  }
  if (!opts.dist || !opts.out) {
    throw new Error('Usage: node scripts/stage-npm.mjs --dist <dir> --out <dir> [--version <ver>] [--tag <tag>]');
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
    fs.copyFileSync(path.join(srcBin, file), dst);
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

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const opts = parseArgs(process.argv.slice(2));
  const result = stageAll({
    distDir: path.resolve(opts.dist),
    outDir: path.resolve(opts.out),
    version: opts.version,
    tag: opts.tag,
  });
  console.log(`staged ${result.order.length} npm packages for v${result.version} (${result.tag}) -> ${path.resolve(opts.out)}`);
}
