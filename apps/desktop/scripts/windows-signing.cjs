const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { execFileSync } = require('node:child_process');

function signingSettings(env = process.env) {
  const settings = {};
  for (const key of ['ENDPOINT', 'ACCOUNT', 'PROFILE', 'PUBLISHER']) {
    const value = env[`AXIOM_SIGNING_${key}`]?.trim();
    if (!value || /[\r\n]/.test(value)) throw new Error(`AXIOM_SIGNING_${key} is required`);
    settings[key] = value;
  }
  if (!/^https:\/\/[a-z0-9]+\.codesigning\.azure\.net\/?$/.test(settings.ENDPOINT)) {
    throw new Error('Signing endpoint must be a regional Microsoft Artifact Signing HTTPS endpoint');
  }
  for (const key of ['ACCOUNT', 'PROFILE']) {
    if (!/^[a-zA-Z][a-zA-Z0-9-]{3,98}[a-zA-Z0-9]$/.test(settings[key]) || settings[key].includes('--')) {
      throw new Error(`Invalid signing ${key.toLowerCase()} name`);
    }
  }
  return settings;
}

function assertWindowsSigningHost() {
  if (process.platform !== 'win32' || process.arch !== 'x64') {
    throw new Error('Artifact Signing must run on an x64 Windows signing host (including for ARM64 payloads)');
  }
}

function signFiles(filePaths) {
  signingSettings();
  assertWindowsSigningHost();
  if (!Array.isArray(filePaths) || filePaths.length === 0) {
    throw new Error('At least one file path is required for Windows signing');
  }
  const normalized = filePaths.map((file) => {
    if (typeof file !== 'string' || !file.trim() || /[,\r\n]/.test(file)) {
      throw new Error(`Invalid Windows signing path: ${file}`);
    }
    return path.resolve(file);
  });
  const script = path.join(__dirname, 'sign-windows.ps1');
  if (normalized.length === 1) {
    execFileSync('pwsh', ['-NoProfile', '-NonInteractive', '-File', script, '-FilePath', normalized[0]], { stdio: 'inherit' });
    return;
  }
  const listDir = fs.mkdtempSync(path.join(os.tmpdir(), 'axiom-win-sign-'));
  const listFile = path.join(listDir, 'files.txt');
  try {
    fs.writeFileSync(listFile, `${normalized.join('\n')}\n`, 'utf8');
    execFileSync('pwsh', ['-NoProfile', '-NonInteractive', '-File', script, '-FileListPath', listFile], { stdio: 'inherit' });
  } finally {
    fs.rmSync(listDir, { recursive: true, force: true });
  }
}

function sign(configuration) {
  signingSettings();
  assertWindowsSigningHost();
  if (configuration.hash !== 'sha256' || configuration.isNest) throw new Error('Only a single SHA256 signature is supported');
  signFiles([configuration.path]);
}

module.exports = { signingSettings, sign, signFiles };
