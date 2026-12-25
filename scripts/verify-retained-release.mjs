import {execFileSync} from 'node:child_process';
import {readFileSync} from 'node:fs';
import {pathToFileURL} from 'node:url';
import {releaseTarget} from './release-plan.mjs';

export function qualifiedArchive({run,artifacts,tag,revision,digest}) {
  if (run.repository?.full_name !== 'astrea-foundation/axiom-desktop' ||
      run.path !== '.github/workflows/release.yml' || run.event !== 'push' ||
      run.head_branch !== tag || run.head_sha !== revision ||
      run.status !== 'completed' || run.conclusion !== 'success') {
    throw new Error('Expected a successful signing workflow for this exact stable tag');
  }
  const matches = artifacts.filter(item => item.name === 'axiom-signed-release');
  const [archive] = matches;
  if (matches.length !== 1 || archive.expired !== false || !Number.isSafeInteger(archive.id) ||
      archive.workflow_run?.head_sha !== revision || archive.workflow_run.id !== run.id ||
      !/^sha256:[a-f0-9]{64}$/.test(digest) || archive.digest !== digest) {
    throw new Error('Missing, expired or changed qualified artifact');
  }
  return archive.id;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [runId,digest] = process.argv.slice(2);
  const tag = process.env.GITHUB_REF_NAME;
  if (process.env.GITHUB_REF_TYPE !== 'tag' || !tag?.startsWith('v') || !/^[1-9]\d*$/.test(runId)) {
    throw new Error('Expected a stable tag and numeric run ID');
  }
  const target = releaseTarget(JSON.parse(readFileSync('apps/desktop/package.json')), tag.slice(1));
  const revision = execFileSync('git',['rev-parse','HEAD'],{encoding:'utf8'}).trim();
  execFileSync('git',['merge-base','--is-ancestor',revision,'origin/main']);
  const route = 'repos/astrea-foundation/axiom-desktop/actions/runs/' + runId;
  const api = endpoint => JSON.parse(execFileSync('gh',['api',endpoint],{encoding:'utf8'}));
  const run = api(route);
  const {artifacts} = api(route + '/artifacts?name=axiom-signed-release');
  if (String(run.id) !== runId) throw new Error('Signing run identity mismatch');
  const id = qualifiedArchive({run,artifacts,tag,revision,digest});
  console.log('artifact=' + id);
  console.log('target=' + target);
  console.log('setup=' + (target === 'all' || target === 'win' ? 'retained/setup' : ''));
}
