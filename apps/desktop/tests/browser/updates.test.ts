import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { mkdir } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { chromium, type Browser, type Page } from 'playwright';
import { createServer, type ViteDevServer } from 'vite';
import react from '@vitejs/plugin-react';
import tailwindcss from '@tailwindcss/vite';
import { desktopReleaseFixture } from '../../../../fixtures/desktop-releases.mts';
import type { UpdateState } from '../../src/shared/updates';

declare global {
  interface Window {
    __updatesTest: { update(patch: Partial<UpdateState>): void };
  }
}

let browser: Browser, server: ViteDevServer, origin: string;
const captures = process.env.AXIOM_UPDATE_CAPTURE_DIR;
const release = desktopReleaseFixture();
before(async () => {
  server = await createServer({ cacheDir: fileURLToPath(new URL("../../node_modules/.vite-tests/updates.test", import.meta.url)), configFile:false, root:fileURLToPath(new URL('../../src/renderer',import.meta.url)), plugins:[react(),tailwindcss()],
    server:{host:'127.0.0.1',port:0},logLevel:'error' });
  await server.listen(); origin = server.resolvedUrls!.local[0]!;
  browser = await chromium.launch({headless:true});
  if (captures) await mkdir(captures,{recursive:true});
});
after(async () => { await browser?.close(); await server?.close(); });

async function open(theme = 'light', overrides: Partial<UpdateState> = {}, options: { connected?: boolean; language?: string } = {}) {
  const page = await browser.newPage({viewport:{width:1120,height:800},bypassCSP:true});
  page.setDefaultTimeout(8000);
  page.setDefaultNavigationTimeout(30000);
  const errors: string[] = []; page.on('pageerror', error => errors.push(error.message));
  await page.route('**/*', route => route.request().url().startsWith(origin) ? route.continue() : route.abort());
  await page.addInitScript({content:'window.__name = (fn) => fn;'});
  await page.addInitScript(({theme, initial, connected, language}) => {
    localStorage.setItem('axiom.theme',theme);
    let state = initial;
    const listeners = new Set<(state: UpdateState) => void>();
    let installs = 0, cancellations = 0;
    let checks = 0;
    const autoUpdateCalls: boolean[] = [];
    let finish: ((state: UpdateState) => void) | null = null;
    const update = (patch: Partial<UpdateState>) => { state = {...state,...patch,revision:state.revision + 1}; listeners.forEach(listener => listener(structuredClone(state))); };
    const agent = connected ? {
      getState: async () => ({
        connected: true, runtimeInstanceId: 'rt-1', lastSequence: 1, sessions: {}, activeSessionId: null,
        catalog: [], collections: { revision: 1, collections: [] }, preferences: null,
        account: { state: 'valid', account: { id: 'acc-1', displayName: 'Alex', verifiedEmail: 'alex@axiom.stream', linkedMethods: ['passkey'] } },
        billing: null, diagnostic: '', error: null,
      }),
      onState: () => () => {},
      desktopBootstrap: async () => ({ newThreadSettings: { model: 'auto', thinkingLevel: 'medium' } }),
      listModels: async () => ({
        models: [{
          id: 'near:gpt-oss-120b', label: 'GPT-OSS 120B', shortLabel: 'GPT-OSS 120B',
          providerId: 'near', providerLabel: 'NEAR', upstreamModel: 'gpt-oss-120b',
          thinkingLevels: ['low', 'medium', 'high'],
          inputPriceMicrousdPerMillionTokens: null, outputPriceMicrousdPerMillionTokens: null,
          contextWindowTokens: 128000, supportsImages: true, fileMimeTypes: ['text/plain'],
          autoCompactThresholdTokens: null, tags: [],
        }],
        unavailableModels: [],
      }),
      prewarmSecurity: async () => ({ status: { state: 'unverified' }, evidence: null }),
      localPayload: async () => ({ value: null, omittedMedia: 0 }),
      accountStatus: async () => ({}),
    } : {
      getState: async () => ({ connected:false, runtimeInstanceId:null, sessions:{},activeSessionId:null,
        catalog:[],collections:{revision:0,collections:[]},preferences:null,account:null,billing:null,diagnostic:'',error:null }),
      onState:() => () => {},
    };
    Object.assign(window, {
      __updatesTest: {
        update, installs: () => installs, cancellations: () => cancellations, checks: () => checks, autoUpdateCalls: () => [...autoUpdateCalls],
        finish: (failed = false) => {
          update(failed ? {status:'error',error:'Couldn’t download and verify the update. Try again.',download:null}
            : {status:'waiting',download:{...state.download!,received:state.download!.total}});
          finish?.(structuredClone(state)); finish = null;
        },
      },
      axiomDesktop: {
        platform:'linux', setTheme:() => {},
        systemLanguages: [language],
        astreaBanner: { claim: async () => false },
        onBeforeLocalStateChange: () => () => {},
        isFullScreen:async () => false,onFullScreenChange:() => () => {},
        isMaximized:async () => false,onMaximizedChange:() => () => {},
        isFocused:async () => true,onActiveChange:() => () => {},
        proxy: {
          getState: async () => ({ status: 'stopped', port: null, url: null, error: null, accountId: null, runtimeId: null }),
          onState: () => () => {},
        },
        agent,
        updates: {
          getState:async () => structuredClone(state),
          onStateChange:(listener: (state: UpdateState) => void) => { listeners.add(listener); return () => listeners.delete(listener); },
          check:async () => { checks++; update({status:'current',error:null,checkedAt:Date.now()}); return structuredClone(state); },
          onBeforeRestart:() => () => {},
          ready:async () => structuredClone(state),
          continue:async () => { update({firstLaunch:false,status:'idle',download:null,error:null}); finish?.(structuredClone(state)); finish=null; return structuredClone(state); },
          setAutoUpdate:async (enabled: boolean) => {
            autoUpdateCalls.push(enabled);
            update({autoUpdate:enabled});
            return structuredClone(state);
          },
          install:() => {
            installs++;
            if (state.status === 'ready') {
              update({status:'waiting',error:null,download:null});
              return new Promise<UpdateState>(resolve => { finish = resolve; });
            }
            const file = state.release!.downloads.find(file => file.platform === state.platform && file.arch === state.arch && file.format === state.format)!;
            update({status:'downloading',error:null,download:{name:file.name,received:0,total:file.bytes}});
            return new Promise<UpdateState>(resolve => { finish = resolve; });
          },
          cancel:async () => {
            cancellations++;
            const nextStatus = state.status === 'waiting' && state.autoUpdate ? 'ready' : 'available';
            update({status:nextStatus,download:null});
            finish?.(structuredClone(state)); finish=null;
            return structuredClone(state);
          },
        },
      },
    });
  }, {theme, initial:{revision:1,status:'available',autoUpdate:false,currentVersion:'0.1.0',platform:'linux',arch:'x64',format:'AppImage',packaged:true,release,checkedAt:Date.now(),error:null,download:null,...overrides} as UpdateState, connected: Boolean(options.connected), language: options.language ?? 'en-US'});
  await page.goto(origin);
  try { await (overrides.firstLaunch ? page.getByRole('region',{name:'First launch update'}) : page.getByRole('button',{name:/(?:View updates|Restart to update)$/})).waitFor(); }
  catch (error) { console.error(errors,await page.locator('body').innerText()); await page.close(); throw error; }
  return {page,errors};
}
const settings = (page: Page) => page.getByRole('region',{name:'Settings',exact:true});
const capture = async (page: Page, name: string) => {
  if (!captures) return;
  await page.evaluate(() => Promise.all(document.getAnimations().filter(animation => Number.isFinite(animation.effect?.getComputedTiming().iterations)).map(animation => animation.finished.catch(() => {}))));
  await page.screenshot({path:`${captures}/${name}.png`});
};

for (const theme of ['light','dark']) test(`Update and restart preserves visible progress and supports waiting/cancellation (${theme})`, async () => {
  const {page,errors} = await open(theme);
  try {
    const notice = page.getByRole('button',{name:/View updates$/}); await notice.click();
    assert.equal(await settings(page).getByRole('tab',{name:'Updates',exact:true}).getAttribute('aria-selected'),'true');
    assert.match(await settings(page).innerText(),/Installed version: 0.1.0/);
    await capture(page,`${theme}-available`);
    await page.getByRole('button',{name:'Update and restart',exact:true}).click();
    await page.getByRole('progressbar',{name:'Update download'}).waitFor();
    assert.equal(await page.evaluate(() => (window as any).__updatesTest.installs()),1);
    await page.evaluate(() => (window as any).__updatesTest.update({download:{name:'Axiom.AppImage',received:50,total:100}}));
    await page.waitForFunction(() => document.querySelector('[role="progressbar"][aria-label="Update download"]')?.getAttribute('aria-valuenow') === '50');
    await page.keyboard.press('Escape'); await settings(page).waitFor({state:'detached'});
    await notice.click(); assert.equal(await page.getByRole('progressbar',{name:'Update download',exact:true}).getAttribute('aria-valuenow'),'50');
    await capture(page,`${theme}-downloading`);
    await page.evaluate(() => (window as any).__updatesTest.finish());
    await page.getByText('Ready to restart',{exact:true}).waitFor();
    assert.match(await settings(page).innerText(),/Finish active chats and stop the local proxy/);
    await page.getByRole('button',{name:'Cancel',exact:true}).click();
    await page.getByRole('button',{name:'Update and restart',exact:true}).waitFor();
    assert.equal(await page.evaluate(() => (window as any).__updatesTest.cancellations()),1);
    assert.deepEqual(errors,[]);
  } finally {await page.close();}
});
test('Japanese update check explains DNS failure, keeps diagnostics expandable and recovers on retry', async () => {
  const {page, errors} = await open('light', {platform:'win', format:'exe', autoUpdate:true}, {language:'ja-JP'});
  try {
    await page.getByRole('button', {name:/View updates$/}).click();
    await page.getByRole('button', {name:'アップデートを確認', exact:true}).waitFor();
    await page.evaluate(() => window.__updatesTest.update({
      status:'error', currentVersion:'0.2.1', release:null, checkedAt:null,
      error: {kind:'feeds-unavailable', dns:true, details:'ai.astrea.systems: HTTP 503 Service Unavailable\naxiom.stream: dns error: Query Refused'},
    }));
    await page.getByText('アップデートを確認できませんでした', {exact:true}).waitFor();
    assert.match(await page.getByRole('alert').innerText(), /DNS .*ネットワーク/);
    assert.equal(await page.getByText(/Query Refused/).isVisible(), false);
    assert.equal(await page.getByRole('button', {name:'アップデートして再起動'}).count(), 0);
    await capture(page, 'ja-dns');
    await page.getByText('技術的な詳細', {exact:true}).click();
    await page.getByText(/ai\.astrea\.systems: HTTP 503.*axiom\.stream: dns error: Query Refused/s).waitFor();
    await page.getByRole('button', {name:'アップデートを確認', exact:true}).click();
    await page.getByText('最新バージョンを使用しています', {exact:true}).waitFor();
    assert.equal(await page.getByRole('alert').count(), 0);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});
test('failure remains visible and offers a retry, while missing installers cannot be applied',async()=>{
  const {page,errors}=await open('light',{status:'error',error:'Update checksum mismatch'});
  try {
    await page.getByRole('button',{name:/View updates$/}).click();
    assert.equal(await page.getByRole('alert').innerText(),'Update checksum mismatch');
    assert.equal(await page.getByRole('button',{name:'Update and restart',exact:true}).isEnabled(),true);
    await page.evaluate(()=>(window as any).__updatesTest.update({release:{...(window as any).__unused,version:'0.2.0',downloads:[]}}));
    await page.getByText('A matching installer has not been published yet.').waitFor();
    assert.equal(await page.getByRole('button',{name:'Update and restart',exact:true}).isDisabled(),true);
    assert.deepEqual(errors,[]);
  }finally{await page.close();}
});


test('fresh Windows startup shows progress, retry and continue before sign-in', async () => {
  const {page,errors} = await open('dark',{firstLaunch:true,platform:'win',arch:'x64',format:'exe',status:'checking'});
  try {
    const startup=page.getByRole('region',{name:'First launch update'});
    await startup.getByText('Getting the latest AstreaAI…',{exact:true}).waitFor();
    assert.equal(await page.getByRole('button',{name:'New thread',exact:true}).count(),0);
    await page.evaluate(() => (window as any).__updatesTest.update({status:'downloading',download:{name:'Astrea.exe',received:50,total:100}}));
    await page.waitForFunction(() => document.querySelector('[role="progressbar"][aria-label="Update download"]')?.getAttribute('aria-valuenow') === '50');
    await page.evaluate(() => (window as any).__updatesTest.update({status:'error',error:'Offline',download:null}));
    await startup.getByRole('alert').getByText('Offline',{exact:true}).waitFor();
    await startup.getByRole('button',{name:'Retry update'}).click();
    await startup.getByRole('progressbar').waitFor();
    assert.equal(await page.evaluate(() => (window as any).__updatesTest.installs()),1);
    await startup.getByRole('button',{name:'Use installed version'}).click();
    await startup.waitFor({state:'detached'});
    assert.deepEqual(errors,[]);
  } finally { await page.close(); }
});

for (const theme of ['light', 'dark']) {
  test(`auto-update ready popup, dismiss/reopen flow, top-right Restart to update pill, and Settings toggle (${theme})`, async () => {
    const { page, errors } = await open(theme, { status: 'ready', autoUpdate: true }, { connected: true });
    try {
      const pill = page.getByRole('button', { name: 'Restart to update', exact: true });
      await pill.waitFor();
      const popup = page.locator('[data-update-ready-popup]');
      await popup.waitFor();
      await popup.getByText('AstreaAI updated to 0.2.0', { exact: true }).waitFor();
      await popup.getByText('Restart AstreaAI to use the new version.', { exact: true }).waitFor();
      await popup.getByRole('button', { name: 'Restart now', exact: true }).waitFor();
      await popup.getByRole('button', { name: 'Later', exact: true }).waitFor();
      await popup.getByRole('button', { name: 'Close update notification', exact: true }).waitFor();
      await capture(page, `${theme}-ready-popup`);

      // Dismissing with the close button hides the popup while keeping the top-right Restart to update pill.
      await popup.getByRole('button', { name: 'Close update notification', exact: true }).click();
      await popup.waitFor({ state: 'detached' });
      assert.equal(await pill.isVisible(), true);
      await capture(page, `${theme}-ready-dismissed`);

      // Clicking the top-right Restart to update pill brings back the popup; Later also dismisses it.
      await pill.click();
      await popup.waitFor();
      await popup.getByRole('button', { name: 'Later', exact: true }).click();
      await popup.waitFor({ state: 'detached' });

      // Clicking Restart now starts install/waiting, and Cancel returns cleanly to ready.
      await pill.click();
      await popup.getByRole('button', { name: 'Restart now', exact: true }).click();
      assert.equal(await page.evaluate(() => (window as any).__updatesTest.installs()), 1);
      await popup.getByText('Waiting to restart', { exact: true }).waitFor();
      await popup.getByRole('button', { name: 'Cancel', exact: true }).click();
      await popup.getByText('AstreaAI updated to 0.2.0', { exact: true }).waitFor();
      assert.equal(await page.evaluate(() => (window as any).__updatesTest.cancellations()), 1);

      // Open Settings -> Updates to inspect the ready state and Automatic updates switch.
      await page.getByRole('button', { name: 'Account menu', exact: true }).click();
      await page.getByRole('menuitem', { name: 'Settings', exact: true }).click();
      await settings(page).waitFor();
      await settings(page).getByRole('tab', { name: 'Updates', exact: true }).click();
      await settings(page).getByText('AstreaAI updated to 0.2.0', { exact: true }).waitFor();
      await settings(page).getByRole('button', { name: 'Restart to update', exact: true }).waitFor();
      const autoSwitch = settings(page).getByRole('switch', { name: 'Automatic updates', exact: true });
      assert.equal(await autoSwitch.getAttribute('aria-checked'), 'true');
      await capture(page, `${theme}-settings-updates-ready`);

      await autoSwitch.click();
      assert.equal(await autoSwitch.getAttribute('aria-checked'), 'false');
      await autoSwitch.click();
      assert.equal(await autoSwitch.getAttribute('aria-checked'), 'true');
      assert.deepEqual(await page.evaluate(() => (window as any).__updatesTest.autoUpdateCalls()), [false, true]);
      assert.deepEqual(errors, []);
    } finally {
      await page.close();
    }
  });
}

test('Desktop previews the exact installed version and platform sent with a report', async () => {
  const { page, errors } = await open('light', { currentVersion: '0.1.37' }, { connected: true });
  const calls: unknown[] = [];
  const report = 'The update notice reappears after dismissal.';
  try {
    await page.exposeFunction('sendTestReport', (payload: unknown, accountId: string) => {
      calls.push({ payload, accountId });
      return calls.length === 1
        ? { ok: false, code: 'rate_limited', retryAfterSeconds: 120 }
        : { ok: true, status: 'queued', id: 'test-report' };
    });
    await page.evaluate(() => {
      if (!window.axiomDesktop || !('sendTestReport' in window)) throw new Error('Missing test bridge');
      Object.assign(window.axiomDesktop.agent, { submitFeedback: window.sendTestReport });
    });
    const menu = page.getByRole('button', { name: 'Account menu' });
    const openReport = async () => {
      await menu.click();
      await page.getByRole('menuitem', { name: 'Report a problem' }).click();
    };
    await openReport();
    const dialog = page.getByRole('dialog', { name: 'Report a problem' });
    assert.doesNotMatch(await dialog.innerText(), /Linear/i);
    const consent = dialog.getByRole('checkbox');
    const send = dialog.getByRole('button', { name: 'Send report' });
    assert.equal(await consent.isChecked(), false);
    assert.equal(await send.isDisabled(), true);
    await dialog.locator('textarea').fill(report);
    await consent.check();
    const diagnostics = { appVersion: '0.1.37', os: 'linux', arch: 'x64', locale: 'en' };
    for (const value of Object.values(diagnostics)) await dialog.getByText(value, { exact: true }).waitFor();
    await capture(page, 'feedback-diagnostics');
    await send.click();
    await dialog.getByRole('alert').getByText(/try again in 2m/i).waitFor();
    assert.deepEqual(calls, [{
      accountId: 'acc-1',
      payload: { category: 'bug', description: report, includeDiagnostics: true, diagnostics },
    }]);
    await consent.uncheck();
    await send.click();
    await page.getByText('Report received', { exact: true }).waitFor();
    assert.deepEqual(calls[1], {
      accountId: 'acc-1',
      payload: { category: 'bug', description: report, includeDiagnostics: false },
    });
    await page.keyboard.press('Escape');
    await dialog.waitFor({ state: 'detached' });
    await openReport();
    assert.equal(await consent.isChecked(), false);
    assert.equal(await dialog.locator('textarea').inputValue(), '');
    assert.deepEqual(errors, []);
  } finally {
    await page.close();
  }
});
