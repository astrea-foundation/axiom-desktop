import {copyFile, mkdir, mkdtemp, readFile, readdir, rm, writeFile, chmod} from 'node:fs/promises';
import {createHash} from 'node:crypto';
import {createRequire} from 'node:module';
import {tmpdir} from 'node:os';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
import {verifyNativeInput} from './native-input.mjs';
import {copyCliPayload} from './cli-payload.mjs';
import {spawnSync} from 'node:child_process';

const root = fileURLToPath(new URL('..', import.meta.url));
const args = process.argv.slice(2);
const flags = new Set(['--linux','--win','--mac','--x64','--arm64','--universal','--unsigned','--defer-notarize']);
for (let i=0;i<args.length;i++) {
  if (['--input','--output'].includes(args[i])) { if (!args[++i] || args[i].startsWith('--')) throw new Error('Missing directory argument'); }
  else if (!flags.has(args[i])) throw new Error(`Unknown packaging argument: ${args[i]}`);
}
if (args.filter(a=>['--linux','--win','--mac'].includes(a)).length !== 1 || args.filter(a=>['--x64','--arm64','--universal'].includes(a)).length !== 1) throw new Error('Choose one platform and architecture');
const arch = args.includes('--universal') ? 'universal' : args.includes('--arm64') ? 'arm64' : 'x64';
const platform = args.includes('--win') ? 'win' : args.includes('--mac') ? 'mac' : 'linux';
const unsigned = args.includes('--unsigned');
const deferNotarize = args.includes('--defer-notarize');
if (deferNotarize && (platform !== 'mac' || unsigned)) throw new Error('--defer-notarize is only for signed macOS PKG builds');
if (arch === 'universal' && platform === 'linux') throw new Error('Linux installers are architecture-specific');
const inputIndex = args.indexOf('--input'), outputIndex = args.indexOf('--output');
const input = inputIndex >= 0 ? path.resolve(args[inputIndex + 1]) : path.join(root, 'target/release');
const output = outputIndex >= 0 ? path.resolve(args[outputIndex + 1]) : path.join(root, 'apps/desktop/dist');
const version = /^version\s*=\s*"([^"]+)"/m.exec(await readFile(path.join(root, 'apps/axiomcli/Cargo.toml'), 'utf8'))[1];
if (!unsigned && !process.env.AXIOM_UPDATE_PUBLIC_KEYS) throw new Error('A release update trust key is required');
if ({win32:'win',darwin:'mac',linux:'linux'}[process.platform] !== platform) throw new Error('Build installers on their native OS');
function run(program, values, options = {}) {
  const result = spawnSync(program, values, {stdio: 'inherit', ...options});
  if (result.error || result.status !== 0) throw result.error ?? new Error(`${program} failed (${result.status})`);
  return result;
}
const temporary = await mkdtemp(path.join(tmpdir(), 'axiom-cli-package-'));
try {
  const format = {linux:'sh',mac:'pkg',win:'exe'}[platform];
  const payload = path.join(temporary, 'payload');
  const signScript = path.join(root,'apps/desktop/scripts/sign-windows.ps1');
  const pendingWindowsSign = [];
  async function prepare(arch, input, payload) {
    await mkdir(path.join(payload, 'bin'), {recursive:true}); await mkdir(output, {recursive:true});
    const extension = platform === 'win' ? '.exe' : '';
    for (const [sourceName, targetName] of [['axiomcli', 'astrea'], ['axiom-proxy', 'astrea-proxy']]) {
      const sourceBinary = `${sourceName}${extension}`;
      const targetBinary = `${targetName}${extension}`;
      await copyFile(path.join(input, sourceBinary), path.join(payload, 'bin', targetBinary));
      await chmod(path.join(payload, 'bin', targetBinary), 0o755);
      createRequire(import.meta.url)('./native-binary.cjs')(path.join(payload,'bin',targetBinary),platform,arch);
    }
    const cli = path.join(payload, 'bin', `astrea${extension}`);
    if (arch === process.arch || (arch === 'universal' && platform === 'mac')) {
      const reported = run(cli, ['--version'], {encoding:'utf8', stdio:'pipe'}).stdout.trim();
      if (reported !== `astrea ${version}` && reported !== `axiomcli ${version}`) throw new Error('CLI product version mismatch');
      if (!unsigned && run(cli, ['update','--trust-keys'], {encoding:'utf8',stdio:'pipe'}).stdout.trim() !== process.env.AXIOM_UPDATE_PUBLIC_KEYS) throw new Error('Compiled update trust key mismatch');
    }
    if (arch !== process.arch && arch !== 'universal') await verifyNativeInput(input, platform, arch);
    await writeFile(path.join(payload, 'axiom-install.json'), JSON.stringify({schemaVersion:1, product:'cli', format, versioned:platform==='linux'})+'\n');
    await createRequire(import.meta.url)('./package-licenses.cjs')(root, path.join(payload, 'licenses'));
    if (process.env.AXIOM_DIRECT_BUNDLE) {
      await createRequire(import.meta.url)('./direct-bundle.cjs').copyBundles(payload,process.env.AXIOM_DIRECT_BUNDLE,{
        platform:{mac:'darwin',win:'win32',linux:'linux'}[platform],architecture:arch,
        signed:!unsigned,teamId:process.env.APPLE_TEAM_ID,
      });
    } else if (!unsigned) throw new Error('A production AstreaAI verifier bundle is required for installers');
    if (platform !== 'win') {
      await copyFile(path.join(root,'scripts/cli-uninstall.sh'),path.join(payload,'uninstall.sh'));
      await chmod(path.join(payload,'uninstall.sh'),0o755);
    }
    if (platform === 'win') {
      const require = createRequire(import.meta.url);
      await require('../apps/desktop/scripts/bundle-windows-runtime.cjs')(payload, process.env.AXIOM_NATIVE_INPUT);
      const launchers = path.join(payload,'launchers');
      await mkdir(launchers,{recursive:true});
      for (const name of ['astreaai.exe','astrea.exe','axiomcli.exe']) await copyFile(path.join(input,'axiom-launcher.exe'),path.join(launchers,name));
      require('./native-binary.cjs')(path.join(launchers,'astrea.exe'),platform,arch);
      for (const name of ['astreaai.cmd','astrea.cmd','axiomcli.cmd','astrea-proxy.cmd','axiom-proxy.cmd']) await copyFile(path.join(root,'apps/desktop/build/cli',name),path.join(launchers,name));
      await copyFile(path.join(root,'apps/desktop/build/windows-cli-path.ps1'),path.join(payload,'windows-cli-path.ps1'));
      for (const name of await readdir(payload,{recursive:true})) if (/\.(exe|dll)$/i.test(name)) require('./windows-runtime.cjs')(path.join(payload,name));
      if (!unsigned) {
        for (const folder of ['bin','launchers']) for (const name of await readdir(path.join(payload,folder))) {
          if (/\.(exe|dll|ps1)$/i.test(name)) pendingWindowsSign.push(path.join(payload,folder,name));
        }
        pendingWindowsSign.push(path.join(payload,'windows-cli-path.ps1'));
      }
    }
  }
  if (platform === 'win' && arch === 'universal') {
    process.env.AXIOM_NATIVE_INPUT = input;
    for (const nativeArch of ['x64','arm64']) {
      await verifyNativeInput(path.join(input,nativeArch), platform, nativeArch);
      await prepare(nativeArch, path.join(input,nativeArch), path.join(payload,nativeArch));
    }
  } else {
    await prepare(arch, input, payload);
  }
  const verifyScript = path.join(temporary, 'windows-cli-verify.ps1');
  if (platform === 'win') {
    await copyFile(path.join(root, 'apps/desktop/build/windows-cli-verify.ps1'), verifyScript);
    if (!unsigned) pendingWindowsSign.push(verifyScript);
  }
  if (platform === 'win' && !unsigned && pendingWindowsSign.length > 0) {
    createRequire(import.meta.url)('../apps/desktop/scripts/windows-signing.cjs').signFiles(pendingWindowsSign);
  }
  const destination = path.join(output, `AstreaCLI-${version}-${platform}-${arch}.${format}`);
  if (platform === 'linux') {
    const archive = path.join(temporary,'payload.tar.gz');
    run('tar', ['-czf',archive,'-C',payload,'.']);
    const header = (await readFile(path.join(root,'scripts/cli-installer.sh.in'),'utf8')).replaceAll('@VERSION@',version);
    await writeFile(destination, header + (await readFile(archive)).toString('base64').replace(/.{1,76}/g,'$&\n'));
    await chmod(destination,0o755);
  } else if (platform === 'win') {
    // cli-installer.nsi extracts this folder separately, and selects it by name.
    if ((await readdir(payload,{recursive:true})).filter(name=>path.basename(name).toLowerCase() === 'launchers').length !== (arch === 'universal' ? 2 : 1)) throw new Error('The payload needs exactly one launchers folder');
    const compiler = process.env.AXIOM_NSIS ?? path.join(process.env['ProgramFiles(x86)'] ?? 'C:\\Program Files (x86)', 'NSIS/makensis.exe');
    const identities = [];
    for (const cpu of arch === 'universal' ? ['x64','arm64'] : ['']) {
      const bin = path.join(payload, cpu, 'bin');
      for (const [role, file] of [['CLI','astrea.exe'], ['PROXY','astrea-proxy.exe']]) {
        const hash = createHash('sha256').update(await readFile(path.join(bin,file))).digest('hex');
        identities.push(`/DASTREA_${role}_${cpu.toUpperCase() || 'NATIVE'}=${hash}`);
      }
    }
    run(compiler, [...identities, `/DVERIFY_SCRIPT=${verifyScript}`, ...(arch === 'universal' ? [`/DINPUT_X64=${path.join(payload,'x64')}`, `/DINPUT_ARM64=${path.join(payload,'arm64')}`] : [`/DINPUT=${payload}`]),`/DOUTPUT=${destination}`,`/DVERSION=${version}`, ...(!unsigned ? [`/DSIGN_SCRIPT=${signScript}`] : []),path.join(root,'scripts/cli-installer.nsi')]);
  } else {
    const packageRoot = path.join(temporary,'root');
    const installed = path.join(packageRoot,'usr/local/lib/astrea-cli');
    await mkdir(path.dirname(installed),{recursive:true});
    await copyCliPayload(payload,installed);
    const runtimeOptions = {platform:'darwin',architecture:arch,signed:!unsigned,teamId:process.env.APPLE_TEAM_ID};
    if (process.env.AXIOM_DIRECT_BUNDLE) await createRequire(import.meta.url)('./direct-bundle.cjs').verifyBundles(
      installed,process.env.AXIOM_DIRECT_BUNDLE,runtimeOptions);
    const scripts = path.join(temporary,'scripts'); await mkdir(scripts);
    await writeFile(path.join(scripts,'preinstall'), [
      '#!/bin/sh',
      'set -eu',
      'for n in astreaai astrea axiomcli astrea-proxy axiom-proxy; do',
      '  p=/usr/local/bin/$n',
      '  if [ -e "$p" ] || [ -L "$p" ]; then',
      '    [ -L "$p" ] || { echo "$p belongs to another installation" >&2; exit 1; }',
      '    case "$(readlink "$p" 2>/dev/null || true)" in',
      '      /usr/local/lib/astrea-cli/bin/*|/usr/local/lib/axiom-cli/bin/*) ;;',
      '      *) echo "$p belongs to another installation" >&2; exit 1 ;;',
      '    esac',
      '  fi',
      'done',
      '',
    ].join('\n'));
    await copyFile(path.join(root,'scripts/cli-pkg-postinstall.sh'),path.join(scripts,'postinstall'));
    for (const name of ['preinstall','postinstall']) await chmod(path.join(scripts,name),0o755);
    let identities = '';
    if (!unsigned) identities = run('security',['find-identity','-v'],{stdio:'pipe',encoding:'utf8'}).stdout;
    const identity = kind => {
      const match = [...identities.matchAll(/"([^"\n]+)"/g)].map(m=>m[1]).find(name=>name.startsWith(`Developer ID ${kind}:`) && name.endsWith(`(${process.env.APPLE_TEAM_ID})`));
      if (!match) throw new Error(`Developer ID ${kind} signing identity is missing`); return match;
    };
    if (!unsigned) for (const name of ['astrea','astrea-proxy']) run('codesign',['--force','--options','runtime','--timestamp',...(name === 'astrea' ? ['--identifier','axiomcli'] : []),'--sign',identity('Application'),path.join(installed,'bin',name)]);
    run('pkgbuild',['--root',packageRoot,'--scripts',scripts,'--identifier','stream.axiom.cli','--version',version,...(!unsigned ? ['--sign',identity('Installer'),'--timestamp'] : []),destination]);
    if (!unsigned && !deferNotarize) {
      run('xcrun',['notarytool','submit',destination,'--apple-id',process.env.APPLE_ID,'--password',process.env.APPLE_APP_SPECIFIC_PASSWORD,'--team-id',process.env.APPLE_TEAM_ID,'--wait']);
      run('xcrun',['stapler','staple',destination]); run('pkgutil',['--check-signature',destination]);
    }
  }
  console.log(destination);
} finally { await rm(temporary,{recursive:true,force:true}); }
