'use strict';

const { spawnSync } = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');

const TARGETS = {
  'linux:x64': '@bitefoundry/repo-atlas-linux-x64',
  'linux:arm64': '@bitefoundry/repo-atlas-linux-arm64',
  'win32:x64': '@bitefoundry/repo-atlas-win32-x64',
  'win32:arm64': '@bitefoundry/repo-atlas-win32-arm64',
  'darwin:arm64': '@bitefoundry/repo-atlas-darwin-arm64',
  'darwin:x64': '@bitefoundry/repo-atlas-darwin-x64',
};

const CLANG_TARGETS = {
  'linux:x64': { pkg: '@bitefoundry/repo-atlas-clang-linux-x64', rel: 'lib/libclang.so' },
  'linux:arm64': { pkg: '@bitefoundry/repo-atlas-clang-linux-arm64', rel: 'lib/libclang.so' },
  'win32:x64': { pkg: '@bitefoundry/repo-atlas-clang-win32-x64', rel: 'bin/libclang.dll' },
  'win32:arm64': { pkg: '@bitefoundry/repo-atlas-clang-win32-arm64', rel: 'bin/libclang.dll' },
  'darwin:arm64': { pkg: '@bitefoundry/repo-atlas-clang-darwin-arm64', rel: 'lib/libclang.dylib' },
  'darwin:x64': { pkg: '@bitefoundry/repo-atlas-clang-darwin-x64', rel: 'lib/libclang.dylib' },
};

function isLinuxMusl() {
  if (process.platform !== 'linux') return false;
  try {
    const header = process.report?.getReport?.()?.header;
    if (header && 'glibcVersionRuntime' in header) {
      return !header.glibcVersionRuntime;
    }
  } catch {
    // Fall through to filesystem probe.
  }
  return (
    fs.existsSync('/lib/ld-musl-x86_64.so.1') ||
    fs.existsSync('/lib/ld-musl-aarch64.so.1')
  );
}

function resolveBinary(binName) {
  const key = `${process.platform}:${process.arch}`;
  const pkg = TARGETS[key];
  if (!pkg) {
    return {
      error: `Unsupported platform ${process.platform}/${process.arch}. Supported targets: ${Object.keys(TARGETS).join(', ')}.`,
    };
  }
  if (isLinuxMusl()) {
    return {
      error: `Linux musl (e.g. Alpine) is not supported by ${pkg}; glibc 2.28+ is required.`,
    };
  }
  const exe = process.platform === 'win32' ? `${binName}.exe` : binName;
  try {
    return { binPath: require.resolve(`${pkg}/bin/${exe}`) };
  } catch {
    return {
      error: `Missing platform binary package ${pkg} (expected ${pkg}/bin/${exe}). Reinstall without --omit=optional / --no-optional.`,
    };
  }
}

function resolveBundledClang() {
  const key = `${process.platform}:${process.arch}`;
  const entry = CLANG_TARGETS[key];
  if (!entry || isLinuxMusl()) {
    return null;
  }
  try {
    return path.dirname(require.resolve(`${entry.pkg}/${entry.rel}`));
  } catch {
    return null;
  }
}

function envWithBinDir(binPath) {
  const binDir = path.dirname(binPath);
  const env = { ...process.env };
  const pathKey =
    process.platform === 'win32'
      ? Object.keys(env).find((k) => k.toLowerCase() === 'path') || 'Path'
      : 'PATH';
  const current = env[pathKey] || '';
  const sep = path.delimiter;
  if (current.split(sep)[0] !== binDir) {
    env[pathKey] = current ? `${binDir}${sep}${current}` : binDir;
  }
  // an empty LIBCLANG_PATH counts as unset, as in repo-atlas itself
  const libclangKeys = Object.keys(env).filter((k) =>
    process.platform === 'win32' ? k.toLowerCase() === 'libclang_path' : k === 'LIBCLANG_PATH'
  );
  if (!libclangKeys.some((k) => Boolean(env[k]))) {
    const clangDir = resolveBundledClang();
    if (clangDir) {
      for (const k of libclangKeys) delete env[k];
      env.LIBCLANG_PATH = clangDir;
    }
  }
  return env;
}

function diagnoseLaunchError(binPath, err) {
  const message = `failed to launch ${binPath}: ${err.message}`;
  if (err.code !== 'EACCES') return message;
  if (process.platform === 'win32') {
    return `${message}\nCheck Windows file permissions (ACLs) and security policy, or reinstall @bitefoundry/repo-atlas.`;
  }
  let mode;
  try {
    mode = fs.statSync(binPath).mode;
  } catch (statError) {
    return `${message}\nCould not stat the binary: ${statError.message}`;
  }
  const quoted = `'${binPath.replaceAll("'", "'\\''")}'`;
  if (!(mode & 0o111)) {
    return `${message}\nMissing execute bits. Reinstall @bitefoundry/repo-atlas or run chmod u+x ${quoted}`;
  }
  return (
    `${message}\nExecute bits are set. Check for a noexec mount (findmnt -T ${quoted}), ` +
    `ownership (ls -ld ${quoted}), and SELinux or AppArmor policy.`
  );
}

function run(binName) {
  const resolved = resolveBinary(binName);
  if (resolved.error) {
    process.stderr.write(`@bitefoundry/repo-atlas: ${resolved.error}\n`);
    process.exit(1);
  }

  // Let interactive TUI children handle Ctrl-C and restore raw terminal mode cleanly.
  const ignoreSigint = () => {};
  process.on('SIGINT', ignoreSigint);
  const res = spawnSync(resolved.binPath, process.argv.slice(2), {
    stdio: 'inherit',
    env: envWithBinDir(resolved.binPath),
  });
  process.off('SIGINT', ignoreSigint);

  if (res.error) {
    process.stderr.write(`@bitefoundry/repo-atlas: ${diagnoseLaunchError(resolved.binPath, res.error)}\n`);
    process.exit(1);
  }
  if (res.signal) {
    process.kill(process.pid, res.signal);
  }
  process.exit(res.status ?? 1);
}

module.exports = run;
module.exports.diagnoseLaunchError = diagnoseLaunchError;
module.exports.resolveBinary = resolveBinary;
module.exports.resolveBundledClang = resolveBundledClang;
module.exports.envWithBinDir = envWithBinDir;
