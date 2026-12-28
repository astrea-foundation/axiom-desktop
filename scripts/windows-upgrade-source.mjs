// Fetch only the signed, live Windows Desktop installer on a disposable runner.
// The verification key is supplied for this step alone, never to the preview build.
import {createHash} from 'node:crypto';
import {createWriteStream} from 'node:fs';
import {pipeline} from 'node:stream/promises';
import {RELEASE_API, requireReleaseInventory} from '../packages/desktop-releases/manifest.mjs';
import {verifyRelease} from '../packages/desktop-releases/signing.mjs';

const output = process.argv[2];
if (!output) throw new Error('Missing installer destination');
const request = url => fetch(url,{redirect:'error',signal:AbortSignal.timeout(120000)});
let response = await request(RELEASE_API + '/win');
// Before the platform endpoint ships, use the last complete inventory.
if (response.status === 404) response = await request(RELEASE_API);
if (response.status !== 200) throw new Error('Cannot establish the live Windows release');
const release = requireReleaseInventory(await response.json());
if (!(process.env.AXIOM_UPDATE_PUBLIC_KEYS ?? '').split(',').some(key => {
  try { verifyRelease(release,key.trim()); return true; } catch { return false; }
})) throw new Error('Untrusted Windows release');
const file = release.downloads.find(item => item.platform === 'win' && item.arch === 'universal');
if (!file || !file.url.startsWith('https://cdn.ai.astrea.systems/')) throw new Error('Missing Windows installer');
const installer = await request(file.url);
if (installer.status !== 200) throw new Error('Cannot download live Windows installer');
let size = 0;
const hash = createHash('sha256');
await pipeline(installer.body, async function* (chunks) {
  for await (const chunk of chunks) {
    size += chunk.length;
    if (size > file.bytes) throw new Error('Oversized Windows installer');
    hash.update(chunk);
    yield chunk;
  }
},createWriteStream(output,{flags:'wx'}));
if (size !== file.bytes || hash.digest('hex') !== file.sha256) throw new Error('Live Windows installer verification failed');
console.log('Verified Windows upgrade source ' + release.version);
