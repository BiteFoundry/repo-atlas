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
      error: `Linux musl (e.g. Alpine) is not supported by ${pkg}; glibc 2.35+ is required.`,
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
  return env;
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
    process.stderr.write(
      `@bitefoundry/repo-atlas: failed to launch ${resolved.binPath}: ${res.error.message}\n`
    );
    process.exit(1);
  }
  if (res.signal) {
    process.kill(process.pid, res.signal);
  }
  process.exit(res.status ?? 1);
}

module.exports = run;
module.exports.resolveBinary = resolveBinary;
module.exports.envWithBinDir = envWithBinDir;
