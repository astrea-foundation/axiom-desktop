const path = require('node:path');

const CLI_EXECUTABLES = new Set(['axiomcli', 'astrea']);
const CLI_IDENTIFIER = 'axiomcli';

function withAxiomCliSignOptions(options) {
  const previousOptionsForFile = options.optionsForFile;
  return {
    ...options,
    optionsForFile(filePath) {
      const base =
        typeof previousOptionsForFile === 'function' ? previousOptionsForFile(filePath) || {} : {};
      const normalized = filePath.replace(/\\/g, '/');
      const basename = path.posix.basename(normalized);
      if (
        normalized.includes('/Contents/Resources/bin/') &&
        CLI_EXECUTABLES.has(basename)
      ) {
        const existingArgs = Array.isArray(base.additionalArguments)
          ? [...base.additionalArguments]
          : [];
        if (!existingArgs.includes('--identifier')) {
          existingArgs.push('--identifier', CLI_IDENTIFIER);
        }
        return {
          ...base,
          additionalArguments: existingArgs,
        };
      }
      return base;
    },
  };
}

function loadMacCodeSign() {
  const desktopDir = path.resolve(__dirname, '..');
  const electronBuilderDir = path.dirname(
    require.resolve('electron-builder/package.json', { paths: [desktopDir, __dirname] })
  );
  const appBuilderLibDir = path.dirname(
    require.resolve('app-builder-lib/package.json', { paths: [electronBuilderDir] })
  );
  return require(require.resolve('app-builder-lib/out/codeSign/macCodeSign', {
    paths: [appBuilderLibDir],
  }));
}

async function signMac(options) {
  const { sign } = loadMacCodeSign();
  return sign(withAxiomCliSignOptions(options));
}

signMac.withAxiomCliSignOptions = withAxiomCliSignOptions;
module.exports = signMac;
