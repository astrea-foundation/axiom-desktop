import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { readFileSync, mkdtempSync, mkdirSync, readdirSync, writeFileSync, rmSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
import test from 'node:test';

const require = createRequire(import.meta.url);
const { signingSettings } = require('../scripts/windows-signing.cjs');
const unsignedEnvironment = require('../scripts/unsigned-environment.cjs');
const desktop = fileURLToPath(new URL('..', import.meta.url));
const root = fileURLToPath(new URL('../../..', import.meta.url));
const settings = {
  AXIOM_SIGNING_ENDPOINT: 'https://eus.codesigning.azure.net/',
  AXIOM_SIGNING_ACCOUNT: 'astrealabssigning',
  AXIOM_SIGNING_PROFILE: 'axiom-production',
  AXIOM_SIGNING_PUBLISHER: 'Astrea Labs, Inc.',
};

test('production signer requires complete, regional Azure configuration', () => {
  assert.equal(signingSettings(settings).PUBLISHER, 'Astrea Labs, Inc.');
  for (const key of Object.keys(settings)) {
    assert.throws(() => signingSettings({ ...settings, [key]: '' }), new RegExp(key));
    assert.throws(() => signingSettings({ ...settings, [key]: 'first\nsecond' }));
  }
  for (const endpoint of ['http://eus.codesigning.azure.net', 'https://evil.test', 'https://eus.codesigning.azure.net.evil.test', 'https://eus.codesigning.azure.net/path', 'https://user@eus.codesigning.azure.net']) {
    assert.throws(() => signingSettings({ ...settings, AXIOM_SIGNING_ENDPOINT: endpoint }), /regional/);
  }
  assert.throws(() => signingSettings({ ...settings, AXIOM_SIGNING_PROFILE: '../other-profile' }));
});

test('batch Windows signer exports signFiles and validates host and input paths', () => {
  const signer = require('../scripts/windows-signing.cjs');
  assert.equal(typeof signer.signFiles, 'function');
  const prev = Object.fromEntries(Object.keys(settings).map(k => [k, process.env[k]]));
  Object.assign(process.env, settings);
  try {
    if (process.platform !== 'win32' || process.arch !== 'x64') {
      assert.throws(() => signer.signFiles(['a.exe']), /x64 Windows signing host/);
    } else {
      assert.throws(() => signer.signFiles([]), /At least one file path/);
      assert.throws(() => signer.signFiles(['bad,path.exe']), /Invalid Windows signing path/);
      assert.throws(() => signer.signFiles(['bad\npath.exe']), /Invalid Windows signing path/);
    }
  } finally {
    for (const [k, v] of Object.entries(prev)) {
      if (v === undefined) delete process.env[k];
      else process.env[k] = v;
    }
  }
});

test('unsigned packaging strips every signing credential family without mutating its caller', () => {
  const source = { ...settings, PATH: '/bin', CSC_LINK: 'pfx', WIN_CSC_LINK: 'pfx', WIN_CSC_KEY_PASSWORD: 'password', AZURE_CLIENT_SECRET: 'secret', APPLE_ID: 'apple', CSC_IDENTITY_AUTO_DISCOVERY: 'true' };
  assert.deepEqual(unsignedEnvironment(source), { PATH: '/bin', CSC_IDENTITY_AUTO_DISCOVERY: 'false' });
  assert.equal(source.WIN_CSC_LINK, 'pfx');
});

test('electron-builder config loads its real SHA256 signing hook and fails without configuration', () => {
  const code = `const c=require('./electron-builder.windows-signing.cjs'); const hook=require(c.win.signtoolOptions.sign); console.log(JSON.stringify({force:c.forceCodeSigning,publisher:c.win.signtoolOptions.publisherName,hashes:c.win.signtoolOptions.signingHashAlgorithms,hook:typeof hook.sign}));`;
  const result = spawnSync(process.execPath, ['-e', code], { cwd: desktop, env: { ...process.env, ...settings }, encoding: 'utf8' });
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(JSON.parse(result.stdout), { force: true, publisher: 'Astrea Labs, Inc.', hashes: ['sha256'], hook: 'function' });
  const missing = spawnSync(process.execPath, ['-e', code], { cwd: desktop, env: unsignedEnvironment(process.env), encoding: 'utf8' });
  assert.notEqual(missing.status, 0);
});

test('afterPack batch-signs root DLLs, added Windows runtime and launcher files and propagates signing failure', async () => {
  const directory = mkdtempSync(path.join(os.tmpdir(), 'axiom signing '));
  const resources = path.join(directory, 'resources');
  const modules = ['../../../scripts/package-licenses.cjs', '../scripts/bundle-windows-runtime.cjs'];
  const saved = modules.map(name => { const id=require.resolve(name); require(id); return [id, require.cache[id]!.exports] as const; });
  const signer = require('../scripts/windows-signing.cjs');
  const originalSignFiles = signer.signFiles;
  const direct = require('../../../scripts/direct-bundle.cjs');
  const originalCopy = direct.copyBundles;
  const originalBundle = process.env.AXIOM_DIRECT_BUNDLE;
  try {
    for (const [id] of saved) require.cache[id]!.exports = async () => {};
    writeFileSync(path.join(directory,'Astrea.exe'),'electron executable fixture');
    writeFileSync(path.join(directory,'ffmpeg.dll'),'electron dll fixture');
    mkdirSync(path.join(resources,'bin'), {recursive:true});
    writeFileSync(path.join(resources,'bin/vcruntime140.dll'),'runtime fixture');
    writeFileSync(path.join(resources,'bin/astrea.exe'),'native executable fixture');
    mkdirSync(path.join(resources,'launchers'), {recursive:true});
    const launchers = ['astrea.exe','astreaai.exe','axiomcli.exe'];
    for (const name of launchers) writeFileSync(path.join(resources,'launchers',name),'launcher fixture');
    mkdirSync(path.join(resources,'installer'), {recursive:true});
    writeFileSync(path.join(resources,'installer/windows-cli-path.ps1'),'installer fixture');
    mkdirSync(path.join(resources,'direct/win32-x64/runtime'), {recursive:true});
    writeFileSync(path.join(resources,'direct/win32-x64/runtime/axiom-direct-verify.exe'),'frozen verifier fixture');
    const batches: string[][] = [];
    let directCopies=0;
    // This fixture isolates afterPack's signing orchestration. The separate
    // direct-bundle suite validates the real inventory and signature checks.
    process.env.AXIOM_DIRECT_BUNDLE=directory;
    direct.copyBundles=async (_resources:string,_bundle:string,options:{signed:boolean})=>{
      assert.equal(options.signed,directCopies<2);directCopies++;
    };
    signer.signFiles = (files: string[]) => batches.push(files);
    // Deliberately has no private electron-builder signing methods.
    const context = {electronPlatformName:'win32', appOutDir:directory, packager:{projectDir:desktop, getResourcesDir:()=>resources, config:{forceCodeSigning:true, extraMetadata:{axiomUpdateFormat:'exe'}}}};
    const afterPack = require('../scripts/after-pack.cjs');
    await afterPack(context);
    assert.equal(batches.length, 1);
    assert.deepEqual(batches[0]!.map(file=>path.relative(directory,file).replaceAll(path.sep,'/')).sort(), [
      'ffmpeg.dll','resources/bin/astrea.exe','resources/bin/vcruntime140.dll','resources/installer/windows-cli-path.ps1',
      ...launchers.map(name=>`resources/launchers/${name}`),
    ]);
    // PowerShell prefers a .ps1 on PATH and then refuses to run it by default.
    assert.deepEqual(readdirSync(path.join(resources,'launchers')).sort(), ['astrea.cmd','astrea.exe','astreaai.cmd','astreaai.exe','axiomcli.cmd','axiomcli.exe']);
    signer.signFiles = () => { throw new Error('signing service rejected'); };
    await assert.rejects(afterPack(context), /signing service rejected/);
    context.packager.config.forceCodeSigning=false;
    await afterPack(context);
    assert.equal(directCopies,3);
  } finally {
    signer.signFiles=originalSignFiles;
    direct.copyBundles=originalCopy;
    if(originalBundle===undefined)delete process.env.AXIOM_DIRECT_BUNDLE;else process.env.AXIOM_DIRECT_BUNDLE=originalBundle;
    for (const [id, exports] of saved) require.cache[id]!.exports=exports;
    rmSync(directory,{recursive:true,force:true});
  }
});

test('afterPack finds the verifier bundle from the workspace when Electron changes directories', async () => {
  const directory = mkdtempSync(path.join(os.tmpdir(), 'axiom bundle root '));
  const workspace = path.join(directory, 'workspace');
  const projectDir = path.join(workspace, 'apps', 'desktop');
  const resources = path.join(directory, 'resources');
  const relativeBundle = path.join('.local', 'direct', 'bundle');
  const absoluteBundle = path.join(workspace, relativeBundle);
  const licensesId = require.resolve('../../../scripts/package-licenses.cjs');
  require(licensesId);
  const licenses = require.cache[licensesId]!.exports;
  const direct = require('../../../scripts/direct-bundle.cjs');
  const originalCopy = direct.copyBundles;
  const originalBundle = process.env.AXIOM_DIRECT_BUNDLE;
  try {
    mkdirSync(projectDir, {recursive: true});
    mkdirSync(absoluteBundle, {recursive: true});
    writeFileSync(path.join(absoluteBundle, 'resolver-fixture.txt'), 'workspace verifier fixture');
    require.cache[licensesId]!.exports = async () => {};
    // Inventory, architecture and signature validation remain in direct-bundle's
    // separate suite. This boundary check performs real I/O using the path that
    // afterPack passes to that strict copier, outside the test process's cwd.
    direct.copyBundles = async (output: string, bundle: string) => {
      const content = readFileSync(path.join(bundle, 'resolver-fixture.txt'), 'utf8');
      writeFileSync(path.join(output, 'copied-verifier.txt'), content);
    };
    const context = {electronPlatformName: 'darwin', arch: 3, appOutDir: resources,
      packager: {projectDir, getResourcesDir: () => resources,
        config: {forceCodeSigning: true, extraMetadata: {axiomUpdateFormat: 'pkg'}}}};
    const afterPack = require('../scripts/after-pack.cjs');
    for (const bundle of [relativeBundle, absoluteBundle]) {
      process.env.AXIOM_DIRECT_BUNDLE = bundle;
      await afterPack(context);
      assert.equal(readFileSync(path.join(resources, 'copied-verifier.txt'), 'utf8'), 'workspace verifier fixture');
    }
  } finally {
    direct.copyBundles = originalCopy;
    require.cache[licensesId]!.exports = licenses;
    if (originalBundle === undefined) delete process.env.AXIOM_DIRECT_BUNDLE; else process.env.AXIOM_DIRECT_BUNDLE = originalBundle;
    rmSync(directory, {recursive: true, force: true});
  }
});

test('unpacked build input is restricted to the explicit unsigned Windows path', () => {
  for (const args of [['--win', '--arm64', '--dir'], ['--mac', '--arm64', '--unsigned', '--dir']]) {
    const result = spawnSync(process.execPath, ['scripts/package-desktop.mjs', ...args], { cwd: desktop, encoding: 'utf8' });
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /--dir is only for unsigned native Windows/);
  }
});

test('signed release uses the protected native-build/sign workflow', () => {
  const read = (file: string) => readFileSync(`${root}/.github/workflows/${file}`, 'utf8');
  const release = read('release.yml');
  const inputs = read('windows-inputs.yml');
  assert.match(release, /needs: preflight\s+uses: \.\/\.github\/workflows\/windows-inputs\.yml/);
  assert.match(release, /windows-desktop:\s+needs: \[windows-inputs, live-evaluation\][\s\S]*?uses: \.\/\.github\/workflows\/windows-signed\.yml/);
  assert.doesNotMatch(release, /WINDOWS_CERTIFICATE/);
  assert.doesNotMatch(inputs, /id-token: write|environment:|secrets\.|azure\/login/);
  assert.match(inputs, /git merge-base --is-ancestor HEAD origin\/main/);
  assert.match(inputs, /native-input\.mjs win/);
  const workflow = read('windows-signed.yml');
  assert.match(workflow, /environment: windows-signing/);
  assert.equal(workflow.match(/id-token: write/g)?.length, 1);
  assert.match(workflow, /git merge-base --is-ancestor HEAD origin\/main/);
  assert.match(workflow, /windows-11-arm/);
  assert.match(workflow, /runs-on: windows-2025/);
  assert.doesNotMatch(workflow, /test-windows-install|windows-signed-candidate/);
  assert.match(release, /Sign the complete final-byte inventory/);
  assert.match(workflow, /package-cli.mjs/);
  for (const artifact of ['windows-native-x64', 'windows-native-arm64', 'windows-setup-input-x64', 'windows-direct-verifier-x64']) {
    assert.ok(workflow.includes('name: ' + artifact));
  }
  assert.match(workflow, /package-desktop.mjs --win --universal/);
  assert.match(workflow, /package-cli.mjs --win --universal/);
  const [signing, verification] = workflow.split('\n  sign:')[1].split('\n  verify:');
  assert.doesNotMatch(signing, /matrix:/);
  assert.match(verification, /needs: sign[\s\S]*matrix:[\s\S]*arch: x64[\s\S]*arch: arm64/);
  assert.match(verification, /verify-windows-install\.ps1[\s\S]*matrix\.arch/);
  assert.match(verification, /upgrade:[\s\S]*needs: sign[\s\S]*verify-windows-upgrade\.ps1/);
});

const pwsh = process.env.AXIOM_TEST_PWSH || 'pwsh';
const hasPowerShell = spawnSync(pwsh, ['-NoProfile', '-Command', '$PSVersionTable.PSVersion.ToString()']).status === 0;
test('PowerShell signing scripts parse and signature checks fail closed', { skip: !hasPowerShell }, () => {
  const result = spawnSync(pwsh, ['-NoProfile', '-NonInteractive', '-File', 'tests/windows-signature-checks.ps1'], { cwd: desktop, encoding: 'utf8' });
  assert.equal(result.status, 0, result.stdout + result.stderr);
});
