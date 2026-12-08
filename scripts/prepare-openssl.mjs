import { createHash } from 'node:crypto';
import { spawnSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import {
  appendFile,
  copyFile,
  cp,
  mkdir,
  mkdtemp,
  readdir,
  readFile,
  rm,
  stat,
  writeFile,
} from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('..', import.meta.url));
const vendorDir = path.join(root, 'vendor/openssl-sys-0.9.118');

export function extractOpensslSrcLockStanza(lockText) {
  const blocks = lockText.split(/\r?\n\r?\n/);
  const matches = blocks.filter((block) => /^name = "openssl-src"$/m.test(block));
  if (matches.length !== 1) {
    throw new Error(`Expected exactly one openssl-src package in Cargo.lock, found ${matches.length}`);
  }
  const stanza = matches[0].trim();
  const versionMatch = /^version = "([^"]+)"$/m.exec(stanza);
  if (!versionMatch) {
    throw new Error('Could not parse openssl-src version from Cargo.lock');
  }
  const upstreamVersion = versionMatch[1].includes('+') ? versionMatch[1].split('+')[1] : null;
  return { stanza, crateVersion: versionMatch[1], upstreamVersion };
}

async function listFilesSorted(dir, prefix = '') {
  const entries = (await readdir(path.join(dir, prefix), { withFileTypes: true })).sort((a, b) =>
    a.name.localeCompare(b.name, 'en'),
  );
  const files = [];
  for (const entry of entries) {
    const rel = prefix ? `${prefix}/${entry.name}` : entry.name;
    if (entry.isDirectory()) {
      files.push(...(await listFilesSorted(dir, rel)));
    } else if (entry.isFile()) {
      files.push(rel);
    }
  }
  return files;
}

export async function computeOpensslCacheKey(workspaceRoot = root) {
  const vendored = path.join(workspaceRoot, 'vendor/openssl-sys-0.9.118');
  const lockText = await readFile(path.join(workspaceRoot, 'Cargo.lock'), 'utf8');
  const { stanza, crateVersion, upstreamVersion } = extractOpensslSrcLockStanza(lockText);

  const hash = createHash('sha256');
  hash.update('openssl-prebuilt-v1\n');
  hash.update(`${stanza}\n`);

  const manifest = await readFile(path.join(vendored, 'Cargo.toml'));
  hash.update('Cargo.toml\0');
  hash.update(manifest);

  const buildFiles = await listFilesSorted(path.join(vendored, 'build'));
  for (const rel of buildFiles) {
    hash.update(`build/${rel}\0`);
    hash.update(await readFile(path.join(vendored, 'build', rel)));
  }

  return {
    key: hash.digest('hex').slice(0, 24),
    crateVersion,
    upstreamVersion,
  };
}

export async function verifyPrebuiltOpenssl(installDir, expectedKey, expectedUpstreamVersion) {
  const keyFile = path.join(installDir, 'openssl-key.txt');
  let recordedKey = '';
  try {
    recordedKey = (await readFile(keyFile, 'utf8')).trim();
  } catch {
    return false;
  }
  if (recordedKey !== expectedKey) return false;

  const headerPath = path.join(installDir, 'include/openssl/opensslv.h');
  let header = '';
  try {
    header = await readFile(headerPath, 'utf8');
  } catch {
    return false;
  }
  if (expectedUpstreamVersion && !header.includes(`"${expectedUpstreamVersion}"`)) {
    return false;
  }

  const requiredLibs =
    process.platform === 'win32'
      ? ['libcrypto.lib', 'libssl.lib']
      : ['libcrypto.a', 'libssl.a'];

  for (const libSubdir of ['lib', 'lib64']) {
    const dir = path.join(installDir, libSubdir);
    let ok = true;
    for (const lib of requiredLibs) {
      try {
        const st = await stat(path.join(dir, lib));
        if (!st.isFile() || st.size === 0) ok = false;
      } catch {
        ok = false;
      }
    }
    if (ok) return true;
  }
  return false;
}

async function findBuiltOpensslInstall(targetDir) {
  const buildRoot = path.join(targetDir, 'debug/build');
  const entries = await readdir(buildRoot, { withFileTypes: true });
  for (const entry of entries) {
    if (!entry.isDirectory() || !entry.name.startsWith('openssl-sys-')) continue;
    const candidate = path.join(buildRoot, entry.name, 'out/openssl-build/install');
    try {
      const st = await stat(path.join(candidate, 'include/openssl/opensslv.h'));
      if (st.isFile()) return candidate;
    } catch {
      // Keep scanning build script outputs.
    }
  }
  throw new Error(`Could not locate vendored OpenSSL build output under ${buildRoot}`);
}

async function copyStaticInstall(sourceInstall, destinationDir, key) {
  await rm(destinationDir, { recursive: true, force: true });
  await mkdir(destinationDir, { recursive: true });
  await cp(path.join(sourceInstall, 'include'), path.join(destinationDir, 'include'), {
    recursive: true,
  });

  const libExt = process.platform === 'win32' ? '.lib' : '.a';
  let copiedLibs = 0;
  for (const subdir of ['lib', 'lib64']) {
    const srcLibDir = path.join(sourceInstall, subdir);
    let entries;
    try {
      entries = await readdir(srcLibDir, { withFileTypes: true });
    } catch {
      continue;
    }
    const dstLibDir = path.join(destinationDir, subdir);
    await mkdir(dstLibDir, { recursive: true });
    for (const entry of entries) {
      if (!entry.isFile() || !entry.name.endsWith(libExt)) continue;
      await copyFile(path.join(srcLibDir, entry.name), path.join(dstLibDir, entry.name));
      copiedLibs++;
    }
  }
  if (copiedLibs < 2) {
    throw new Error(`Expected static OpenSSL libraries (${libExt}) in ${sourceInstall}, copied ${copiedLibs}`);
  }
  await writeFile(path.join(destinationDir, 'openssl-key.txt'), `${key}\n`);
}

function cleanOpensslBuildEnv(baseEnv, targetDir) {
  const env = { ...baseEnv, CARGO_TARGET_DIR: targetDir };
  for (const name of Object.keys(env)) {
    if (/(^|_)OPENSSL_(DIR|LIB_DIR|INCLUDE_DIR|NO_VENDOR|STATIC|LIBS)$/.test(name)) {
      delete env[name];
    }
  }
  if (process.platform === 'win32' && !env.OPENSSL_SRC_PERL) {
    // Git Bash's MSYS2 perl lacks Locale::Maketext::Simple needed by OpenSSL's Configure.
    const strawberryPerl = 'C:\\Strawberry\\perl\\bin\\perl.exe';
    if (existsSync(strawberryPerl)) {
      env.OPENSSL_SRC_PERL = strawberryPerl;
    }
  }
  return env;
}

async function buildPrebuiltOpenssl(destinationDir, key, upstreamVersion) {
  const tempTarget = await mkdtemp(path.join(os.tmpdir(), 'axiom-openssl-build-'));
  try {
    const env = cleanOpensslBuildEnv(process.env, tempTarget);
    const result = spawnSync('cargo', ['build', '--locked', '-p', 'openssl-sys'], {
      cwd: root,
      env,
      stdio: 'inherit',
    });
    if (result.error || result.status !== 0) {
      throw result.error ?? new Error(`Failed to build vendored openssl-sys (exit ${result.status})`);
    }
    const installDir = await findBuiltOpensslInstall(tempTarget);
    await copyStaticInstall(installDir, destinationDir, key);
    const valid = await verifyPrebuiltOpenssl(destinationDir, key, upstreamVersion);
    if (!valid) {
      throw new Error(`Built OpenSSL in ${destinationDir} failed version/library verification`);
    }
  } finally {
    await rm(tempTarget, { recursive: true, force: true });
  }
}

async function main() {
  const args = process.argv.slice(2);
  const meta = await computeOpensslCacheKey(root);

  if (args.length === 1 && args[0] === '--key') {
    process.stdout.write(`${meta.key}\n`);
    return;
  }

  if (args.length === 2 && args[0] === '--dir' && args[1]) {
    const installDir = path.resolve(args[1]);
    const hit = await verifyPrebuiltOpenssl(installDir, meta.key, meta.upstreamVersion);
    if (hit) {
      console.log(`Reusing prebuilt static OpenSSL ${meta.upstreamVersion ?? meta.crateVersion} (${meta.key}) from ${installDir}`);
    } else {
      console.log(`Building static OpenSSL ${meta.upstreamVersion ?? meta.crateVersion} (${meta.key}) into ${installDir}`);
      await buildPrebuiltOpenssl(installDir, meta.key, meta.upstreamVersion);
    }
    if (process.env.GITHUB_ENV) {
      await appendFile(
        process.env.GITHUB_ENV,
        `OPENSSL_NO_VENDOR=1\nOPENSSL_STATIC=1\nOPENSSL_DIR=${installDir}\n`,
      );
    }
    return;
  }

  throw new Error('Usage: node scripts/prepare-openssl.mjs [--key | --dir OUTPUT_DIR]');
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  await main();
}
