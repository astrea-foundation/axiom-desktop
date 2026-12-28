const { copyFile, chmod, lstat, mkdir, readdir, writeFile } = require('node:fs/promises');
const path = require('node:path');

module.exports = async function afterPack(context) {
  const root = context.packager.projectDir;
  const workspace = path.resolve(root, '../..');
  const resources = context.packager.getResourcesDir(context.appOutDir);
  // Electron's merger rewrites every nested Info.plist. Keep frozen runtimes
  // out of its temporary app inputs, then copy their exact signed bytes once
  // into the final universal app before signing it. Ordinary thin builds copy
  // normally, including when a command also asks for a universal target.
  const architecture = {1:'x64',3:'arm64'}[context.arch];
  const universalTarget = context.packager.packagerOptions?.targets?.get(context.packager.platform)?.has(4);
  const deferRuntimes = context.electronPlatformName === 'darwin' && architecture && universalTarget &&
    path.resolve(context.appOutDir) === path.resolve(context.packager.computeAppOutDir(context.outDir,4)+`-${architecture}-temp`);
  const format = context.packager.config.extraMetadata?.axiomUpdateFormat;
  if (!['exe', 'pkg', 'AppImage', 'deb', 'pacman'].includes(format)) throw new Error('Package must declare its update installation format');
  if (context.packager.config.asar) require('./verify-app-archive.cjs')(path.join(resources, 'app.asar'));
  await mkdir(resources, {recursive: true});
  await writeFile(path.join(resources, 'axiom-install.json'), JSON.stringify({schemaVersion: 1, product: 'desktop', format, versioned: false}) + '\n');
  await require('../../../scripts/package-licenses.cjs')(workspace, path.join(resources, 'licenses'));
  if (deferRuntimes) {
    try { await lstat(path.join(resources,'direct')); throw new Error('Frozen runtimes must be added after the universal merge'); }
    catch(error) { if(error.code !== 'ENOENT') throw error; }
  }
  if (process.env.AXIOM_DIRECT_BUNDLE) {
    const direct = require('../../../scripts/direct-bundle.cjs');
    if (!deferRuntimes) await direct.copyBundles(resources,path.resolve(workspace,process.env.AXIOM_DIRECT_BUNDLE),{
      platform:context.electronPlatformName,
      architecture:{0:'ia32',1:'x64',2:'armv7l',3:'arm64',4:'universal'}[context.arch],
      signed:context.packager.config.forceCodeSigning === true,
      teamId:process.env.APPLE_TEAM_ID,
    });
  } else if (context.packager.config.forceCodeSigning === true) {
    throw new Error('A production AstreaAI verifier bundle is required for signed installers');
  }
  if (context.electronPlatformName === 'darwin') {
    // Populate localized display names across all bundle locales so macOS Dock,
    // Finder, Spotlight, and Menu Bar display AstreaAI while Astrea.app stays on disk.
    const displayName = context.packager.config?.productName || require('../package.json').productName;
    const escaped = String(displayName).replace(/\\/g, '\\\\').replace(/"/g, '\\"');
    const strings = `"CFBundleDisplayName" = "${escaped}";\n"CFBundleName" = "${escaped}";\n`;
    const locales = new Set(['Base.lproj', 'en.lproj']);
    for (const entry of await readdir(resources, {withFileTypes: true})) {
      if (entry.isDirectory() && entry.name.endsWith('.lproj')) locales.add(entry.name);
    }
    for (const locale of locales) {
      await mkdir(path.join(resources, locale), {recursive: true});
      await writeFile(path.join(resources, locale, 'InfoPlist.strings'), strings, 'utf8');
    }
  }
  if (context.electronPlatformName === 'win32') {
    // electron-builder.yml adds the launcher programs. Keep the .cmd files for
    // scripts that name them. Never put a .ps1 here: PowerShell would choose it and
    // then refuse to run it under the default Windows execution policy.
    await mkdir(path.join(resources, 'launchers'), {recursive: true});
    for (const file of ['astreaai.cmd', 'astrea.cmd', 'axiomcli.cmd']) await copyFile(path.join(root, 'build/cli', file), path.join(resources, 'launchers', file));
    // The NSIS decoder bundled with electron-builder 26.15 cannot read modern
    // 7-Zip's automatic BCJ2/ARM64 filters and silently skips executable files.
    // https://github.com/electron-userland/electron-builder/issues/9983
    process.env.ELECTRON_BUILDER_7Z_FILTER = 'BCJ';
    context.packager.computeInstallerDefines = require('./windows-payload.cjs');
    await require('./bundle-windows-runtime.cjs')(resources, process.env.AXIOM_NATIVE_INPUT);
    if (context.packager.config.forceCodeSigning) {
      // Batch-sign root Electron DLLs/modules plus our copied native payload,
      // scripts, and unpacked native modules in one Artifact Signing session.
      // Leave Astrea.exe to electron-builder (which edits its resources after
      // afterPack) and leave resources/direct untouched (already signed and
      // digest-pinned by bundle.json).
      const files = new Set();
      async function collectDir(directory, pattern, recursive = false) {
        let entries;
        try { entries = await readdir(directory, {withFileTypes: true}); }
        catch (error) { if (error.code === 'ENOENT') return; throw error; }
        for (const entry of entries) {
          const full = path.join(directory, entry.name);
          if (entry.isDirectory()) {
            if (recursive) await collectDir(full, pattern, true);
          } else if (entry.isFile() && pattern.test(entry.name)) {
            files.add(full);
          }
        }
      }
      await collectDir(context.appOutDir, /\.(dll|node|ps1)$/i, false);
      for (const folder of ['bin','launchers','installer']) {
        await collectDir(path.join(resources,folder), /\.(exe|dll|node|ps1)$/i, false);
      }
      await collectDir(path.join(resources,'app.asar.unpacked'), /\.(exe|dll|node|ps1)$/i, true);
      if (files.size > 0) {
        const signer = require('./windows-signing.cjs');
        const sorted = [...files].sort();
        if (typeof signer.signFiles === 'function') await signer.signFiles(sorted);
        else for (const file of sorted) await signer.sign({path:file, hash:'sha256', isNest:false});
      }
    }
  }
  if (context.electronPlatformName === 'linux') {
    // electron-builder copies appOutDir into the AppImage after creating AppRun.
    // Our launcher supports the CLI without starting Electron and retains its sandbox.
    await copyFile(path.join(root, 'build/AppRun'), path.join(context.appOutDir, 'AppRun'));
    await chmod(path.join(context.appOutDir, 'AppRun'), 0o755);
    await mkdir(resources, { recursive: true });
    await copyFile(path.join(root, 'resources/icon.png'), path.join(resources, 'icon.png'));
    await copyFile(path.join(root, 'scripts/install-appimage.sh'), path.join(resources, 'install-appimage.sh'));
    await chmod(path.join(resources, 'install-appimage.sh'), 0o755);
  }
};
