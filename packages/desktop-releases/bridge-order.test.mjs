import test from 'node:test';
import assert from 'node:assert/strict';
import {spawnSync} from 'node:child_process';
import {createHash, generateKeyPairSync} from 'node:crypto';
import {mkdtemp, readFile, readdir, rm, writeFile} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {fileURLToPath} from 'node:url';
import {canonicalJson} from './manifest.mjs';
import {publicKeyHex, signRelease, verifyRelease} from './signing.mjs';

const {release: fixture} = JSON.parse(await readFile(new URL('./universal-fixture.json', import.meta.url)));
const script = fileURLToPath(new URL('../../scripts/download-manifest.mjs', import.meta.url));
const pem = generateKeyPairSync('ed25519').privateKey.export({type:'pkcs8',format:'pem'});
const key = publicKeyHex(pem);

test('Astrea inventory requires a trusted Bridge and two strictly increasing coordinates before signing or writing', async t => {
  const floor = 1797215051;
  const bridge = signRelease({...fixture,sequence:floor+2},pem,key);
  const shipped = signRelease({...JSON.parse(JSON.stringify(fixture).replaceAll(fixture.version,'0.1.38')),
    sequence:floor, revision:'a90c06dca4ec29d7aad4382a68f48b558a825caa'},pem,key);
  const digest = release => createHash('sha256').update(canonicalJson(release)).digest('hex');
  for (const [version, delta, trusted, expected, release = bridge, approval = digest(release), target = 'all'] of [
    ['0.1.99',101,true,/exceed/], ['0.2.0',101,true,/exceed/],
    ['0.2.1',99,true,/exceed/], ['0.2.1',100,true,/exceed/],
    ['0.2.1',101,true,/qualified Bridge/,shipped],
    ['0.2.1',101,true,/qualified Bridge/,signRelease({...bridge,sequence:floor},pem,key)],
    ['0.2.1',101,true,/qualified Bridge/,signRelease({...bridge,revision:shipped.revision},pem,key)],
    ['0.2.1',101,true,/qualified Bridge/,bridge,''],
    ['0.2.1',101,true,/qualified Bridge/,bridge,digest(shipped)],
    ['0.2.1',101,false,/Untrusted Bridge/], ['0.2.1',101,true,null],
    ...['mac','win','linux'].map(target => ['0.2.1',101,true,null,bridge,digest(bridge),target]),
  ]) {
    const sequence = bridge.sequence + delta - 100;
    const dir = await mkdtemp(join(tmpdir(), 'bridge-order-'));
    t.after(() => rm(dir, {recursive:true,force:true}));
    for (const file of [...release.downloads,...release.cliDownloads]) {
      if (target !== 'all' && file.platform !== target) continue;
      const name = file.name.replace('Axiom', file.format === 'pacman' ? 'axiom-desktop' : 'Astrea').replace(release.version,version);
      await writeFile(join(dir,name),'test installer');
    }
    const files = await readdir(dir);
    const mock = 'globalThis.fetch = async (url, options) => { if (url !== "https://axiom.stream/api/releases/latest" || options.redirect !== "error") throw new Error("wrong endpoint"); return Response.json(' + JSON.stringify(trusted ? release : fixture) + '); }';
    const result = spawnSync(process.execPath, ['--import','data:text/javascript,'+encodeURIComponent(mock),script,dir,version,'signed'], {
      encoding:'utf8',env:{...process.env,AXIOM_RELEASE_TARGET:target,AXIOM_RELEASE_SEQUENCE:String(sequence), AXIOM_UPDATE_SIGNING_KEY:pem,
        AXIOM_UPDATE_PUBLIC_KEYS:key, AXIOM_QUALIFIED_BRIDGE_SHA256:approval},
    });
    if (expected) {
      assert.notEqual(result.status,0);
      assert.match(result.stderr, expected);
      assert.deepEqual(await readdir(dir), files);
    } else {
      assert.equal(result.status,0,result.stderr);
      const signed = verifyRelease(JSON.parse(await readFile(join(dir,'manifest.json'))),key);
      assert.equal(signed.sequence, sequence);
      assert.equal(signed.platform ?? 'all',target);
      if (target !== 'all') assert.throws(() => verifyRelease({...signed, platform:undefined},key));
      assert.ok(signed.downloads.every(file=>file.url.startsWith('https://cdn.ai.astrea.systems/')));
    }
  }
});
