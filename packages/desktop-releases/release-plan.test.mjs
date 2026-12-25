import assert from 'node:assert/strict';
import test from 'node:test';
import {prepareRelease, releaseTarget} from '../../scripts/release-plan.mjs';

test('one stable sequence skips unrelated OS versions and clears scope at convergence', () => {
  assert.throws(() => prepareRelease({version:'0.2.4'}, [], 'patch','--windows'), /all-platform/);
  const first = {version:'0.2.5'};
  const win = prepareRelease(first, ['v0.2.4','v0.2.5','v0.2.8-rc.1'], 'patch','--windows');
  assert.equal(releaseTarget(win, '0.2.6'), 'win');
  const mac = prepareRelease(win, ['v0.2.9','v0.2.10'], 'patch','--macos');
  assert.equal(releaseTarget(mac, '0.2.11'), 'mac');
  assert.equal(releaseTarget(prepareRelease(mac, [], 'patch', '--linux'), '0.2.12'), 'linux');
  assert.deepEqual(prepareRelease(mac, [], 'patch','--all'), {version:'0.2.12'});
  assert.deepEqual(prepareRelease(mac, [], 'minor','--all'), {version:'0.3.0'});
  assert.throws(() => releaseTarget({...win,version:'0.2.7'},'0.2.7'));
  assert.throws(() => releaseTarget(win, '0.2.7'));
  assert.throws(() => prepareRelease(first, [], 'minor','--windows'));
  assert.throws(() => prepareRelease(first, [], 'patch','--typo'));
});
