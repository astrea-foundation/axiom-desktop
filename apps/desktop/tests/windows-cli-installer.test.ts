import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../../..', import.meta.url));
const nsi = await readFile(path.join(root, 'scripts/cli-installer.nsi'), 'utf8');
const packager = await readFile(path.join(root, 'scripts/package-cli.mjs'), 'utf8');
const verifyScriptPath = fileURLToPath(new URL('../build/windows-cli-verify.ps1', import.meta.url));
const verifyScript = await readFile(verifyScriptPath, 'utf8');

test('Windows CLI NSIS installer verifies payloads via a dedicated signed helper script', () => {
  assert.match(nsi, /!ifndef VERIFY_SCRIPT[\s\S]*windows-cli-verify\.ps1[\s\S]*!endif/);
  assert.match(
    nsi,
    /!macro VerifyAstreaPayload cpu[\s\S]*InitPluginsDir[\s\S]*File "\/oname=\$PLUGINSDIR\\windows-cli-verify\.ps1" "\$\{VERIFY_SCRIPT\}"[\s\S]*-File "\$PLUGINSDIR\\windows-cli-verify\.ps1" -InstallDir "\$INSTDIR" -CliSha256 "\$\{ASTREA_CLI_\$\{cpu\}\}" -ProxySha256 "\$\{ASTREA_PROXY_\$\{cpu\}\}"/,
  );
  // Never inline PowerShell -Command or raw \' escapes inside NSIS single-quoted strings.
  assert.doesNotMatch(nsi, /-Command\b/);
  assert.doesNotMatch(nsi, /(?<!\$)\\'/);
  assert.match(packager, /windows-cli-verify\.ps1/);
  assert.match(packager, /pendingWindowsSign\.push\(verifyScript\)/);
  assert.match(packager, /\/DVERIFY_SCRIPT=\$\{verifyScript\}/);
  assert.doesNotMatch(verifyScript, /Get-FileHash|ReadAllBytes/i);
  assert.match(verifyScript, /\[Security\.Cryptography\.SHA256\]::Create\(\)/);
  assert.match(verifyScript, /ReparsePoint/);
});

test('windows-cli-verify.ps1 validates exact SHA-256 digests and fails closed on tampering', async t => {
  const host = process.platform === 'win32' ? 'powershell.exe' : 'pwsh';
  if (spawnSync(host, ['-NoProfile', '-Command', 'exit 0']).error?.message.includes('ENOENT')) {
    t.skip('PowerShell unavailable');
    return;
  }
  const parseCheck = spawnSync(
    host,
    [
      '-NoProfile',
      '-NonInteractive',
      '-Command',
      '$tokens=$null;$errors=$null;$null=[Management.Automation.Language.Parser]::ParseFile($env:ASTREA_VERIFY_SCRIPT,[ref]$tokens,[ref]$errors);if($errors.Count){throw ($errors|Out-String)}',
    ],
    { encoding: 'utf8', env: { ...process.env, ASTREA_VERIFY_SCRIPT: verifyScriptPath } },
  );
  assert.equal(parseCheck.status, 0, parseCheck.stdout + parseCheck.stderr);

  const temp = await mkdtemp(path.join(os.tmpdir(), 'astrea-cli-verify-'));
  t.after(() => rm(temp, { recursive: true, force: true }));
  const installDir = path.join(temp, "AstreaCLI espace-é O'Brien [1]");
  const binDir = path.join(installDir, 'bin');
  await mkdir(binDir, { recursive: true });

  const cliBytes = Buffer.from('astrea-cli-binary-fixture');
  const proxyBytes = Buffer.from('astrea-proxy-binary-fixture');
  const cliPath = path.join(binDir, 'astrea.exe');
  const proxyPath = path.join(binDir, 'astrea-proxy.exe');
  await writeFile(cliPath, cliBytes);
  await writeFile(proxyPath, proxyBytes);

  const cliHash = createHash('sha256').update(cliBytes).digest('hex');
  const proxyHash = createHash('sha256').update(proxyBytes).digest('hex');

  const runVerify = (cliSha: string, proxySha: string) =>
    spawnSync(
      host,
      [
        '-NoProfile',
        '-NonInteractive',
        '-ExecutionPolicy',
        'Bypass',
        '-File',
        verifyScriptPath,
        '-InstallDir',
        installDir,
        '-CliSha256',
        cliSha,
        '-ProxySha256',
        proxySha,
      ],
      { encoding: 'utf8' },
    );

  // Lowercase (Node digest('hex')) and uppercase (.NET BitConverter) digests both verify.
  const okLower = runVerify(cliHash, proxyHash);
  assert.equal(okLower.status, 0, okLower.stdout + okLower.stderr);
  const okUpper = runVerify(cliHash.toUpperCase(), proxyHash.toUpperCase());
  assert.equal(okUpper.status, 0, okUpper.stdout + okUpper.stderr);

  // Tampered CLI binary is rejected.
  await writeFile(cliPath, Buffer.from('tampered-cli'));
  assert.notEqual(runVerify(cliHash, proxyHash).status, 0);
  await writeFile(cliPath, cliBytes);

  // Tampered proxy binary is rejected.
  await writeFile(proxyPath, Buffer.from('tampered-proxy'));
  assert.notEqual(runVerify(cliHash, proxyHash).status, 0);
  await writeFile(proxyPath, proxyBytes);

  // Malformed expected digest is rejected.
  assert.notEqual(runVerify('not-a-sha256', proxyHash).status, 0);

  // Missing binary is rejected.
  await rm(proxyPath);
  assert.notEqual(runVerify(cliHash, proxyHash).status, 0);
  await writeFile(proxyPath, proxyBytes);

  // Non-file directory masquerading as a binary is rejected.
  await rm(cliPath);
  await mkdir(cliPath);
  assert.notEqual(runVerify(cliHash, proxyHash).status, 0);
});
