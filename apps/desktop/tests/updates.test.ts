import assert from 'node:assert/strict';
import test from 'node:test';
import {mkdtempSync, readFileSync, rmSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {createElement} from 'react';
import {renderToStaticMarkup} from 'react-dom/server';
import {desktopReleaseFixture} from '../../../fixtures/desktop-releases.mts';
import {UpdateService, type NativeUpdateEvent} from '../src/main/update-service';
import {updateIdentity} from '../src/main/update-identity';
import {readAutoUpdate, writeAutoUpdate} from '../src/main/update-settings';
import {compareVersions, FORMATS, parseRelease} from '../../../packages/desktop-releases/manifest.mjs';
import {matchesUpdateTarget, type UpdateIdentity, type UpdateState} from '../src/shared/updates';
import {UpdatesPanel} from '../src/renderer/src/components/UpdatesPanel';

const identity: UpdateIdentity = {currentVersion:'0.1.4',packaged:true,platform:'linux',arch:'x64',format:'AppImage'};
function setup(current = identity, release = desktopReleaseFixture(), options: {
  firstLaunch?: boolean;
  autoUpdate?: boolean;
  jobExists?: (path: string) => boolean;
} = {}) {
  const events: UpdateState[] = [], calls: string[][] = [], lifecycle: string[] = [], savedPrefs: boolean[] = [];
  let idle = true;
  const dependencies = {
    run: async (args: string[], receive: (event: NativeUpdateEvent)=>void, signal: AbortSignal) => {
      signal.throwIfAborted(); calls.push(args);
      if (args[0] === '--start-job') {receive({event:'installing'});return;}
      receive({event:'checked',release,installation:{product:'desktop',format:current.format!}});
      if (args[0] === '--prepare' && compareVersions(release.version,current.currentVersion)>0) {
        const file = release.downloads.find(f=>f.format===current.format && f.platform===current.platform && (f.arch===current.arch || f.arch==='universal'))!;
        receive({event:'progress',name:file.name,received:file.bytes,total:file.bytes});
        receive({event:'ready',job:'/private/update/job.json'});
      }
    },
    canRestart:()=>idle,
    prepareRestart: async()=>{lifecycle.push('saved');},
    restart:async()=>{lifecycle.push('restart');},
    parentPid:123,
    emit:(state:UpdateState)=>events.push(state),
    jobExists: options.jobExists,
    saveAutoUpdate: async (enabled: boolean) => { savedPrefs.push(enabled); },
  };
  return {
    service: new UpdateService(current, dependencies, options.firstLaunch ?? false, options.autoUpdate ?? false),
    dependencies, events, calls, lifecycle, savedPrefs, idle: (value: boolean) => { idle = value; },
  };
}
test('Desktop rejects a signed patch for another OS before it is offered', async () => {
  const {release} = JSON.parse(readFileSync(new URL('../../../packages/desktop-releases/universal-fixture.json', import.meta.url),'utf8'));
  const full = parseRelease(release);
  const scoped = parseRelease({...full, platform:'win', signing:'signed', signature:desktopReleaseFixture().signature,
    downloads:full.downloads.filter(file=>file.platform==='win'), cliDownloads:full.cliDownloads.filter(file=>file.platform==='win')});
  const result = await setup(identity, scoped).service.check();
  assert.equal(result.status, 'error');
  assert.equal(result.error, 'Update belongs to another platform');
  const windows = {...identity, platform:'win', format:'exe'} satisfies UpdateIdentity;
  assert.equal((await setup(windows, scoped).service.check()).status, 'available');
});

const waitFor = async (predicate:()=>boolean) => {for(let n=0;n<100;n++){if(predicate())return;await new Promise(r=>setTimeout(r,10));}throw new Error('Timed out');};

test('readAutoUpdate defaults to true and writeAutoUpdate persists choices atomically', async () => {
  const dir = mkdtempSync(join(tmpdir(), 'axiom-update-settings-'));
  try {
    assert.equal(readAutoUpdate(dir), true);
    writeFileSync(join(dir, 'update-settings.json'), '{not-json');
    assert.equal(readAutoUpdate(dir), true);
    writeFileSync(join(dir, 'update-settings.json'), JSON.stringify({schemaVersion: 1, autoUpdate: 'yes'}));
    assert.equal(readAutoUpdate(dir), true);

    await writeAutoUpdate(dir, false);
    assert.equal(readAutoUpdate(dir), false);
    await writeAutoUpdate(dir, true);
    assert.equal(readAutoUpdate(dir), true);
  } finally {
    rmSync(dir, {recursive: true, force: true});
  }
});

test('only stamped native installation identities enable updates',async()=>{
  for(const [platform,formats] of Object.entries(FORMATS)) for(const format of formats) {
    const result=updateIdentity({version:'0.1.4',platform:{mac:'darwin',win:'win32',linux:'linux'}[platform]!,arch:'arm64',packaged:true,packageFormat:format});
    assert.equal(result.format,format);
  }
  for(const packaged of [false,true]) {
    const a=setup({...identity,packaged,format:null});
    assert.equal((await a.service.install()).status,'disabled');assert.deepEqual(a.calls,[]);
  }
  assert.equal(updateIdentity({version:'0.1.4',platform:'win32',arch:'x64',packaged:true}).format,null);
});
test('every installation updates its own product, architecture, and package format then restarts',async()=>{
  for(const file of desktopReleaseFixture().downloads) {
    const a=setup({...identity,platform:file.platform,arch:file.arch,format:file.format});
    assert.equal((await a.service.check()).status,'available');
    assert.equal((await a.service.install()).status,'installing');
    assert.deepEqual(a.calls,[['--check'],['--prepare','--desktop'],['--start-job','/private/update/job.json','--parent','123']]);
    assert.deepEqual(a.lifecycle,['saved','restart']);
    assert.ok(a.events.some(s=>s.status==='downloading' && s.download?.name===file.name));
    await a.service.dispose();
  }
});
test('combined signed installers update both Mac and Windows architectures',async()=>{
  const fixture=JSON.parse(readFileSync(new URL('../../../packages/desktop-releases/universal-fixture.json',import.meta.url),'utf8'));
  const release=parseRelease(fixture.release);
  for(const platform of ['mac','win'] as const) for(const arch of ['x64','arm64'] as const) {
    const target={...identity,platform,arch,format:platform==='mac'?'pkg' as const:'exe' as const};
    const file=release.downloads.find(file=>matchesUpdateTarget(file,target));
    assert.ok(file,`${platform}/${arch} has an installer in Desktop`);
    assert.equal(file.arch,'universal');
    const a=setup(target,release);
    const state=await a.service.check();
    const markup=renderToStaticMarkup(createElement(UpdatesPanel,{updates:{
      state,error:null,check:async()=>{},install:async()=>{},cancel:async()=>{},setAutoUpdate:async()=>{},
    }}));
    assert.match(markup,/Update and restart/);
    assert.match(markup,/Automatic updates/);
    assert.doesNotMatch(markup,/disabled=""|A matching installer has not been published/);
    assert.equal((await a.service.install()).status,'installing');
    assert.ok(a.events.some(state=>state.status==='downloading' && state.download?.name===file.name));
    assert.deepEqual(a.lifecycle,['saved','restart']);
    await a.service.dispose();
  }
  const mac=release.downloads.find(file=>file.platform==='mac')!;
  assert.equal(matchesUpdateTarget(mac,{...identity,platform:'mac',arch:null,format:'pkg'}),false);
  assert.equal(matchesUpdateTarget(mac,{...identity,platform:'mac',arch:'universal',format:'pkg'}),false);
  assert.equal(matchesUpdateTarget(mac,{...identity,platform:'win',format:'exe'}),false);
  assert.equal(matchesUpdateTarget(mac,{...identity,platform:'mac',format:'exe'}),false);
  const linux=release.downloads.find(file=>file.platform==='linux')!;
  assert.equal(matchesUpdateTarget(linux,{...identity,arch:'arm64'}),false);
});
test('feed failures preserve diagnostics, allow retry and leave a staged update ready', async () => {
  const a = setup(identity, desktopReleaseFixture(), {autoUpdate: true});
  const run = a.dependencies.run;
  const details = 'ai.astrea.systems: dns error: Query Refused\naxiom.stream: HTTP 503 Service Unavailable';
  const unavailable = async (_: string[], receive: (event: NativeUpdateEvent) => void) => {
    receive({event:'unavailable', dns:true, message:details});
  };
  a.dependencies.run = unavailable;
  const failed = await a.service.check();
  assert.equal(failed.status, 'error');
  assert.equal(failed.checkedAt, null);
  assert.deepEqual(failed.error, {kind:'feeds-unavailable', dns:true, details});
  assert.deepEqual(a.lifecycle, []);
  a.dependencies.run = run;
  const ready = await a.service.check();
  assert.equal(ready.status, 'ready');
  assert.equal(ready.error, null);
  a.dependencies.run = unavailable;
  const offline = await a.service.check();
  assert.equal(offline.status, 'ready');
  assert.equal(offline.checkedAt, ready.checkedAt);
  assert.deepEqual(offline.error, failed.error);
  await a.service.dispose();
});
test('auto-update downloads and verifies in background into ready, then reuses staged job on restart', async () => {
  let jobOnDisk = true;
  const a = setup(identity, desktopReleaseFixture(), {autoUpdate: true, jobExists: () => jobOnDisk});
  assert.equal(a.service.snapshot().autoUpdate, true);
  const checked = await a.service.check();
  assert.equal(checked.status, 'ready');
  assert.deepEqual(a.calls, [['--check'], ['--prepare', '--desktop']]);
  assert.deepEqual(a.lifecycle, []);

  // Periodic recheck for same version stays ready without redownloading.
  assert.equal((await a.service.check()).status, 'ready');
  assert.deepEqual(a.calls, [['--check'], ['--prepare', '--desktop'], ['--check']]);

  // Offline periodic recheck preserves ready staged update.
  const baseRun = a.dependencies.run;
  a.dependencies.run = async () => { throw new Error('Network unreachable'); };
  const offline = await a.service.check();
  assert.equal(offline.status, 'ready');
  assert.equal(offline.error, 'Network unreachable');
  a.dependencies.run = baseRun;

  // Cancelling during waiting preserves staged job and returns to ready.
  a.idle(false);
  const pendingRestart = a.service.install();
  await waitFor(() => a.service.snapshot().status === 'waiting');
  a.service.cancel();
  assert.equal((await pendingRestart).status, 'ready');
  assert.deepEqual(a.lifecycle, []);

  // Installing when ready reuses the existing staged job without calling --prepare again.
  a.idle(true);
  assert.equal((await a.service.install()).status, 'installing');
  assert.deepEqual(a.calls, [
    ['--check'],
    ['--prepare', '--desktop'],
    ['--check'],
    ['--start-job', '/private/update/job.json', '--parent', '123'],
  ]);
  assert.deepEqual(a.lifecycle, ['saved', 'restart']);
  await a.service.dispose();

  // If staged job disappeared from disk before restart, install cleanly re-prepares.
  const b = setup(identity, desktopReleaseFixture(), {autoUpdate: true, jobExists: () => jobOnDisk});
  assert.equal((await b.service.check()).status, 'ready');
  jobOnDisk = false;
  let rePrepared = false;
  const runB = b.dependencies.run;
  b.dependencies.run = async (args, receive, signal) => {
    if (args[0] === '--prepare') {
      jobOnDisk = true;
      rePrepared = true;
    }
    return runB(args, receive, signal);
  };
  assert.equal((await b.service.install()).status, 'installing');
  assert.equal(rePrepared, true);
  assert.deepEqual(b.calls, [
    ['--check'],
    ['--prepare', '--desktop'],
    ['--prepare', '--desktop'],
    ['--start-job', '/private/update/job.json', '--parent', '123'],
  ]);
  await b.service.dispose();
});

test('toggling auto-update enables background download when available and aborts background download when turned off', async () => {
  const a = setup(identity, desktopReleaseFixture(), {autoUpdate: false});
  assert.equal((await a.service.check()).status, 'available');
  assert.deepEqual(a.calls, [['--check']]);

  let releasePrepare!: () => void;
  const gate = new Promise<void>(resolve => { releasePrepare = resolve; });
  const baseRun = a.dependencies.run;
  a.dependencies.run = async (args, receive, signal) => {
    if (args[0] === '--prepare') {
      a.calls.push(args);
      receive({event: 'checked', release: desktopReleaseFixture(), installation: {product: 'desktop', format: 'AppImage'}});
      if (a.calls.length === 2) {
        await Promise.race([
          gate,
          new Promise<never>((_, reject) => signal.addEventListener('abort', () => reject(signal.reason), {once: true})),
        ]);
      }
      signal.throwIfAborted();
      const file = desktopReleaseFixture().downloads.find(f => f.format === 'AppImage' && f.platform === 'linux' && f.arch === 'x64')!;
      receive({event: 'progress', name: file.name, received: file.bytes, total: file.bytes});
      receive({event: 'ready', job: '/private/update/job.json'});
      return;
    }
    return baseRun(args, receive, signal);
  };

  // Turning autoUpdate ON while available starts background download; turning OFF aborts it.
  const enabledState = a.service.setAutoUpdate(true);
  assert.equal(enabledState.autoUpdate, true);
  await waitFor(() => a.calls.length === 2);
  const disabledState = a.service.setAutoUpdate(false);
  assert.equal(disabledState.autoUpdate, false);
  await waitFor(() => a.service.snapshot().status === 'available' && a.events.at(-1)?.autoUpdate === false);
  assert.deepEqual(a.lifecycle, []);

  // Re-enabling immediately after disabling still queues/starts prepare cleanly and finishes into ready.
  a.service.setAutoUpdate(true);
  releasePrepare();
  await waitFor(() => a.service.snapshot().status === 'ready');
  await a.service.saved();
  assert.deepEqual(a.savedPrefs, [true, false, true]);
  await a.service.dispose();
});

test('Windows first-launch update still installs and restarts immediately even with autoUpdate default true', async () => {
  const winIdentity: UpdateIdentity = {currentVersion: '0.1.4', packaged: true, platform: 'win', arch: 'x64', format: 'exe'};
  const a = setup(winIdentity, desktopReleaseFixture(), {firstLaunch: true, autoUpdate: true});
  const final = await a.service.ready();
  assert.equal(final.status, 'installing');
  assert.deepEqual(a.lifecycle, ['saved', 'restart']);
  await a.service.dispose();
});
test('same/older releases do not start installation',async()=>{
  for(const version of ['0.1.4','0.1.3']) {
    const a=setup(identity,desktopReleaseFixture(version));assert.equal((await a.service.install()).status,'current');
    assert.equal(a.calls.length,1);assert.deepEqual(a.lifecycle,[]);
  }
});
test('an active chat or proxy delays handoff, cancellation keeps the app open',async()=>{
  const a=setup();a.idle(false);const operation=a.service.install();
  await waitFor(()=>a.service.snapshot().status==='waiting');
  assert.equal(a.calls.length,1);assert.deepEqual(a.lifecycle,[]);
  assert.equal(a.service.install(),operation,'duplicate actions join one operation');
  a.service.cancel();assert.equal((await operation).status,'ready');assert.deepEqual(a.lifecycle,[]);
  a.idle(true);await a.service.install();assert.deepEqual(a.lifecycle,['saved','restart']);
});
test('state save and helper acknowledgement must succeed before shutdown',async()=>{
  for(const stage of ['save','ack']) {
    const a=setup();
    if(stage==='save') a.dependencies.prepareRestart=async()=>{throw new Error('Disk is full');};
    else {const run=a.dependencies.run;a.dependencies.run=async(args,receive,signal)=>{if(args[0]!=='--start-job')await run(args,receive,signal);};}
    assert.equal((await a.service.install()).status,'error');assert.ok(!a.lifecycle.includes('restart'));
  }
});
test('unsigned release, wrong owner, corrupt progress and incomplete download fail closed',async()=>{
  const remote=desktopReleaseFixture();
  const frames: NativeUpdateEvent[][]=[
    [{event:'checked',release:{...remote,signing:'unsigned',signature:undefined},installation:{product:'desktop',format:'AppImage'}}],
    [{event:'checked',release:remote,installation:{product:'cli',format:'sh'}}],
    [{event:'progress',name:'bogus',received:10,total:20}],
    [{event:'checked',release:remote,installation:{product:'desktop',format:'AppImage'}}],
  ];
  for(const events of frames){const a=setup();a.dependencies.run=async(_args,receive)=>{events.forEach(receive);};assert.equal((await a.service.install()).status,'error');assert.deepEqual(a.lifecycle,[]);}
});
test('dispose cancels download and waits for native work to stop',async()=>{
  const a=setup();let stopped=false;
  a.dependencies.run=async(_args,_receive,signal)=>new Promise((_,reject)=>signal.addEventListener('abort',()=>{stopped=true;reject(signal.reason);},{once:true}));
  const operation=a.service.install();await a.service.dispose();await operation;assert.equal(stopped,true);assert.deepEqual(a.lifecycle,[]);
});
