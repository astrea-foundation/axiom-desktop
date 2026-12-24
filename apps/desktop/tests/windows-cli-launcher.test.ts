import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';

// apps/axiom-launcher has the tests for the launcher program itself.
test('a command window that was open during an update resumes on the right line', async () => {
  // cmd.exe reopens a .cmd file after each command and continues from the same byte.
  // Through 0.2.2 the file ran PowerShell for as long as the app was open, so an
  // update replaces it under that window. Its last line has to stay where it was.
  for (const [name, resumeAt] of [['astrea', 95], ['astreaai', 97], ['axiomcli', 97]] as const) {
    const launcher = await readFile(new URL(`../build/cli/${name}.cmd`, import.meta.url));
    assert.equal(launcher.subarray(resumeAt).toString(), 'exit /b %errorlevel%\n', name);
    assert.ok(launcher.includes(`\n"%~dp0${name}.exe" %*\n`), name);
  }
});
