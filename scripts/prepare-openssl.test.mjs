import assert from 'node:assert/strict';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import {
  computeOpensslCacheKey,
  extractOpensslSrcLockStanza,
  verifyPrebuiltOpenssl,
} from './prepare-openssl.mjs';

test('extracts the exact pinned openssl-src stanza from Cargo.lock', () => {
  const lock = `
[[package]]
name = "other"
version = "1.0.0"

[[package]]
name = "openssl-src"
version = "400.0.2+4.0.3"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "deadbeef"
`;
  const parsed = extractOpensslSrcLockStanza(lock);
  assert.equal(parsed.crateVersion, '400.0.2+4.0.3');
  assert.equal(parsed.upstreamVersion, '4.0.3');
  assert.match(parsed.stanza, /checksum = "deadbeef"/);
  assert.throws(() => extractOpensslSrcLockStanza('[[package]]\nname = "other"\n'), /Expected exactly one/);
});

test('computes a deterministic key for the checked-in OpenSSL 4.0.3 vendoring patch', async () => {
  const first = await computeOpensslCacheKey();
  const second = await computeOpensslCacheKey();
  assert.equal(first.key, second.key);
  assert.match(first.key, /^[0-9a-f]{24}$/);
  assert.equal(first.upstreamVersion, '4.0.3');
});

test('verifyPrebuiltOpenssl accepts matching key, version header, and static libraries and rejects mismatches', async (t) => {
  const dir = await mkdtemp(path.join(os.tmpdir(), 'axiom-openssl-verify-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  await mkdir(path.join(dir, 'include/openssl'), { recursive: true });
  await mkdir(path.join(dir, 'lib'), { recursive: true });
  await writeFile(path.join(dir, 'openssl-key.txt'), 'abc123\n');
  await writeFile(
    path.join(dir, 'include/openssl/opensslv.h'),
    '#define OPENSSL_VERSION_STR "4.0.3"\n',
  );
  const libs = process.platform === 'win32' ? ['libcrypto.lib', 'libssl.lib'] : ['libcrypto.a', 'libssl.a'];
  for (const lib of libs) {
    await writeFile(path.join(dir, 'lib', lib), 'static archive fixture');
  }

  assert.equal(await verifyPrebuiltOpenssl(dir, 'abc123', '4.0.3'), true);
  assert.equal(await verifyPrebuiltOpenssl(dir, 'different', '4.0.3'), false);
  assert.equal(await verifyPrebuiltOpenssl(dir, 'abc123', '4.0.4'), false);
  await rm(path.join(dir, 'lib', libs[0]));
  assert.equal(await verifyPrebuiltOpenssl(dir, 'abc123', '4.0.3'), false);
});
