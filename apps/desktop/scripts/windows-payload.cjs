const {createHash} = require('node:crypto');
const {createReadStream} = require('node:fs');
const {readdir, writeFile} = require('node:fs/promises');
const path = require('node:path');
const assertWindowsRuntime = require('../../../scripts/windows-runtime.cjs');

async function fingerprint(file, name) {
  const hash = createHash('sha256');
  const stream = createReadStream(file);
  for await (const chunk of stream) hash.update(chunk);
  const bytes = stream.bytesRead;
  if (!bytes && /\.(exe|dll|node)$/i.test(name)) throw new Error('Empty Windows binary ' + name);
  return {name, bytes, sha256: hash.digest('hex')};
}

async function inventory(directory, brand, uninstaller, uninstallerIcon) {
  const cli = {Axiom:'axiomcli', Astrea:'astrea'}[brand];
  if (!cli) throw new Error('Unexpected Desktop product');
  const files = [];
  async function visit(prefix) {
    const entries = await readdir(path.join(directory, prefix), {withFileTypes: true});
    for (const entry of entries) {
      const name = prefix + entry.name;
      if (entry.isDirectory()) await visit(name + '/');
      else if (entry.isFile()) {
        if (/\.(exe|dll|node)$/i.test(name)) assertWindowsRuntime(path.join(directory, name));
        files.push(await fingerprint(path.join(directory, name), name));
      }
      else throw new Error('Unsupported Windows payload entry ' + name);
    }
  }
  await visit('');
  files.push(await fingerprint(uninstaller, 'Uninstall ' + brand + '.exe'));
  if (uninstallerIcon) {
    const icon = await fingerprint(uninstallerIcon, 'uninstallerIcon.ico');
    if (!icon.bytes) throw new Error('Empty Windows uninstaller icon');
    files.push(icon);
  }
  const sizes = new Map(files.map(file => [file.name.toLowerCase(), file.bytes]));
  if (sizes.size !== files.length) throw new Error('Duplicate Windows payload path');
  for (const name of [brand + '.exe', 'resources/app.asar', 'resources/bin/' + cli + '.exe',
    'resources/bin/vcruntime140.dll', 'icudtl.dat', 'resources.pak', 'ffmpeg.dll',
    'libEGL.dll', 'libGLESv2.dll', 'v8_context_snapshot.bin', 'resources/installer/windows-cli-path.ps1']) {
    if (!sizes.get(name.toLowerCase())) throw new Error('Missing Windows runtime file ' + name);
  }
  return JSON.stringify({brand, files});
}

// Called by the NSIS target after resource editing, elevate.exe insertion
// and signing, including the separately compiled uninstaller.
module.exports = async function computeInstallerDefines(archs, uninstaller, uninstallerIcon) {
  const defines = {};
  for (const [arch, directory] of archs) {
    const suffix = {1:'64', 3:'ARM64'}[arch];
    if (!suffix) throw new Error('Unsupported Windows installer architecture');
    const data = await inventory(directory, this.appInfo.productFilename, uninstaller, uninstallerIcon);
    const file = await this.getTempFile('.json');
    await writeFile(file, data);
    defines['PAYLOAD_' + suffix] = file;
    defines['PAYLOAD_' + suffix + '_SHA256'] = createHash('sha256').update(data).digest('hex');
  }
  return defines;
};
