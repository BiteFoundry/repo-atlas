#!/usr/bin/env node
// Stages publishable npm packages for the 6 @bitefoundry/repo-atlas-clang-* sidecar packages
// from tarballs built by .github/workflows/build-clang-sidecar.yml.
// Usage: node scripts/stage-npm-clang.mjs --dist <dir> --out <dir> [--version <ver>] [--tag <tag>]
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import {
  CLANG_PLATFORMS,
  HOMEPAGE,
  LICENSE_FIELD,
  REPO_URL,
  SCOPE,
  clangLlvmVersion,
  clangVersion,
  extractArchive,
  writeJson,
} from './stage-npm.mjs';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');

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
    throw new Error('Usage: node scripts/stage-npm-clang.mjs --dist <dir> --out <dir> [--version <ver>] [--tag <tag>]');
  }
  return opts;
}

function findResourceStddef(baseDir) {
  const clangDir = path.join(baseDir, 'lib', 'clang');
  if (!fs.existsSync(clangDir)) return null;
  for (const entry of fs.readdirSync(clangDir)) {
    const candidate = path.join(clangDir, entry, 'include', 'stddef.h');
    if (fs.existsSync(candidate)) return candidate;
  }
  return null;
}

function stageClangPlatform(p, { distDir, outDir, version, llvmVer, tag, tmpRoot }) {
  const archiveName = `libatlas-clang-${tag}-${p.target}.tar.gz`;
  const archivePath = path.join(distDir, archiveName);
  if (!fs.existsSync(archivePath)) {
    throw new Error(`Missing sidecar archive: ${archivePath}`);
  }
  const unpackDir = path.join(tmpRoot, p.target);
  extractArchive(archivePath, unpackDir, 'tar.gz');

  const libSrc = path.join(unpackDir, p.libRel);
  if (!fs.existsSync(libSrc) || fs.statSync(libSrc).size === 0) {
    throw new Error(`Archive ${archiveName} missing non-empty library: ${p.libRel}`);
  }
  if (!findResourceStddef(unpackDir)) {
    throw new Error(`Archive ${archiveName} missing bundled Clang resource headers (lib/clang/*/include/stddef.h)`);
  }
  const llvmLic = path.join(unpackDir, 'LLVM-LICENSE.txt');
  if (!fs.existsSync(llvmLic)) {
    throw new Error(`Archive ${archiveName} missing LLVM-LICENSE.txt`);
  }

  const pkgDir = path.join(outDir, p.dir);
  fs.mkdirSync(pkgDir, { recursive: true });
  const isWin = p.os === 'win32';
  if (isWin) {
    fs.cpSync(path.join(unpackDir, 'bin'), path.join(pkgDir, 'bin'), { recursive: true });
  }
  fs.cpSync(path.join(unpackDir, 'lib'), path.join(pkgDir, 'lib'), { recursive: true });
  if (!isWin) {
    fs.chmodSync(path.join(pkgDir, p.libRel), 0o755);
  }

  fs.copyFileSync(path.join(root, 'LICENSE'), path.join(pkgDir, 'LICENSE'));
  fs.copyFileSync(llvmLic, path.join(pkgDir, 'LLVM-LICENSE.txt'));
  fs.writeFileSync(
    path.join(pkgDir, 'README.md'),
    `# ${p.pkg}\n\nBundled single-pass \`libclang\` (LLVM ${llvmVer}, Atlas ABI v1) and Clang resource headers for \`${p.target}\`.\nInstalled automatically as an optional dependency of \`${SCOPE}/repo-atlas\`.\n`,
    'utf8'
  );

  const files = isWin
    ? ['bin/', 'lib/', 'LICENSE', 'LLVM-LICENSE.txt', 'README.md']
    : ['lib/', 'LICENSE', 'LLVM-LICENSE.txt', 'README.md'];
  const manifest = {
    name: p.pkg,
    version,
    description: `Bundled single-pass libclang (LLVM ${llvmVer}, Atlas ABI v1) for ${p.os}-${p.cpu}`,
    license: LICENSE_FIELD,
    os: [p.os],
    cpu: [p.cpu],
    ...(p.libc ? { libc: [p.libc] } : {}),
    files,
    repository: { type: 'git', url: REPO_URL },
    homepage: HOMEPAGE,
    publishConfig: { access: 'public' },
  };
  writeJson(path.join(pkgDir, 'package.json'), manifest);
}

export function stageClangAll({ distDir, outDir, version, tag }) {
  const resolvedVersion = version || clangVersion();
  const llvmVer = clangLlvmVersion();
  const resolvedTag = tag || `clang-v${resolvedVersion}`;
  fs.rmSync(outDir, { recursive: true, force: true });
  fs.mkdirSync(outDir, { recursive: true });

  const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'repo-atlas-stage-clang-'));
  try {
    for (const p of CLANG_PLATFORMS) {
      stageClangPlatform(p, {
        distDir,
        outDir,
        version: resolvedVersion,
        llvmVer,
        tag: resolvedTag,
        tmpRoot,
      });
    }
    const order = CLANG_PLATFORMS.map((p) => p.dir);
    writeJson(path.join(outDir, 'publish-order.json'), order);
    return { version: resolvedVersion, tag: resolvedTag, order };
  } finally {
    fs.rmSync(tmpRoot, { recursive: true, force: true });
  }
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const opts = parseArgs(process.argv.slice(2));
  const result = stageClangAll({
    distDir: path.resolve(opts.dist),
    outDir: path.resolve(opts.out),
    version: opts.version,
    tag: opts.tag,
  });
  console.log(`staged ${result.order.length} clang sidecar npm packages for v${result.version} (${result.tag}) -> ${path.resolve(opts.out)}`);
}
