// Native owns final signed bytes. The platform publisher activates the draft
// only after verifying those exact bytes at both public download destinations.
import {execFileSync} from 'node:child_process';
import {createHash} from 'node:crypto';
import {readFile} from 'node:fs/promises';
import path from 'node:path';
import {setTimeout as delay} from 'node:timers/promises';
import {requireReleaseInventory} from '../packages/desktop-releases/manifest.mjs';
import {verifyRelease} from '../packages/desktop-releases/signing.mjs';
import {verifySetup} from '../packages/desktop-releases/windows-setup.mjs';
const directory = process.argv[2];
const sourceRelease = process.argv[3] === '--source';
if (!directory || process.argv.length > 4 || (process.argv[3] && !sourceRelease)) throw new Error('Usage: publish-github-release.mjs DIRECTORY [--source]');
const manifest = requireReleaseInventory(JSON.parse(await readFile(path.join(directory,'manifest.json'),'utf8')), process.env.AXIOM_RELEASE_TARGET);
if (process.env.GITHUB_REF_TYPE === 'tag' && 'v' + manifest.version !== process.env.GITHUB_REF_NAME) {
  throw new Error('Inventory differs from the selected release tag');
}
const keys = (process.env.AXIOM_UPDATE_PUBLIC_KEYS ?? '').split(',');
if (!keys.some(key=>{try {verifyRelease(manifest,key.trim()); return true;} catch {return false;}})) throw new Error('Untrusted release');
const tag = `v${manifest.version}`, repository = sourceRelease ? 'astrea-foundation/axiom-desktop' : 'astrea-foundation/axiom-releases';
const gh = args => execFileSync('gh', args, {encoding:'utf8', maxBuffer:16*1024*1024});
const git = args => execFileSync('git',args,{encoding:'utf8'}).trim();
if (git(['rev-parse',`${tag}^{commit}`]) !== manifest.revision) throw new Error('Tag does not match signed inventory');
git(['merge-base','--is-ancestor',manifest.revision,'origin/main']);
// Authenticate every local artifact before making any mutation.
const files = [...manifest.downloads,...manifest.cliDownloads];
const sums = files.map(file => file.sha256 + '  ' + file.name + '\n').join('');
if (await readFile(path.join(directory,'SHA256SUMS'),'utf8') !== sums) throw new Error('Checksums differ from signed inventory');
const windows = !manifest.platform || manifest.platform === 'win';
const setupDirectory = process.env.AXIOM_SETUP_DIRECTORY;
if (windows !== Boolean(setupDirectory)) throw new Error('Setup is required exactly for releases containing Windows');
const setup = setupDirectory ? verifySetup(JSON.parse(await readFile(path.join(setupDirectory,'windows-setup.json'),'utf8')), process.env.AXIOM_UPDATE_PUBLIC_KEYS ?? '') : null;
if (setup && (setup.releaseVersion !== manifest.version || setup.revision !== manifest.revision || setup.sequence !== manifest.sequence)) throw new Error('Setup and application inventories belong to different releases');
const assets = [...files.map(file=>({...file,directory})),...(setup ? [{...setup.artifact,directory:setupDirectory}] : [])];
for (const file of assets) {
  const bytes = await readFile(path.join(file.directory,file.name));
  if (bytes.length !== file.bytes || createHash('sha256').update(bytes).digest('hex') !== file.sha256) throw new Error(`Changed installer: ${file.name}`);
}
const repositoryInfo = JSON.parse(gh(['api', `repos/${repository}`]));
if ((!sourceRelease && repositoryInfo.private) || !repositoryInfo.default_branch) throw new Error('A distribution repository with an initial commit is required; public mirrors must be public');
if (sourceRelease) {
  let ref = JSON.parse(gh(['api',`repos/${repository}/git/ref/tags/${tag}`])).object;
  while (ref.type === 'tag') ref = JSON.parse(gh(['api',`repos/${repository}/git/tags/${ref.sha}`])).object;
  if (ref.type !== 'commit' || ref.sha !== manifest.revision) throw new Error('Remote source tag does not match signed inventory');
}
const response = JSON.parse(gh(['api',`repos/${repository}/releases?per_page=100`]));
let release = response.find(r=>r.tag_name === tag);
if (!release) {
  const platforms = {mac:'macOS',win:'Windows',linux:'Linux'};
  const label = manifest.platform ? platforms[manifest.platform] : 'macOS, Windows and Linux';
  const details = [
    !manifest.platform || manifest.platform === 'mac' ? 'macOS packages support Intel and Apple Silicon.' : '',
    windows ? 'Windows installers select x64 or ARM64 automatically.' : '',
  ].filter(Boolean).join(' ');
  gh(['release','create',tag,'--repo',repository,...(sourceRelease ? ['--verify-tag'] : ['--target',repositoryInfo.default_branch]),'--draft','--title',`Astrea ${manifest.version}`,'--notes',`Signed Desktop and standalone Astrea CLI installers for ${label}. SHA-256 checksums and the signed installer inventory are attached.\n\n${manifest.schemaVersion === 3 ? details + '\n\n' : ''}[Downloads](https://ai.astrea.systems/downloads) · [Public release](https://github.com/astrea-foundation/axiom-releases/releases/tag/${tag})`]);
  // The tag endpoint resolves published releases; new drafts are available to
  // the authenticated operator through the release listing instead.
  for (let attempt=0; attempt<5 && !release; attempt++) {
    if (attempt) await delay(1000);
    release = JSON.parse(gh(['api',`repos/${repository}/releases?per_page=100`])).find(r=>r.tag_name === tag);
  }
  if (!release) throw new Error('Created draft is not visible; retry to resume publication');
}

const pending = [];
const existing = new Map(release.assets.map(asset=>[asset.name,asset]));
for (const {name,directory:assetDirectory} of [...assets,{name:'manifest.json',directory},{name:'SHA256SUMS',directory},...(setup ? [{name:'windows-setup.json',directory:setupDirectory}] : [])]) {
  const asset = existing.get(name);
  if (asset) {
    const bytes = await readFile(path.join(assetDirectory,name));
    const remote = execFileSync('gh',['api',`repos/${repository}/releases/assets/${asset.id}`,'-H','Accept: application/octet-stream'],{maxBuffer:2*1024**3});
    if (!bytes.equals(remote)) throw new Error(`Immutable GitHub asset changed: ${name}`);
  } else {
    if (!release.draft) throw new Error('Cannot add assets to a published release');
    pending.push(path.join(assetDirectory,name));
  }
}
// Validate all existing bytes before adding anything. A single CLI invocation
// can transfer missing files together. Never clobber an existing asset.
if (pending.length) gh(['release','upload',tag,...pending,'--repo',repository]);
if (sourceRelease && release.draft) gh(['release','edit',tag,'--repo',repository,'--draft=false',manifest.platform ? '--latest=false' : '--latest']);
console.log(sourceRelease ? `Published source repository release ${tag} with verified signed installers.` : `Verified GitHub release assets for ${tag}; public channel activation is coordinated by axiom-platform.`);
