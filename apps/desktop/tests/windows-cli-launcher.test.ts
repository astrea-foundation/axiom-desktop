import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { chmod, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import test, { type TestContext } from 'node:test';
import { fileURLToPath } from 'node:url';

const launchers = ['astreaai', 'astrea', 'axiomcli'];
const source = (name: string) => fileURLToPath(new URL(`../build/cli/${name}.ps1`, import.meta.url));

/** Real launcher, with shell scripts standing in for the app and the installer. */
async function installation(t: TestContext, launcher: string) {
  if (process.platform === 'win32') {
    // Windows cannot run a script named .exe. docs/validation.md has the native check.
    t.skip('Needs executable script fixtures');
    return;
  }
  if (spawnSync('pwsh', ['-NoProfile', '-Command', 'exit 0']).error) {
    t.skip('PowerShell unavailable');
    return;
  }
  const root = await mkdtemp(path.join(os.tmpdir(), 'astrea-launcher-é 日本 [1]-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const pending = path.join(root, 'pending');
  const job = path.join(pending, 'job.json');
  const log = path.join(root, 'log');
  for (const directory of ['launchers', 'bin', 'pending', 'temporary']) await mkdir(path.join(root, directory));
  await writeFile(path.join(root, 'launchers', `${launcher}.ps1`), await readFile(source(launcher)));
  const executable = async (file: string, body: string) => {
    await writeFile(file, `#!/bin/sh\nprintf '%s\\n' "$0 $*" >> "$LOG"\n${body}\n`);
    await chmod(file, 0o755);
  };
  await executable(
    path.join(root, 'bin/astrea.exe'),
    'if [ ! -e "$LOG.updated" ]; then : > "$LOG.updated"; printf "%s" "$JOB" > "$AXIOM_UPDATE_HANDOFF"; exit 85; fi\nexit 0',
  );
  await executable(path.join(pending, 'update-helper.exe'), 'exit 0');
  await writeFile(job, JSON.stringify({ restart: { frontend: 'tui', cwd: '/home/José/日本', resume: 'session-1' } }));
  return {
    pending,
    job,
    run: (args: string[] = []) => {
      const result = spawnSync('pwsh', ['-NoProfile', '-File', path.join(root, 'launchers', `${launcher}.ps1`), ...args], {
        encoding: 'utf8',
        input: '\n',
        env: { ...process.env, LOG: log, JOB: job, TMPDIR: path.join(root, 'temporary') },
      });
      return { status: result.status, output: result.stdout + result.stderr };
    },
    calls: async () =>
      (await readFile(log, 'utf8')).trimEnd().split('\n').map(line => line.replaceAll(`${root}/`, '').trim()),
  };
}

test('the installed Windows launchers differ only in the oldest binary they accept', async () => {
  const [first, ...others] = await Promise.all(
    launchers.map(async name =>
      (await readFile(source(name), 'utf8')).replace(/'\.\.\/bin\/(astrea|axiomcli)\.exe'/, "'../bin/cli.exe'"),
    ),
  );
  for (const other of others) assert.equal(other, first);
});

for (const launcher of launchers) {
  test(`${launcher}.ps1 installs an update and reopens the same session`, async t => {
    const app = await installation(t, launcher);
    if (!app) return;
    const { status, output } = app.run(['--theme', 'dark']);
    assert.equal(status, 0, output);
    assert.deepEqual(await app.calls(), [
      'bin/astrea.exe --theme dark',
      'pending/update-helper.exe update --apply-job pending/job.json',
      'bin/astrea.exe tui --cwd /home/José/日本 --resume session-1',
    ]);
  });
}

test('a launcher that cannot use the prepared update reopens the installed version', async t => {
  for (const damage of [
    (app: { pending: string }) => rm(path.join(app.pending, 'update-helper.exe')),
    (app: { job: string }) => rm(app.job),
    (app: { job: string }) => writeFile(app.job, '{'),
    (app: { job: string }) => writeFile(app.job, '{"restart":{"frontend":"desktop"}}'),
  ]) {
    const app = await installation(t, 'astreaai');
    if (!app) return;
    await damage(app);
    const { status, output } = app.run(['--theme', 'dark']);
    assert.equal(status, 0, output);
    assert.match(output, /could not start the update\. Nothing was changed\./);
    assert.deepEqual(await app.calls(), ['bin/astrea.exe --theme dark', 'bin/astrea.exe --theme dark']);
  }
});

test('a failed update command reports the error without opening the app', async t => {
  const app = await installation(t, 'astreaai');
  if (!app) return;
  await rm(path.join(app.pending, 'update-helper.exe'));
  const { status, output } = app.run(['update']);
  assert.equal(status, 1, output);
  assert.match(output, /Nothing was changed\./);
  assert.deepEqual(await app.calls(), ['bin/astrea.exe update']);
});
