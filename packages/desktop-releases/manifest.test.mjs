import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { ASTREA_RELEASE_API, LEGACY_RELEASE_API, parseRelease, RELEASE_API } from './manifest.mjs';

const contract = JSON.parse(readFileSync(new URL('./contract-fixtures.json', import.meta.url), 'utf8'));
for (const fixture of contract.cases) {
  test(`release contract: ${fixture.name}`, () => {
    const value = structuredClone(contract.release);
    for (const change of fixture.changes) {
      const parts = change.path.slice(1).split('/');
      const key = parts.pop();
      const parent = parts.reduce((value, part) => value[part], value);
      if (change.remove) delete parent[key];
      else if (change.repeat) parent[key] = Array.from({length: change.repeat}, () => structuredClone(parent[key][0]));
      else parent[key] = change.value;
    }
    if (fixture.valid) {
      const parsed = parseRelease(value);
      assert.equal(parsed.version, value.version);
      assert.deepEqual(parseRelease(parsed), parsed);
      assert.ok(parsed.downloads.every(file => file.format !== 'tar.gz'));
      assert.equal(parsed.cliDownloads?.length ?? 0, value.cliDownloads?.length ?? 0);
    } else {
      assert.throws(() => parseRelease(value));
    }
  });
}

const {generateKeyPairSync} = await import('node:crypto');
const {publicKeyHex, signRelease, verifyRelease} = await import('./signing.mjs');
const {requireCompleteRelease} = await import('./manifest.mjs');
const signed = JSON.parse(readFileSync(new URL('./signed-fixture.json',import.meta.url),'utf8'));
const universal = JSON.parse(readFileSync(new URL('./universal-fixture.json',import.meta.url),'utf8'));
test('combined release has eight signed installers and rejects mixed architecture inventories', () => {
  const {release,publicKey} = universal;
  verifyRelease(release,publicKey);
  requireCompleteRelease(release);
  assert.equal(release.downloads.length,5);
  assert.equal(release.cliDownloads.length,3);
  for (const mutate of [r=>r.cliDownloads.pop(),r=>r.schemaVersion=2,r=>r.downloads[0].arch='x64']) {
    const changed=structuredClone(release);mutate(changed);
    assert.throws(()=>requireCompleteRelease(parseRelease(changed)));
  }
});
test('Node signature matches the native shared vector and rejects altered metadata or keys', () => {
  verifyRelease(signed.release,signed.publicKey);
  for (const mutate of [r=>r.downloads[0].sha256='f'.repeat(64),r=>r.sequence++,r=>r.revision='b'.repeat(40),r=>r.cliDownloads.pop()]) {
    const release=structuredClone(signed.release);mutate(release);
    assert.throws(()=>verifyRelease(release,signed.publicKey));
  }
  assert.throws(()=>verifyRelease(signed.release,'c'.repeat(64)));
  assert.throws(()=>verifyRelease(contract.release,signed.publicKey));
});
test('signing enforces the matching Ed25519 trust identity and complete publication matrix', () => {
  const {privateKey}=generateKeyPairSync('ed25519');
  const pem=privateKey.export({type:'pkcs8',format:'pem'}), key=publicKeyHex(pem);
  const release=signRelease(contract.release,pem,key);
  verifyRelease(release,key);requireCompleteRelease(release);
  assert.throws(()=>signRelease(contract.release,pem,signed.publicKey));
  release.cliDownloads.pop();assert.throws(()=>requireCompleteRelease(release),/Incomplete/);
});
test('parses dual Astrea and Axiom artifact names and CDN hosts while rejecting wrong prefixes', () => {
  assert.equal(RELEASE_API, 'https://ai.astrea.systems/api/releases/latest');
  assert.equal(ASTREA_RELEASE_API, 'https://ai.astrea.systems/api/releases/latest');
  assert.equal(LEGACY_RELEASE_API, 'https://axiom.stream/api/releases/latest');
  const astrea = structuredClone(universal.release);
  astrea.downloads = astrea.downloads.map((file) => {
    const name = file.name.replace(/^Axiom-/, 'Astrea-');
    return {
      ...file,
      name,
      url: `https://cdn.ai.astrea.systems/downloads/${astrea.version}/${name}`,
      githubUrl: `https://github.com/astrea-foundation/axiom-releases/releases/download/v${astrea.version}/${name}`,
    };
  });
  astrea.cliDownloads = astrea.cliDownloads.map((file) => {
    const name = file.name.replace(/^AxiomCLI-/, 'AstreaCLI-');
    return {
      ...file,
      name,
      url: `https://cdn.ai.astrea.systems/downloads/${astrea.version}/${name}`,
      githubUrl: `https://github.com/astrea-foundation/axiom-releases/releases/download/v${astrea.version}/${name}`,
    };
  });
  assert.equal(parseRelease(astrea).downloads[0].name, 'Astrea-0.2.0-mac-universal.pkg');

  const wrongDesktop = structuredClone(astrea);
  wrongDesktop.downloads[0].name = 'Other-0.2.0-mac-universal.pkg';
  wrongDesktop.downloads[0].url = 'https://cdn.ai.astrea.systems/downloads/0.2.0/Other-0.2.0-mac-universal.pkg';
  wrongDesktop.downloads[0].githubUrl = 'https://github.com/astrea-foundation/axiom-releases/releases/download/v0.2.0/Other-0.2.0-mac-universal.pkg';
  assert.throws(() => parseRelease(wrongDesktop), /Invalid release artifact/);

  const wrongCdn = structuredClone(astrea);
  wrongCdn.downloads[0].url = 'https://evil.example/downloads/0.2.0/Astrea-0.2.0-mac-universal.pkg';
  assert.throws(() => parseRelease(wrongCdn), /Invalid release artifact/);
});

test('accepts real pacman package names axiom-desktop and astrea-desktop on both CDNs while rejecting them for non-pacman formats and CLI', () => {
  for (const [cdnHost, desktopPrefix, cliPrefix, pacmanPrefix] of [
    ['cdn.axiom.stream', 'Axiom-', 'AxiomCLI-', 'axiom-desktop-'],
    ['cdn.ai.astrea.systems', 'Astrea-', 'AstreaCLI-', 'axiom-desktop-'],
    ['cdn.ai.astrea.systems', 'Astrea-', 'AstreaCLI-', 'astrea-desktop-'],
  ]) {
    const manifest = structuredClone(universal.release);
    manifest.downloads = manifest.downloads.map((file) => {
      const name = file.format === 'pacman'
        ? `${pacmanPrefix}${manifest.version}-x64.pkg.tar.xz`
        : file.name.replace(/^Axiom-/, desktopPrefix);
      return {
        ...file,
        name,
        url: `https://${cdnHost}/downloads/${manifest.version}/${name}`,
        githubUrl: `https://github.com/astrea-foundation/axiom-releases/releases/download/v${manifest.version}/${name}`,
      };
    });
    manifest.cliDownloads = manifest.cliDownloads.map((file) => {
      const name = file.name.replace(/^AxiomCLI-/, cliPrefix);
      return {
        ...file,
        name,
        url: `https://${cdnHost}/downloads/${manifest.version}/${name}`,
        githubUrl: `https://github.com/astrea-foundation/axiom-releases/releases/download/v${manifest.version}/${name}`,
      };
    });
    const parsed = parseRelease(manifest);
    requireCompleteRelease(parsed);
    assert.equal(parsed.downloads.find((f) => f.format === 'pacman')?.name, `${pacmanPrefix}0.2.0-x64.pkg.tar.xz`);
  }

  for (const bad of [
    (m) => {
      const deb = m.downloads.find((f) => f.format === 'deb');
      deb.name = 'axiom-desktop-0.2.0-linux-x64.deb';
      deb.url = 'https://cdn.ai.astrea.systems/downloads/0.2.0/axiom-desktop-0.2.0-linux-x64.deb';
      deb.githubUrl = 'https://github.com/astrea-foundation/axiom-releases/releases/download/v0.2.0/axiom-desktop-0.2.0-linux-x64.deb';
    },
    (m) => {
      const appImage = m.downloads.find((f) => f.format === 'AppImage');
      appImage.name = 'astrea-desktop-0.2.0-linux-x64.AppImage';
      appImage.url = 'https://cdn.ai.astrea.systems/downloads/0.2.0/astrea-desktop-0.2.0-linux-x64.AppImage';
      appImage.githubUrl = 'https://github.com/astrea-foundation/axiom-releases/releases/download/v0.2.0/astrea-desktop-0.2.0-linux-x64.AppImage';
    },
    (m) => {
      const mac = m.downloads.find((f) => f.format === 'pkg');
      mac.name = 'axiom-desktop-0.2.0-mac-universal.pkg';
      mac.url = 'https://cdn.ai.astrea.systems/downloads/0.2.0/axiom-desktop-0.2.0-mac-universal.pkg';
      mac.githubUrl = 'https://github.com/astrea-foundation/axiom-releases/releases/download/v0.2.0/axiom-desktop-0.2.0-mac-universal.pkg';
    },
    (m) => {
      const win = m.downloads.find((f) => f.format === 'exe');
      win.name = 'astrea-desktop-0.2.0-win-universal.exe';
      win.url = 'https://cdn.ai.astrea.systems/downloads/0.2.0/astrea-desktop-0.2.0-win-universal.exe';
      win.githubUrl = 'https://github.com/astrea-foundation/axiom-releases/releases/download/v0.2.0/astrea-desktop-0.2.0-win-universal.exe';
    },
    (m) => {
      const cli = m.cliDownloads[0];
      cli.name = 'axiom-desktop-0.2.0-mac-universal.pkg';
      cli.url = 'https://cdn.ai.astrea.systems/downloads/0.2.0/axiom-desktop-0.2.0-mac-universal.pkg';
      cli.githubUrl = 'https://github.com/astrea-foundation/axiom-releases/releases/download/v0.2.0/axiom-desktop-0.2.0-mac-universal.pkg';
    },
  ]) {
    const invalid = structuredClone(universal.release);
    bad(invalid);
    assert.throws(() => parseRelease(invalid), /Invalid release artifact/);
  }
});

test('complete Bridge and Astrea inventories require a real pacman archive', () => {
  for (const [brand, host] of [['Axiom', 'cdn.axiom.stream'], ['Astrea', 'cdn.ai.astrea.systems']]) {
    for (const extension of ['pkg.tar.xz', 'pkg.tar.zst', 'pacman']) {
      const release = structuredClone(universal.release);
      for (const item of [...release.downloads, ...release.cliDownloads]) {
        item.name = item.format === 'pacman'
          ? `${brand.toLowerCase()}-desktop-${release.version}-x64.${extension}`
          : item.name.replace(/^Axiom/, brand);
        item.url = `https://${host}/downloads/${release.version}/${item.name}`;
        item.githubUrl = `https://github.com/astrea-foundation/axiom-releases/releases/download/v${release.version}/${item.name}`;
      }
      if (extension === 'pacman') assert.throws(() => parseRelease(release));
      else assert.equal(requireCompleteRelease(release).downloads.length + release.cliDownloads.length, 8);
    }
  }
});

if (process.env.AXIOM_RELEASE_ARCHIVE) {
  test('every supplied archived inventory parses with its original version', async () => {
    const { readdirSync } = await import('node:fs');
    const { join } = await import('node:path');
    const root = process.env.AXIOM_RELEASE_ARCHIVE;
    const names = readdirSync(root).filter(name => name.endsWith('.json'));
    assert.ok(names.length >= 29);
    for (const name of names) {
      const manifest = parseRelease(JSON.parse(readFileSync(join(root, name), 'utf8')));
      assert.equal(name, manifest.version + '.json');
    }
  });
}

test('OS patches require an explicit scope and the complete native Desktop and CLI set', async () => {
  const {requireReleaseInventory, requireCompleteRelease} = await import('./manifest.mjs');
  const {release} = JSON.parse(readFileSync(new URL('./universal-fixture.json', import.meta.url), 'utf8'));
  assert.deepEqual(requireReleaseInventory(release, 'all'), release);
  for (const platform of ['win', 'mac', 'linux']) {
    const inScope = file => file.platform === platform;
    const scoped = {...release, platform, downloads:release.downloads.filter(inScope), cliDownloads:release.cliDownloads.filter(inScope)};
    assert.deepEqual(requireReleaseInventory(scoped, platform), scoped);
    assert.throws(() => requireCompleteRelease(scoped));
    assert.throws(() => requireReleaseInventory(scoped, 'all'));
    assert.throws(() => requireReleaseInventory({...release, platform}));
    assert.throws(() => requireReleaseInventory({...scoped, cliDownloads:[]}));
    assert.throws(() => requireReleaseInventory({...scoped, downloads:scoped.downloads.slice(1)}));
    const {platform: ignored, ...unmarked} = scoped;
    assert.throws(() => requireReleaseInventory(unmarked));
  }
});
