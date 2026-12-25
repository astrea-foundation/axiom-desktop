import {createHash} from 'node:crypto';
import {createReadStream} from 'node:fs';
import {readdir, stat, writeFile} from 'node:fs/promises';
import {execFileSync} from 'node:child_process';
import path from 'node:path';
import {artifactFormat, canonicalJson, compareVersions, parseRelease, requireCompleteRelease, requireReleaseInventory} from '../packages/desktop-releases/manifest.mjs';
import {publicKeyHex, signRelease, verifyRelease} from '../packages/desktop-releases/signing.mjs';

const [directory, version, signing = 'unsigned'] = process.argv.slice(2);
if (!directory || !version || !['unsigned','signed'].includes(signing)) throw new Error('Usage: download-manifest.mjs DIRECTORY VERSION [unsigned|signed]');
const revision = process.env.AXIOM_RELEASE_REVISION ?? execFileSync('git', ['rev-parse', 'HEAD'], {encoding:'utf8'}).trim();
const sequence = Number(process.env.AXIOM_RELEASE_SEQUENCE ?? execFileSync('git', ['show','-s','--format=%ct',revision], {encoding:'utf8'}).trim());
const downloads = [], cliDownloads = [];
const entries = (await readdir(directory)).sort();
const hasAstreaNames = entries.some(name => /^(Astrea(?:CLI)?-|astrea-desktop-)/.test(name));
const hasLegacyNames = entries.some(name => /^(Axiom(?:CLI)?-)/.test(name));
if (hasAstreaNames && hasLegacyNames) throw new Error('Mixed release brands');
const cdnHost = hasAstreaNames ? 'cdn.ai.astrea.systems' : 'cdn.axiom.stream';
if (process.env.AXIOM_DOWNLOAD_HOST && process.env.AXIOM_DOWNLOAD_HOST !== cdnHost)
  throw new Error('Release brand must match download host');
for (const name of entries) {
  const format = artifactFormat(name); if (!format) continue;
  if (!name.includes(`-${version}-`)) throw new Error(`Artifact version mismatch: ${name}`);
  const file = path.join(directory, name), metadata = await stat(file);
  if (!metadata.isFile() || metadata.size === 0) throw new Error(`Invalid artifact: ${name}`);
  const hash = createHash('sha256'); for await (const chunk of createReadStream(file)) hash.update(chunk);
  const product = name.startsWith('AxiomCLI-') || name.startsWith('AstreaCLI-') ? 'cli' : 'desktop';
  const platform = format === 'pkg' ? 'mac' : format === 'exe' ? 'win' : 'linux';
  const arch = /-universal[.-]/.test(name) ? 'universal' : /-arm64[.-]/.test(name) ? 'arm64' : /-(?:x64|x86_64|amd64)[.-]/.test(name) ? 'x64' : null;
  (product === 'cli' ? cliDownloads : downloads).push({name, product, platform, arch, format, bytes:metadata.size, sha256:hash.digest('hex'),
    url:`https://${cdnHost}/downloads/${version}/${name}`, githubUrl:`https://github.com/astrea-foundation/axiom-releases/releases/download/v${version}/${name}`});
}
const target = process.env.AXIOM_RELEASE_TARGET ?? 'all';
if (target !== 'all' && (signing !== 'signed' || !hasAstreaNames)) throw new Error('Only signed Astrea releases may be scoped');
let release = parseRelease({...(target === 'all' ? {} : {platform:target}), schemaVersion:signing === 'signed' || [...downloads,...cliDownloads].some(file=>file.arch === 'universal') ? 3 : 2, version, revision, sequence, signing:'unsigned', downloads, cliDownloads});
if (signing === 'signed') {
  requireReleaseInventory(release, target);
  // Unsigned local package previews cannot be published. Every signable
  // Astrea inventory must advance both coordinates of the live signed Bridge.
  if (hasAstreaNames) {
    const response = await fetch('https://axiom.stream/api/releases/latest', {
      redirect: 'error', signal: AbortSignal.timeout(30000),
    });
    if (response.status !== 200) throw new Error('Cannot verify the Bridge release');
    const bridge = requireCompleteRelease(await response.json());
    if (!(process.env.AXIOM_UPDATE_PUBLIC_KEYS ?? '').split(',').some(key => {
      try { verifyRelease(bridge, key.trim()); return true; } catch { return false; }
    })) throw new Error('Untrusted Bridge release');
    if (![...bridge.downloads, ...bridge.cliDownloads].every(file =>
      file.url.startsWith('https://cdn.axiom.stream/') && /^(Axiom(?:CLI)?-|axiom-desktop-)/.test(file.name)))
      throw new Error('Expected a legacy Bridge inventory');
    const qualified = createHash('sha256').update(canonicalJson(bridge)).digest('hex');
    if (compareVersions(bridge.version, '0.1.38') <= 0 || bridge.sequence <= 1797215051 ||
        bridge.revision === 'a90c06dca4ec29d7aad4382a68f48b558a825caa' ||
        qualified !== process.env.AXIOM_QUALIFIED_BRIDGE_SHA256)
      throw new Error('Live inventory is not the qualified Bridge');
    if (compareVersions(version, bridge.version) <= 0 || sequence <= bridge.sequence)
      throw new Error('Astrea must exceed the Bridge version and sequence');
  }
  const privateKey = process.env.AXIOM_UPDATE_SIGNING_KEY;
  const publicKey = publicKeyHex(privateKey);
  if (!(process.env.AXIOM_UPDATE_PUBLIC_KEYS ?? '').split(',').map(s=>s.trim()).includes(publicKey)) throw new Error('Signing key is absent from compiled trust configuration');
  release = signRelease(release, privateKey, publicKey);
}
await writeFile(path.join(directory, 'SHA256SUMS'), [...release.downloads,...release.cliDownloads].map(f=>`${f.sha256}  ${f.name}\n`).join(''));
await writeFile(path.join(directory, 'manifest.json'), JSON.stringify(release, null, 2)+'\n');
console.log(`Prepared ${release.signing} inventory for ${downloads.length} Desktop and ${cliDownloads.length} CLI installers.`);
