import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { cpSync, mkdtempSync, mkdirSync, writeFileSync, readFileSync, rmSync, chmodSync, symlinkSync, readlinkSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import test from 'node:test';
import packageLicenses from '../../../scripts/package-licenses.cjs';
import { writeSetupNotices } from '../../../scripts/setup-notices.mjs';

const desktop = fileURLToPath(new URL('..', import.meta.url));
const posix = process.platform !== 'win32';

test('Desktop, CLI and Windows Setup carry the project attribution verbatim', async t => {
  const workspace = mkdtempSync(path.join(os.tmpdir(), 'axiom notices '));
  t.after(() => rmSync(workspace, { recursive: true, force: true }));
  for (const file of ['LICENSE', 'NOTICE', 'THIRD_PARTY.md', 'apps/axiom-setup/resources/licenses']) {
    cpSync(path.resolve(desktop, '../..', file), path.join(workspace, file), { recursive: true });
  }
  // Exercise the real packager without fetching dependencies for every Rust target.
  mkdirSync(path.join(workspace, 'src'));
  writeFileSync(path.join(workspace, 'src/lib.rs'), '');
  writeFileSync(path.join(workspace, 'Cargo.toml'), '[package]\nname = "fixture"\nversion = "0.1.0"\nedition = "2024"\n');
  execFileSync('cargo', ['generate-lockfile', '--offline'], { cwd: workspace });

  const notice = readFileSync(path.join(workspace, 'NOTICE'), 'utf8');
  assert.match(notice, /^Copyright \d{4} Astrea Foundation$/m);
  const licenses = path.join(workspace, 'licenses');
  await packageLicenses(workspace, licenses);
  assert.equal(readFileSync(path.join(licenses, 'NOTICE'), 'utf8'), notice);

  const setup = path.join(workspace, 'setup-licenses.txt');
  await writeSetupNotices(workspace, setup);
  assert.ok(readFileSync(setup, 'utf8').includes(`===== NOTICE =====\n\n${notice}`));
});

test('the packaged renderer can play conversation-local video blobs', () => {
  const html = readFileSync(path.join(desktop, 'src/renderer/index.html'), 'utf8');
  const policy = /<meta\s+http-equiv="Content-Security-Policy"\s+content="([^"]+)"/i.exec(html)?.[1];
  assert.ok(policy, 'renderer content policy is present');
  const directives = policy.split(';').map(directive => directive.trim().split(/\s+/));
  const media = directives.find(([name]) => name === 'media-src')?.slice(1);
  assert.deepEqual(media?.sort(), ["'self'", 'blob:']);
});

test('AppImage CLI bypasses Electron and preserves arguments and exit status', { skip: !posix }, () => {
  const root = mkdtempSync(path.join(os.tmpdir(), 'axiom package '));
  try {
    mkdirSync(path.join(root, 'resources/bin'), { recursive: true });
    writeFileSync(path.join(root, 'AppRun'), readFileSync(path.join(desktop, 'build/AppRun')), { mode: 0o755 });
    const cli = path.join(root, 'resources/bin/axiomcli');
    writeFileSync(cli, '#!/bin/sh\nprintf "%s\\n" "$@"\nexit 17\n', { mode: 0o755 });
    const result = spawnSync(path.join(root, 'AppRun'), ['--axiom-cli', 'exec', 'spaces $HOME `literal`'], { encoding: 'utf8' });
    assert.equal(result.status, 17, result.stderr);
    assert.equal(result.stdout, 'exec\nspaces $HOME `literal`\n');
    const astreaCli = path.join(root, 'resources/bin/astrea');
    writeFileSync(astreaCli, '#!/bin/sh\nprintf "astrea:%s\\n" "$*"\n', { mode: 0o755 });
    const astreaResult = spawnSync(path.join(root, 'AppRun'), ['--astrea-cli', '--version'], { encoding: 'utf8' });
    assert.equal(astreaResult.status, 0, astreaResult.stderr);
    assert.equal(astreaResult.stdout, 'astrea:--version\n');
    const aliasResult = spawnSync(path.join(root, 'AppRun'), ['--axiom-cli', '--version'], { encoding: 'utf8' });
    assert.equal(aliasResult.status, 0, aliasResult.stderr);
    assert.equal(aliasResult.stdout, 'astrea:--version\n');
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test('macOS package preserves unrelated commands and accepts its own link on upgrades', { skip: !posix }, () => {
  const volume = mkdtempSync(path.join(os.tmpdir(), 'axiom pkg '));
  try {
    const bin = path.join(volume, 'usr/local/bin');
    mkdirSync(bin, { recursive: true });
    const preinstall = path.join(desktop, 'build/pkg-scripts/preinstall');
    const invoke = () => spawnSync('/bin/sh', [preinstall, 'package', '/Applications', volume], { encoding: 'utf8' });
    assert.equal(invoke().status, 0);
    for (const command of ['astreaai', 'astrea', 'axiomcli']) {
      const link = path.join(bin, command);
      writeFileSync(link, 'another installation');
      assert.notEqual(invoke().status, 0);
      assert.equal(readFileSync(link, 'utf8'), 'another installation');
      rmSync(link);
      symlinkSync('/different/' + command, link);
      assert.notEqual(invoke().status, 0);
      rmSync(link);
      symlinkSync('/Applications/Axiom.app/Contents/Resources/bin/axiomcli', link);
      assert.equal(invoke().status, 0);
      assert.equal(readlinkSync(link), '/Applications/Axiom.app/Contents/Resources/bin/axiomcli');
      rmSync(link);
      symlinkSync('/Applications/Astrea.app/Contents/Resources/bin/astrea', link);
      assert.equal(invoke().status, 0);
      rmSync(link);
    }
  } finally { rmSync(volume, { recursive: true, force: true }); }
});

test('AppImage install updates in place, registers CLI, and keeps account data', { skip: !posix || process.getuid?.() === 0 }, () => {
  const home = mkdtempSync(path.join(os.tmpdir(), 'axiom home '));
  try {
    const source = path.join(home, 'download.AppImage');
    const data = path.join(home, '.local/share/axiom/accounts/test/desktop');
    mkdirSync(data, { recursive: true });
    writeFileSync(path.join(data, 'state.sqlite3'), 'preserved');
    writeFileSync(source, '#!/bin/sh\nprintf "v1 %s\\n" "$*"\n', { mode: 0o755 });
    const env = { ...process.env, HOME: home, APPIMAGE: source, APPDIR: '' };
    const run = () => spawnSync('/bin/sh', [path.join(desktop, 'scripts/install-appimage.sh')], { env, encoding: 'utf8' });
    assert.equal(run().status, 0);
    const astreaAiCli = path.join(home, '.local/bin/astreaai');
    const astreaCli = path.join(home, '.local/bin/astrea');
    const cli = path.join(home, '.local/bin/axiomcli');
    assert.equal(spawnSync(astreaAiCli, ['--version'], { env, encoding: 'utf8' }).stdout, 'v1 --astrea-cli --version\n');
    assert.equal(spawnSync(astreaCli, ['--version'], { env, encoding: 'utf8' }).stdout, 'v1 --astrea-cli --version\n');
    assert.equal(spawnSync(cli, ['--version'], { env, encoding: 'utf8' }).stdout, 'v1 --astrea-cli --version\n');
    const desktopEntry = readFileSync(path.join(home, '.local/share/applications/stream.axiom.desktop.desktop'), 'utf8');
    assert.match(desktopEntry, /^Name=AstreaAI$/m);
    assert.match(desktopEntry, /^StartupWMClass=AstreaAI$/m);
    writeFileSync(source, '#!/bin/sh\nprintf "v2 %s\\n" "$*"\n');
    assert.equal(run().status, 0);
    assert.equal(spawnSync(astreaAiCli, ['--version'], { env, encoding: 'utf8' }).stdout, 'v2 --astrea-cli --version\n');
    assert.equal(spawnSync(astreaCli, ['--version'], { env, encoding: 'utf8' }).stdout, 'v2 --astrea-cli --version\n');
    assert.equal(spawnSync(cli, ['--version'], { env, encoding: 'utf8' }).stdout, 'v2 --astrea-cli --version\n');
    assert.equal(readFileSync(path.join(data, 'state.sqlite3'), 'utf8'), 'preserved');
    assert.equal(readFileSync(path.join(home, '.bashrc'), 'utf8').split('# Axiom CLI PATH').length, 2);
    rmSync(cli);
    writeFileSync(cli, 'external-cli');
    assert.notEqual(run().status, 0);
    assert.equal(readFileSync(cli, 'utf8'), 'external-cli');
  } finally { rmSync(home, { recursive: true, force: true }); }
});
