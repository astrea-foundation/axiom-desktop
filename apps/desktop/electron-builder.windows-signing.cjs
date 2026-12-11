const { signingSettings } = require('./scripts/windows-signing.cjs');

module.exports = {
  extends: './electron-builder.yml',
  forceCodeSigning: true,
  win: {
    // Root DLLs, native resources, launchers and unpacked modules are batch-signed
    // in after-pack.cjs to avoid spawning a separate Artifact Signing session per
    // file. electron-builder still signs Axiom.exe (post-rcedit), elevate.exe,
    // the uninstaller and the final NSIS installer; verify-windows-package.ps1
    // recursively checks every .exe/.dll/.node/.ps1 signature afterward.
    signExts: [],
    signtoolOptions: {
      sign: require.resolve('./scripts/windows-signing.cjs'),
      signingHashAlgorithms: ['sha256'],
      publisherName: signingSettings().PUBLISHER,
    },
  },
};
