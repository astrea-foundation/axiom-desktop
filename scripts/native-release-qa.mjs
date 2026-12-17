import { execFileSync } from 'node:child_process';
import { createHash, randomBytes } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';

const service = 'stream.axiom.axiomcli';
const apiOrigin = 'https://api.ai.astrea.systems';

// Mirrors DeploymentScope::Isolated for the two XDG roots used by the
// installed-image acceptance runner. macOS paths are encoded as UTF-8.
function profileAccount(environment, temporary) {
  const roots = [environment.XDG_CONFIG_HOME, environment.XDG_DATA_HOME].map(root => {
    if (!root || !path.isAbsolute(root) || !path.resolve(root).startsWith(path.resolve(temporary) + path.sep)) {
      throw new Error('Native release QA profile must stay inside the disposable runner temporary directory');
    }
    return path.join(root, 'axiom');
  });
  const hash = input => createHash('sha256').update(input).digest('base64url');
  return `native-refresh-token-v1-isolated-${hash(roots.join('\0'))}-${hash(apiOrigin)}`;
}

const quoted = value => {
  if (/[\r\n\0]/.test(value)) throw new Error('Invalid native QA argument');
  return '"' + value.replaceAll('\\', '\\\\').replaceAll('"', '\\"') + '"';
};

export function nativeQaFixture(source) {
  if (source.GITHUB_ACTIONS !== 'true' || source.RUNNER_ENVIRONMENT !== 'github-hosted'
      || source.RUNNER_OS !== 'macOS' || !path.isAbsolute(source.RUNNER_TEMP ?? '')) {
    throw new Error('Native release credentials can only be prepared on a disposable GitHub macOS runner');
  }
  let fixture;
  try { fixture = JSON.parse(source.AXIOM_INSTALLED_NATIVE_QA ?? ''); }
  catch { throw new Error('The protected native-session QA credential is required; an automation API key cannot sign into ACP'); }
  if (!/^\d+\.\d+\.\d+$/.test(fixture.version ?? '') || !/^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/.test(fixture.accountId ?? '')
      || !/^[A-Za-z0-9_-]{32,128}$/.test(fixture.clientId ?? '')
      || !/^axr_[A-Za-z0-9_-]{32,128}$/.test(fixture.refreshToken ?? '')
      || !/^[0-9a-f]{32}$/.test(fixture.sessionId ?? '')) {
    throw new Error('Invalid native-session release QA credential');
  }
  return fixture;
}

// Each product has a separate disposable profile and Keychain. Never seed
// a profile's original refresh token again after the first process uses it.
export function prepareNativeReleaseQa(source, environment, version, run = (args, input) => execFileSync('/usr/bin/security', args, { input, stdio: ['pipe', 'pipe', 'pipe'] })) {
  const fixture = nativeQaFixture(source);
  if (fixture.version !== version) throw new Error('The native QA credential belongs to a different release');
  const marker = path.join(source.RUNNER_TEMP, 'axiom-installed-native-qa.json');
  const keychain = path.join(source.RUNNER_TEMP, 'axiom-installed-native-qa.keychain-db');
  const identity = path.join(environment.XDG_DATA_HOME, 'axiom/shared/identity/client-id');
  const account = profileAccount(environment, source.RUNNER_TEMP);
  if (existsSync(marker)) {
    const previous = JSON.parse(readFileSync(marker, 'utf8'));
    if (previous.account !== account || previous.clientId !== fixture.clientId || previous.accountId !== fixture.accountId || previous.sessionId !== fixture.sessionId) {
      throw new Error('A different native QA session already owns this runner');
    }
  } else {
    if (existsSync(keychain)) throw new Error('Reconcile the existing native QA keychain before restarting acceptance');
    const password = randomBytes(32).toString('hex');
    const commands = [
      `create-keychain -p ${quoted(password)} ${quoted(keychain)}`,
      `set-keychain-settings -lut 10800 ${quoted(keychain)}`,
      `unlock-keychain -p ${quoted(password)} ${quoted(keychain)}`,
      `add-generic-password -A -a ${quoted(account)} -s ${quoted(service)} -w ${quoted(fixture.refreshToken)} ${quoted(keychain)}`,
      `list-keychains -d user -s ${quoted(keychain)}`,
      // Both native metadata lookup and apple-native-keyring-store select the
      // default User-domain keychain, independently of the search list.
      `default-keychain -d user -s ${quoted(keychain)}`,
    ];
    try {
      // Secrets travel on stdin, never argv or release logs.
      for (const command of commands) run(['-i'], command + '\n');
      run(['find-generic-password', '-a', account, '-s', service, keychain]);
    } catch { throw new Error('Could not prepare the isolated native-session QA keychain'); }
    writeFileSync(marker, JSON.stringify({ account, clientId: fixture.clientId, accountId: fixture.accountId, sessionId: fixture.sessionId }) + '\n', { mode: 0o600 });
  }
  mkdirSync(path.dirname(identity), { recursive: true, mode: 0o700 });
  if (existsSync(identity) && readFileSync(identity, 'utf8').trim() !== fixture.clientId) throw new Error('The native QA installation identity changed');
  writeFileSync(identity, fixture.clientId + '\n', { mode: 0o600 });
  return { accountId: fixture.accountId, sessionId: fixture.sessionId };
}
