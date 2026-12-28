import assert from 'node:assert/strict';
import test from 'node:test';
import {prepareRelease, releaseTarget} from '../../scripts/release-plan.mjs';

test('one stable sequence skips unrelated OS versions and clears scope at convergence', () => {
  assert.throws(() => prepareRelease({version:'0.2.4'}, [], 'patch','--windows'), /all-platform/);
  const first = {version:'0.2.5'};
  const win = prepareRelease(first, ['v0.2.4','v0.2.5','v0.2.8-rc.1'], 'patch','--windows');
  assert.equal(releaseTarget(win, '0.2.6'), 'win');
  const mac = prepareRelease(win, ['v0.2.9','v0.2.10'], 'patch','--macos');
  assert.equal(releaseTarget(mac, '0.2.11'), 'mac');
  assert.equal(releaseTarget(prepareRelease(mac, [], 'patch', '--linux'), '0.2.12'), 'linux');
  assert.deepEqual(prepareRelease(mac, [], 'patch','--all'), {version:'0.2.12'});
  assert.deepEqual(prepareRelease(mac, [], 'minor','--all'), {version:'0.3.0'});
  assert.throws(() => releaseTarget({...win,version:'0.2.7'},'0.2.7'));
  assert.throws(() => releaseTarget(win, '0.2.7'));
  assert.throws(() => prepareRelease(first, [], 'minor','--windows'));
  assert.throws(() => prepareRelease(first, [], 'patch','--typo'));
});

test('retained publication requires the exact successful tag run, revision and reviewed ZIP', async () => {
  const {qualifiedArchive} = await import('../../scripts/verify-retained-release.mjs');
  const tag = 'v0.2.6', revision = 'b'.repeat(40), digest = 'sha256:' + 'a'.repeat(64);
  const run = {id:42,repository:{full_name:'astrea-foundation/axiom-desktop'},path:'.github/workflows/release.yml',
    event:'push',head_branch:tag,head_sha:revision,status:'completed',conclusion:'success'};
  const artifact = {id:123,name:'axiom-signed-release',digest,expired:false,workflow_run:{id:42,head_sha:revision}};
  const data = {run,artifacts:[artifact],tag,revision,digest};
  assert.equal(qualifiedArchive(data),123);
  for (const changes of [{path:'ci.yml'},{head_branch:'dev'},{event:'pull_request'},{conclusion:'failure'},{head_sha:'bad'}])
    assert.throws(()=>qualifiedArchive({...data,run:{...run,...changes}}));
  for (const artifacts of [[],[artifact,artifact],[{...artifact,expired:true}],[{...artifact,digest:'sha256:'+'0'.repeat(64)}]])
    assert.throws(()=>qualifiedArchive({...data,artifacts}));
});

test('local preparation edits only the version files and never creates tags', async t => {
  const {mkdtemp, mkdir, readFile, rm, writeFile} = await import('node:fs/promises');
  const {tmpdir} = await import('node:os');
  const {join} = await import('node:path');
  const {fileURLToPath} = await import('node:url');
  const {execFileSync} = await import('node:child_process');
  const cwd = await mkdtemp(join(tmpdir(),'release-plan-'));
  t.after(() => rm(cwd,{recursive:true,force:true}));
  const git = (...args) => execFileSync('git',args,{cwd,encoding:'utf8'}).trim();
  git('init','-q','-b','dev');
  const script = fileURLToPath(new URL('../../scripts/release-plan.mjs',import.meta.url));
  const plan = (...args) => execFileSync(process.execPath,[script,...args],{cwd,encoding:'utf8'});
  const app = join(cwd,'apps/desktop/package.json');
  await mkdir(join(cwd,'apps/desktop'),{recursive:true});
  await mkdir(join(cwd,'apps/axiomcli'),{recursive:true});
  await writeFile(app,JSON.stringify({version:'0.2.5'}));
  const cliFiles = ['apps/axiomcli/Cargo.toml','Cargo.lock'].map(file => join(cwd,file));
  for (const file of cliFiles) await writeFile(file,'name = "axiomcli"\nversion = "0.2.5"\n');
  assert.match(plan('patch','--windows'),/0\.2\.6 \(win\)/);
  assert.equal(JSON.parse(await readFile(app)).version,'0.2.5');
  plan('patch','--windows','--write');
  assert.equal(plan('--target','0.2.6').trim(),'win');
  for (const file of cliFiles) assert.match(await readFile(file,'utf8'),/version = "0\.2\.6"/);
  plan('patch','--all','--write');
  assert.equal(plan('--target','0.2.7').trim(),'all');
  assert.equal(git('tag','--list'),'');
});
