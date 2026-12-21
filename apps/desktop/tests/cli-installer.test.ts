import assert from 'node:assert/strict';
import {spawnSync} from 'node:child_process';
import {mkdtempSync,mkdirSync,readFileSync,writeFileSync,copyFileSync,rmSync,readlinkSync,existsSync,symlinkSync,realpathSync} from 'node:fs';
import {tmpdir} from 'node:os';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
import test from 'node:test';
import {copyCliPayload} from '../../../scripts/cli-payload.mjs';

const root=fileURLToPath(new URL('../../..',import.meta.url));
test('standalone Mac runtimes resolve framework links after the build tree is removed', {skip:process.platform==='win32'},async()=>{
  const directory=mkdtempSync(path.join(tmpdir(),'axiom cli relocation '));
  const payload=path.join(directory,'build-payload'),installed=path.join(directory,'installed');
  try {
    for(const arch of ['arm64','x64']) {
      const runtime=path.join(payload,'direct',`darwin-${arch}`,'runtime','_internal');
      const framework=path.join(runtime,'Python.framework');
      mkdirSync(path.join(framework,'Versions/3.12'),{recursive:true});
      writeFileSync(path.join(framework,'Versions/3.12/Python'),`immutable signed-library fixture ${arch}`);
      symlinkSync('3.12',path.join(framework,'Versions/Current'),'dir');
      symlinkSync('Versions/Current/Python',path.join(framework,'Python'));
      symlinkSync('Python.framework/Python',path.join(runtime,'Python'));
    }
    await copyCliPayload(payload,installed);
    rmSync(payload,{recursive:true});
    for(const arch of ['arm64','x64']) {
      const python=path.join(installed,'direct',`darwin-${arch}`,'runtime','_internal','Python');
      assert.equal(readlinkSync(python),'Python.framework/Python');
      assert.ok(realpathSync(python).startsWith(realpathSync(installed)+path.sep));
      assert.equal(readFileSync(python,'utf8'),`immutable signed-library fixture ${arch}`);
    }
  } finally {rmSync(directory,{recursive:true,force:true});}
});
test('standalone installer activates CLI and proxy together, preserves old version/data, rejects damaged upgrades and uninstalls', {skip:process.platform!=='linux'},()=>{
  const directory=mkdtempSync(path.join(tmpdir(),'axiom installer $literal '));
  const prefix=path.join(directory,'installed'), commands=path.join(directory,'commands');
  const env={...process.env,XDG_BIN_HOME:commands};
  function installer(version:string,reported=version,suffix='') {
    const payload=path.join(directory,version);mkdirSync(path.join(payload,'bin'),{recursive:true});mkdirSync(path.join(payload,'licenses'),{recursive:true});
    writeFileSync(path.join(payload,'bin/astrea'),`#!/bin/sh\nprintf 'astrea ${reported}\\n'\n${suffix}`,{mode:0o755});
    writeFileSync(path.join(payload,'bin/astrea-proxy'),`#!/bin/sh\nprintf 'proxy ${version}\\n'\n`,{mode:0o755});
    writeFileSync(path.join(payload,'axiom-install.json'),JSON.stringify({schemaVersion:1,product:'cli',format:'sh',versioned:true}));
    copyFileSync(path.join(root,'scripts/cli-uninstall.sh'),path.join(payload,'uninstall.sh'));
    const archive=spawnSync('tar',['-czf','-','-C',payload,'.']);assert.equal(archive.status,0);
    const file=path.join(directory,`${version}.sh`);
    writeFileSync(file,readFileSync(path.join(root,'scripts/cli-installer.sh.in'),'utf8').replaceAll('@VERSION@',version)+archive.stdout.toString('base64')+'\n');return file;
  }
  const install=(file:string)=>spawnSync('/bin/sh',[file,'--prefix',prefix],{env,encoding:'utf8'});
  const run=(name:string)=>spawnSync(path.join(commands,name),['--version'],{env,encoding:'utf8'}).stdout.trim();
  try {
    const account=path.join(directory,'account.sqlite');writeFileSync(account,'preserved account data');
    let result=install(installer('1.0.0'));assert.equal(result.status,0,result.stderr);
    assert.equal(run('astrea'),'astrea 1.0.0');assert.equal(run('axiomcli'),'astrea 1.0.0');
    assert.equal(run('astrea-proxy'),'proxy 1.0.0');assert.equal(run('axiom-proxy'),'proxy 1.0.0');
    result=install(installer('1.0.1'));assert.equal(result.status,0,result.stderr);
    assert.equal(run('astrea'),'astrea 1.0.1');assert.equal(run('axiomcli'),'astrea 1.0.1');assert.equal(run('astrea-proxy'),'proxy 1.0.1');
    assert.equal(readlinkSync(path.join(prefix,'current')),'versions/1.0.1');assert.ok(existsSync(path.join(prefix,'versions/1.0.0/bin/astrea')));
    result=install(installer('1.0.2','broken'));assert.notEqual(result.status,0);assert.equal(run('astrea'),'astrea 1.0.1');assert.equal(run('astrea-proxy'),'proxy 1.0.1');
    result=install(installer('1.0.3'));assert.equal(result.status,0,result.stderr);
    // Reinstalling the same bytes is idempotent.
    assert.equal(install(path.join(directory,'1.0.3.sh')).status,0);
    assert.notEqual(install(installer('1.0.3','1.0.3','# changed bytes\n')).status,0);
    assert.equal(run('astrea'),'astrea 1.0.3');
    const remove=spawnSync('/bin/sh',[path.join(prefix,'current/uninstall.sh'),'--yes'],{env,encoding:'utf8'});
    assert.equal(remove.status,0,remove.stderr);assert.equal(existsSync(prefix),false);assert.equal(readFileSync(account,'utf8'),'preserved account data');
  }finally{rmSync(directory,{recursive:true,force:true});}
});

test("the versioned uninstaller removes both owned runtimes while keeping unrelated files", {skip:process.platform==="win32"}, t => {
  const home = mkdtempSync(path.join(tmpdir(), "axiom-runtime-inventory-"));
  t.after(() => rmSync(home, {recursive:true, force:true}));
  const prefix = path.join(home, "install");
  mkdirSync(path.join(prefix, "bin"), {recursive:true});
  for (const file of ["axiomcli", "axiom-proxy"]) writeFileSync(path.join(prefix, "bin", file), "");
  for (const version of ["old", "current"]) {
    const dir = path.join(prefix, "versions", version);
    const runtime = path.join(dir, version === "old" ? "chutes" : "direct");
    mkdirSync(runtime, {recursive:true});
    writeFileSync(path.join(runtime, "bundle.json"), "{}");
    writeFileSync(path.join(dir, "axiom-install.json"), "{}");
    writeFileSync(path.join(dir, "mine.txt"), "keep");
    copyFileSync(path.join(root, "scripts/cli-uninstall.sh"), path.join(dir, "uninstall.sh"));
  }
  symlinkSync("versions/current", path.join(prefix, "current"));
  const result = spawnSync("/bin/sh", [path.join(prefix, "current/uninstall.sh"), "--yes"], { env:{HOME:home, PATH:process.env.PATH}, encoding:"utf8" });
  assert.equal(result.status, 0, result.stderr);
  for (const version of ["old", "current"]) {
    const dir = path.join(prefix, "versions", version);
    assert.equal(readFileSync(path.join(dir, "mine.txt"), "utf8"), "keep");
    for (const file of ["chutes","direct","uninstall.sh","axiom-install.json"]) assert.equal(existsSync(path.join(dir, file)), false);
  }
  const nsis = readFileSync(path.join(root, "scripts/cli-installer.nsi"), "utf8");
  for (const runtime of ["direct", "chutes"]) assert.ok(nsis.includes('RMDir /r "$INSTDIR\\' + runtime + '"'));
});

test("AppImage fixture installs a correctly sized hicolor icon and matching desktop entry", {skip:process.platform==="win32" || process.getuid?.()===0}, t => {
  const home = mkdtempSync(path.join(tmpdir(), "axiom-appimage-"));
  t.after(() => rmSync(home, {recursive:true,force:true}));
  const app = path.join(home, "fixture.AppImage");
  writeFileSync(app, "fixture");
  const result = spawnSync("/bin/sh", [path.join(root, "apps/desktop/scripts/install-appimage.sh")], {
    env:{ HOME:home, APPIMAGE:app, APPDIR:path.join(root, "apps/desktop"), PATH:process.env.PATH }, encoding:"utf8",
  });
  assert.equal(result.status, 0, result.stderr);
  const png = readFileSync(path.join(home, ".local/share/icons/hicolor/512x512/apps/stream.axiom.desktop.png"));
  assert.deepEqual([png.readUInt32BE(16),png.readUInt32BE(20)], [512,512]);
  assert.match(readFileSync(path.join(home, ".local/share/applications/stream.axiom.desktop.desktop"),"utf8"), /^Icon=stream\.axiom\.desktop$/m);
});
