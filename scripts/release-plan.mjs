import {execFileSync} from 'node:child_process';
import {readFile, writeFile} from 'node:fs/promises';
import {pathToFileURL} from 'node:url';
import {compareVersions, VERSION_PATTERN} from '../packages/desktop-releases/manifest.mjs';

const targets = new Map([['--windows','win'], ['--macos','mac'], ['--linux','linux'], ['--all','all']]);

export function releaseTarget(desktop, version) {
  if (!VERSION_PATTERN.test(version) || desktop.version !== version) throw new Error('Desktop and release tag must match');
  if (!Object.hasOwn(desktop, 'releaseTarget')) return 'all';
  const plan = desktop.releaseTarget;
  if (plan?.version !== version || !['mac','win','linux'].includes(plan.platform)) {
    throw new Error('Stale or invalid release target. Prepare the target for this version.');
  }
  return plan.platform;
}

export function prepareRelease(desktop, tags, increment, flag) {
  const platform = targets.get(flag);
  if (!platform || !['patch','minor','major'].includes(increment) || (increment !== 'patch' && platform !== 'all')) {
    throw new Error('Use patch --windows|--macos|--linux|--all or minor|major --all');
  }
  releaseTarget(desktop, desktop.version);
  const latest = tags.filter(tag => tag.startsWith('v') && VERSION_PATTERN.test(tag.slice(1)))
    .map(tag => tag.slice(1)).reduce((a,b) => compareVersions(a,b) > 0 ? a : b, desktop.version);
  if (platform !== 'all' && compareVersions(desktop.version,'0.2.4') <= 0) {
    throw new Error('Ship an all-platform release with channel support first');
  }
  const [major,minor,patch] = latest.split('.').map(Number);
  const version = (increment === 'major' ? [major+1,0,0] : increment === 'minor' ? [major,minor+1,0] : [major,minor,patch+1]).join('.');
  const next = {...desktop,version};
  if (platform === 'all') delete next.releaseTarget;
  else next.releaseTarget = {version,platform};
  releaseTarget(next, version);
  return next;
}

async function main([increment,flag,...options]) {
  const desktopFile = 'apps/desktop/package.json';
  const desktop = JSON.parse(await readFile(desktopFile, 'utf8'));
  if (increment === '--target') {
    console.log(releaseTarget(desktop, flag));
    return;
  }
  if (options.length > 1 || options.some(arg => arg !== '--write')) throw new Error('Unexpected release options');
  const git = (...args) => execFileSync('git', args, {encoding:'utf8'}).trim();
  const tags = git('tag','--list','v*').split('\n');
  const next = prepareRelease(desktop, tags, increment, flag);
  const write = options.includes('--write');
  console.log(`${next.version} (${releaseTarget(next, next.version)})`);
  if (!write) {
    console.log('Preview only. Fetch tags before using --write to edit local version files.');
    return;
  }
  if (git('branch','--show-current') !== 'dev') throw new Error('Prepare releases on dev');
  const edits = [];
  for (const file of ['apps/axiomcli/Cargo.toml','Cargo.lock']) {
    const source = await readFile(file, 'utf8');
    const current = 'name = "axiomcli"\nversion = "' + desktop.version + '"';
    if (source.split(current).length !== 2) throw new Error('CLI and Desktop versions must match in ' + file);
    edits.push([file, source.replace(current, current.replace(desktop.version, next.version))]);
  }
  edits.push([desktopFile, JSON.stringify(next,null,2)+'\n']);
  for (const [file,contents] of edits) await writeFile(file, contents);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) await main(process.argv.slice(2));
