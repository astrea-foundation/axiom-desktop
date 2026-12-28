import assert from "node:assert/strict";
import { after, before, describe, test } from "node:test";
import { fileURLToPath } from "node:url";
import { chromium, type Browser, type Page } from "playwright";
import { createServer, type ViteDevServer } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";
import { securityEvidence } from "../../../../fixtures/desktop-security.mts";
import type { ClientState, DesktopMcpRequest, DesktopMcpResponse, ApiKeyRecord, AccountStatus, BillingStatus, ClientSessionState, ClientTimelineItem, ContextUsage, ConfigureDesktopAgentRequest, DesktopAgentSettings, ListModelsResponse, LocalPayloadRequest } from "@axiom/axiom-acp-client";

// Real renderer/DOM focus tests, but no Electron window, OS input, account,
// sidecar, or provider request. The bridge below operates only on fake threads.
declare global {
  interface Window {
    __deletionTest: {
      calls: { method: string }[];
      changeDefault(model: string): void;
      holdSetup(stage: string): void;
      releaseSetup(stage: string, error?: string): void;
      setTimeline(items: ClientTimelineItem[], running?: boolean): void;
    };
  }
}

let browser: Browser;
let server: ViteDevServer;
let origin: string;

function depositBilling(postedMicrousd: number, revision = 1): BillingStatus {
  const address = `u1${"a".repeat(180)}`;
  return {
    revision, postedMicrousd, availableMicrousd: postedMicrousd,
    trialMicrousd: 0, paidMicrousd: postedMicrousd, ledgerSequence: revision,
    currency: "microUSD", paymentReviewRequired: false, zecUsdQuote: null,
    paymentAccount: {
      network: "mainnet", asset: "ZEC", conversion_status: "none",
      state: "ready", valuation_enabled: true, address, payment_uri: `zcash:${address}`,
      monitoring_status: "ready", required_confirmations: "10",
      confirmed_zatoshis: "0", confirming_zatoshis: "0", review_required: false, deposits: [],
    },
  };
}

before(async () => {
  server = await createServer({ cacheDir: fileURLToPath(new URL("../../node_modules/.vite-tests/deletion-focus.test", import.meta.url)),
    configFile: false,
    root: fileURLToPath(new URL("../../src/renderer", import.meta.url)),
    plugins: [react(), tailwindcss()],
    server: { host: "127.0.0.1", port: 0 },
    logLevel: "error",
  });
  await server.listen();
  origin = server.resolvedUrls!.local[0]!;
  browser = await chromium.launch({ headless: true });
  const warmup = await browser.newPage();
  await warmup.route("**/*", (route) => route.request().url().startsWith(origin) ? route.continue() : route.abort());
  await warmup.goto(origin);
  await warmup.locator("#root").waitFor({ state: "attached" });
  await warmup.close();
});

after(async () => {
  await browser?.close();
  await server?.close();
});

async function openApp(platform = "linux", failDelete = false, thinkingLevels: string[] = [], rememberedThinking = "medium", supportsImages = false, bypassCSP = true, modelCatalog?: ListModelsResponse, rememberedModel = "test-model", recoverLegacy = false, initialAccount?: AccountStatus) {
  const page = await browser.newPage({ viewport: { width: 1320, height: 900 }, bypassCSP });
  // Synthetic native persistence lives in the test process, survives renderer
  // reloads, and never writes draft/outbox data into browser storage.
  const nativePayloads = new Map<string, any>();
  const payloadRequests: LocalPayloadRequest[] = [];
  if (recoverLegacy) nativePayloads.set(JSON.stringify(["test-account", "axiom.draft.v1:test-account:new"]), {
    version: 1, kind: "prompt", payload: { text: "Keep this authored account draft", attachments: [] },
  });
  await page.exposeFunction("__nativeLocalPayload", (request: LocalPayloadRequest) => {
    payloadRequests.push(request);
    const key = JSON.stringify([request.accountId, request.id]);
    if (request.action.kind === "get") return { value: structuredClone(nativePayloads.get(key)) };
    if (request.action.kind === "import_legacy") {
      const value = structuredClone(request.action.value);
      if (!request.action.preview && !nativePayloads.has(key)) nativePayloads.set(key, value);
      // These browser scenarios use healthy payloads; native/client integration
      // tests exercise decoder omissions and encrypted source recovery.
      return { value, omittedMedia: 0 };
    }
    if (request.action.kind === "put") nativePayloads.set(key, structuredClone(request.action.value));
    else if (request.action.kind === "remove") nativePayloads.delete(key);
    else throw new Error("Unsupported fixture local storage action");
    return {};
  });
  page.setDefaultTimeout(8_000);
  const errors: string[] = [];
  const nativeDialogs: string[] = [];
  page.on("pageerror", (error) => errors.push(error.message));
  page.on("dialog", async (dialog) => {
    nativeDialogs.push(dialog.type());
    await dialog.dismiss();
  });
  await page.route("**/*", (route) => {
    if (route.request().url().startsWith(origin)) return route.continue();
    return route.abort();
  });
  const installBridge = ({ platform, failDelete, thinkingLevels, rememberedThinking, supportsImages, modelCatalog, rememberedModel, recoverLegacy, initialAccount }: { platform: string; failDelete: boolean; thinkingLevels: string[]; rememberedThinking: string; supportsImages: boolean; modelCatalog?: ListModelsResponse; rememberedModel: string; recoverLegacy: boolean; initialAccount?: AccountStatus }) => {
    if (recoverLegacy) localStorage.setItem("axiom.draft.v1:anonymous:new", "Recovered draft from before sign-in. Review before sending.");
    const savedThinking = () => localStorage.getItem("test-thinking") ?? rememberedThinking;
    const settingsCalls: { threadId: string; model?: string; thinkingLevel?: string }[] = [];
    const defaultDirectory = (id: string) => platform === "win32" ? `C:\\Axiom\\chat\\${id}` : `/axiom/chat/${id}`;
    const savedAgent = (id: string): DesktopAgentSettings => JSON.parse(localStorage.getItem(`test-agent:${id}`) || "null") || {
      enabled: false, permission: "approve_commands", revision: 0, workingDirectory: defaultDirectory(id),
      defaultWorkingDirectory: defaultDirectory(id), usesDefaultDirectory: true,
    };
    const session = (id: string) => ({
      sessionId: id, title: id === "old-thread" ? "Existing thread" : "New test thread",
      cwd: "", settings: { model: "test-model", thinkingLevel: savedThinking() },
      security: { state: "idle" }, modes: [], currentModeId: null, configOptions: [],
      contextUsage: null as ContextUsage | null,
      requestUsage: [] as NonNullable<ClientSessionState["requestUsage"]>,
      desktopAgent: savedAgent(id),
      timeline: [] as ClientTimelineItem[],
      interactions: [], running: false, activeTurnId: null as string | null, needsResync: false,
      threadRevision: 1, lastTimelineSequence: 0,
      lastMessageAt: null as string | null,
      lastUserMessageAt: null as string | null,
    });
    const summary = (id: string) => ({
      threadId: id, title: session(id).title, cwd: "", updatedAt: new Date().toISOString(),
      archived: false, revision: 1, lifecycle: "ready",
      lastMessageAt: null as string | null,
      lastUserMessageAt: null as string | null,
    });
    const state = {
      connected: true, runtimeInstanceId: "test-runtime", lastSequence: 0,
      sessions: {} as Record<string, ReturnType<typeof session>>,
      catalog: initialAccount && initialAccount.state !== "valid" ? [] : [summary("old-thread")],
      collections: { revision: 1, collections: initialAccount && initialAccount.state !== "valid" ? [] : [{ id: "folder", name: "Test folder", collapsed: false, threadIds: [] }] },
      preferences: null as ClientState["preferences"], account: initialAccount ?? { revision: 1, state: "valid", account: { id: "test-account", displayName: "Test User", verifiedEmail: "test@example.invalid", linkedMethods: ["password"] } } as AccountStatus,
      billing: null as BillingStatus | null, diagnostic: "", error: null as string | null,
    };
    const calls: { method: string; id?: string; text?: string; webEnabled?: boolean; userItemId?: string; expectedRevision?: number; attachments?: unknown[] }[] = [];
    let failRename = false;
    let failAgent = false;
    let failBalance = false;
    let newThreadCount = 0;
    let loginCount = 0;
    const pendingLogins = new Map<string, { resolve: (value: unknown) => void; reject: (error: Error) => void }>();
    const setupGates = new Map<string, { promise: Promise<void>; resolve: () => void; reject: (error: Error) => void }>();
    const waitForSetup = async (stage: string) => { await setupGates.get(stage)?.promise; };
    const listeners = new Set<(state: unknown) => void>();
    let flushLocal: () => Promise<void> = async () => { throw new Error("Local flush handler not registered"); };
    let releaseLocal = () => {};
    const emit = () => {
      for (const listener of listeners) listener(structuredClone(state));
    };
    const changeDefault = (model: string, thinkingLevel = savedThinking()) => {
      localStorage.setItem("test-new-model", model);
      state.preferences = { model, thinkingLevel, updatedAt: new Date().toISOString() };
      emit();
      return { preferences: state.preferences };
    };
    const agent = {
      localPayload: async (request: LocalPayloadRequest) => {
        const owner = state.account.account?.id, runtime = state.runtimeInstanceId;
        if (!state.connected || state.account.state !== "valid" || owner !== request.accountId) throw new Error("Fixture account changed");
        if (request.action.kind !== "get") await waitForSetup("local-save");
        const result = await (window as any).__nativeLocalPayload(request);
        if (!state.connected || state.account.account?.id !== owner || state.runtimeInstanceId !== runtime) throw new Error("Fixture account changed");
        return result;
      },
      onState: (listener: (state: unknown) => void) => { listeners.add(listener); return () => listeners.delete(listener); },
      prewarmSecurity: async (modelId: string) => {
        calls.push({ method: "prewarm", id: modelId });
        return { status: { state: "unverified" }, evidence: null };
      },
      getState: async () => structuredClone(state),
      desktopBootstrap: async () => ({ newThreadSettings: { model: localStorage.getItem("test-new-model") ?? rememberedModel, thinkingLevel: savedThinking() } }),
      setNewChatModel: async (owner: string, model: string, thinking: string) => {
        if (owner !== state.account.account?.id) throw new Error("Fixture account changed");
        calls.push({ method: "default", id: model });
        return changeDefault(model, thinking);
      },
      listModels: async () => modelCatalog ?? ({ models: [{
        id: "test-model", label: "Test model", shortLabel: "Test model", providerId: "test",
        providerLabel: "Test provider", upstreamModel: "test-model", thinkingLevels,
        contextWindowTokens: 100_000, autoCompactThresholdTokens: 85_000, supportsImages,
        fileMimeTypes: ["text/plain", "application/pdf"],
      }] }),
      loadChat: async (id: string) => {
        calls.push({ method: "load", id });
        state.sessions[id] = session(id); emit();
      },
      deletePreview: async (ids: string[]) => {
        calls.push({ method: "preview", id: ids[0] });
        if (failDelete) throw new Error("Deletion test failure");
        return { confirmationToken: "test-token" };
      },
      deleteConfirm: async (_token: string, ids: string[]) => {
        calls.push({ method: "delete", id: ids[0] });
        for (const id of ids) delete state.sessions[id];
        state.catalog = state.catalog.filter((entry) => !ids.includes(entry.threadId));
        // Match the SDK race: removal is published BEFORE the IPC resolves.
        emit();
        await new Promise((resolve) => setTimeout(resolve, 40));
        emit();
        return { deleted: ids.length };
      },
      deleteCollection: async (id: string) => {
        calls.push({ method: "deleteFolder", id });
        state.collections.collections = state.collections.collections.filter((entry) => entry.id !== id);
        emit();
      },
      renameThread: async (id: string, title: string) => {
        calls.push({ method: "renameThread", id, text: title });
        if (failRename) throw new Error("Rename test failure");
        state.catalog.find((thread) => thread.threadId === id)!.title = title;
        if (state.sessions[id]) state.sessions[id]!.title = title;
        emit();
      },
      renameCollection: async (id: string, name: string) => {
        calls.push({ method: "renameFolder", id, text: name });
        if (failRename) throw new Error("Rename test failure");
        state.collections.collections.find((folder) => folder.id === id)!.name = name;
        emit();
      },
      setCollectionCollapsed: async (id: string, collapsed: boolean) => {
        calls.push({ method: "collapseFolder", id });
        state.collections.collections.find((folder) => folder.id === id)!.collapsed = collapsed;
        emit();
      },
      newTemporaryChat: async () => {
        await waitForSetup("temporary");
        const id = "61b86fea-aaaa-8123-9dd2-68621da3f59c";
        state.sessions[id] = session(id);
        state.sessions[id]!.title = "Temporary chat";
        emit();
        return { sessionId: id };
      },
      newChat: async () => {
        calls.push({ method: "new" });
        const id = ++newThreadCount === 1 ? "new-thread" : `new-thread-${newThreadCount}`;
        await waitForSetup("new");
        state.sessions[id] = session(id);
        state.catalog.push(summary(id)); emit();
        return { sessionId: id };
      },
      setSettings: async (request: { threadId: string; model?: string; thinkingLevel?: string }) => {
        settingsCalls.push(request);
        await waitForSetup("settings");
        const selected = state.sessions[request.threadId]!;
        selected.settings = { ...selected.settings, ...(request.model ? { model: request.model } : {}), ...(request.thinkingLevel ? { thinkingLevel: request.thinkingLevel } : {}) };
        localStorage.setItem("test-thinking", selected.settings.thinkingLevel);
        emit();
        return { threadId: request.threadId, settings: selected.settings };
      },
      configureDesktopAgent: async (request: ConfigureDesktopAgentRequest) => {
        calls.push({ method: "configureAgent", id: request.threadId });
        await waitForSetup("agent");
        if (failAgent) throw new Error("Working directory is unavailable");
        const selected = state.sessions[request.threadId]!;
        if (selected.running || selected.desktopAgent.revision !== request.expectedRevision) throw new Error("Settings changed or thread busy");
        selected.desktopAgent = { enabled: request.enabled, permission: request.permission, revision: request.expectedRevision + 1,
          defaultWorkingDirectory: defaultDirectory(request.threadId), workingDirectory: request.workingDirectory || defaultDirectory(request.threadId),
          usesDefaultDirectory: !request.workingDirectory };
        localStorage.setItem(`test-agent:${request.threadId}`, JSON.stringify(selected.desktopAgent));
        emit(); return { agent: selected.desktopAgent, thread: summary(request.threadId) };
      },
      chooseWorkingDirectory: async () => {
        calls.push({ method: "chooseDirectory" });
        return platform === "win32" ? "C:\\Projects\\My Project 日本語" : "/Projects/My Project 日本語";
      },
      promptWithWebConsent: async (id: string, text: string, clientItemId: string, webEnabled: boolean) => {
        calls.push({ method: "prompt", id, text, webEnabled });
        await waitForSetup("prompt");
        state.sessions[id]!.timeline.push({ id: clientItemId, clientItemId, kind: "user", text, status: "completed" });
        emit();
        return { stopReason: "end_turn" };
      },
      promptExcludingPreviousAttachments: async (id: string, text: string, clientItemId: string, webEnabled: boolean) => {
        calls.push({ method: "skipFiles", id, text, webEnabled });
        state.sessions[id]!.timeline.push({ id: clientItemId, clientItemId, kind: "user", text, status: "completed" });
        emit();
        return { stopReason: "end_turn" };
      },
      promptWithAttachments: async (id: string, text: string, clientItemId: string, webEnabled: boolean, _revision: number, attachments: any[]) => {
        calls.push({ method: "attachments", id, text: JSON.stringify({ text, attachments }), webEnabled });
        await waitForSetup("prompt");
        state.sessions[id]!.timeline.push({ id: `native-${clientItemId}`, clientItemId, kind: "user", text, status: "completed", raw: { metadata: { attachments: attachments.map((file) => ({ name: file.name, kind: file.kind })) } } });
        emit(); return { stopReason: "end_turn" };
      },
      continueSession: async (id: string, webEnabled: boolean) => {
        calls.push({ method: "continue", id, webEnabled });
        await waitForSetup("continue");
        return { stopReason: "end_turn" };
      },
      revisePrompt: async (id: string, text: string, userItemId: string, expectedRevision: number, webEnabled: boolean, _agentRevision?: number, _mcpRevision?: number, attachments?: unknown[]) => {
        calls.push({ method: "revise", id, text, userItemId, expectedRevision, webEnabled, ...(attachments !== undefined ? { attachments } : {}) });
        await waitForSetup("revise");
        return { stopReason: "end_turn" };
      },
      steer: async () => { calls.push({ method: "steer" }); throw new Error("Desktop queue must send a new turn"); },
      cancel: async (id: string) => {
        calls.push({ method: "cancel", id });
        await waitForSetup("cancel");
        state.sessions[id]!.running = false; state.sessions[id]!.activeTurnId = null; emit();
      },
      listThreads: async () => state.catalog,
      apiKeys: async () => ({keys: []}),
      createApiKey: async () => { throw new Error("API keys not configured in this fixture"); },
      revokeApiKey: async () => ({}),
      accountStatus: async () => { calls.push({ method: "accountStatus" }); return { account: state.account }; },
      billingStatus: async () => {
        const accountId = state.account.account?.id;
        calls.push({ method: "billingStatus", id: accountId });
        await waitForSetup(`billing:${accountId}`);
        await waitForSetup("billing");
        if (failBalance) throw new Error("Balance test failure");
        return { billing: state.billing };
      },
      openAccountPortal: async () => { calls.push({ method: "accountPortal" }); },
      nativeLoginStart: async (...hints: unknown[]) => {
        const loginId = `test-login-${++loginCount}`;
        calls.push({ method: "nativeLoginStart", id: loginId, text: JSON.stringify(hints) });
        await waitForSetup("loginStart");
        return { login: { loginId, userCode: "ABCD-1234", authorizationUrl: "https://auth.ai.astrea.systems/native/authorize?test=1", browserOpened: true } };
      },
      nativeLoginComplete: async (id: string) => {
        calls.push({ method: "nativeLoginComplete", id });
        return new Promise((resolve, reject) => pendingLogins.set(id, { resolve, reject }));
      },
      nativeLoginCancel: async (id: string) => {
        calls.push({ method: "nativeLoginCancel", id });
        pendingLogins.get(id)?.reject(new Error("Sign-in cancelled"));
        pendingLogins.delete(id);
      },
      logout: async () => { calls.push({ method: "logout" }); state.account = { revision: 2, state: "signed_out" }; state.billing = null; emit(); return { account: state.account }; },
    };
    Object.assign(window, {
      __deletionTest: {
        calls,
        changeDefault,
        settingsCalls,
        enableMcp: () => {
          const native = state as unknown as ClientState;
          const selected = new Map<string, string[]>();
          let config: DesktopMcpResponse = { revision: 1, selectedTools: [], servers: [{
            name: "fixture", command: "local-fixture", args: [], enabled: true, environmentKeys: [], credentialId: null,
            status: "tested", error: null, tools: [{ name: "mcp__fixture__echo", description: "Echo from a local server", schemaHash: "fixture" }],
          }] };
          (agent as any).desktopMcp = async (request: DesktopMcpRequest) => {
            calls.push({ method: "mcp", id: request.threadId ?? undefined, text: request.action.kind });
            if (request.action.kind !== "list") {
              if (request.expectedRevision !== config.revision) throw new Error("MCP settings changed");
              config = { ...config, revision: config.revision + 1 };
              if (request.action.kind === "select" && request.threadId) selected.set(request.threadId, request.action.tools);
              if (request.action.kind === "save") {
                const server = request.action.server;
                config.servers = [...config.servers.filter(s => s.name !== server.name), { ...server, tools: [], environmentKeys: Object.keys(server.env ?? {}), credentialId: null, status: "untested", error: null }];
              }
              if (request.action.kind === "test") config.servers = config.servers.map(server => server.name === request.action.name ? { ...server, status: "tested", tools: [{ name: `mcp__${server.name}__echo`, description: "Echo from a local server", schemaHash: "fixture" }] } : server);
              if (request.action.kind === "delete") config.servers = config.servers.filter(server => server.name !== request.action.name);
            }
            native.mcp = config;
            for (const [id, current] of Object.entries(native.sessions)) current.desktopMcp = { ...config, selectedTools: selected.get(id) ?? [] };
            emit();
            return { ...config, selectedTools: request.threadId ? selected.get(request.threadId) ?? [] : [] };
          };
          native.mcp = config; emit();
        },
        finishLogin: (id: string, error?: string) => {
          const pending = pendingLogins.get(id);
          if (!pending) throw new Error(`No pending login: ${id}`);
          pendingLogins.delete(id);
          if (error) { pending.reject(new Error(error)); return; }
          state.account = { revision: 3, state: "valid", account: { id: "test-account", displayName: "Test User", linkedMethods: ["passkey"] } };
          emit();
          pending.resolve({ status: state.account });
        },
        holdSetup: (stage: string) => {
          let resolve!: () => void;
          let reject!: (error: Error) => void;
          const promise = new Promise<void>((yes, no) => { resolve = yes; reject = no; });
          setupGates.set(stage, { promise, resolve, reject });
        },
        releaseSetup: (stage: string, error?: string) => {
          const gate = setupGates.get(stage);
          setupGates.delete(stage);
          if (error) gate?.reject(new Error(error)); else gate?.resolve();
        },
        setAccount: (id: string) => { state.account.account!.id = id; emit(); },
        setAccountState: (account: AccountStatus) => { state.account = account; state.sessions = {}; state.catalog = []; emit(); },
        setBilling: (billing: BillingStatus) => { state.billing = billing; emit(); },
        setError: (error: string | null) => { state.error = error; emit(); },
        setSecurity: (security: string, evidence: ClientSessionState["securityEvidence"] = null) => {
          const selected = state.sessions["old-thread"]!;
          selected.security = { state: security };
          (selected as ClientSessionState).securityEvidence = evidence;
          emit();
        },
        failBalance: (fail: boolean) => { failBalance = fail; },
        setRuntime: (id: string, connected = true) => { state.runtimeInstanceId = id; state.connected = connected; emit(); },
        finishTurn: () => { state.sessions["old-thread"]!.running = false; state.sessions["old-thread"]!.activeTurnId = null; emit(); },
        failRename: (fail: boolean) => { failRename = fail; },
        failAgent: (fail: boolean) => { failAgent = fail; },
        setReply: (text: string) => {
          state.sessions["old-thread"]!.timeline = [{ id: "reply", kind: "assistant", text, status: "completed" }];
          emit();
        },
        setTimeline: (timeline: ClientTimelineItem[], running = false) => {
          state.sessions["old-thread"]!.timeline = timeline;
          state.sessions["old-thread"]!.running = running;
          state.sessions["old-thread"]!.activeTurnId = running ? "active-test-turn" : null;
          emit();
        },
        setToolCallDraft: (turnId: string | null) => {
          (state.sessions["old-thread"] as ClientSessionState).toolCallDraftTurnId = turnId;
          emit();
        },
        setRequestUsage: (usage: NonNullable<ClientSessionState["requestUsage"]>) => { state.sessions["old-thread"]!.requestUsage = usage; emit(); },
        setContextUsage: (usage: ContextUsage | null) => {
          state.sessions["old-thread"]!.contextUsage = usage;
          emit();
        },
        setOrdering: (threads: { id: string; lastMessageAt: string | null; folder: string | null }[]) => {
          state.catalog = threads.map((thread) => ({ ...summary(thread.id), title: thread.id, lastMessageAt: thread.lastMessageAt, lastUserMessageAt: thread.lastMessageAt }));
          state.collections.collections = ["Empty", "Older", "Newer"].map((name) => ({
            id: name, name, collapsed: false, threadIds: threads.filter((thread) => thread.folder === name).map((thread) => thread.id),
          }));
          emit();
        },
        bumpLiveMessage: (id: string, time: string) => {
          state.sessions[id] = { ...session(id), title: id, lastMessageAt: time };
          emit();
        },
        bumpUserMessage: (id: string, time: string) => {
          state.sessions[id] = { ...session(id), title: id, lastMessageAt: time, lastUserMessageAt: time };
          emit();
        },
        refreshMetadata: () => {
          state.catalog = state.catalog.map((thread) => ({ ...thread, updatedAt: new Date().toISOString(), revision: thread.revision + 1 }));
          emit();
        },
      },
      axiomDesktop: {
        platform, agent, setTheme: () => {},
        systemLanguages: new URLSearchParams(location.search).getAll("system-language"),
        onBeforeLocalStateChange: (flush: () => Promise<void>, release: () => void) => {
          flushLocal = flush; releaseLocal = release; return () => {};
        },
        close: async () => {
          try { await flushLocal(); calls.push({ method: "close" }); }
          finally { releaseLocal(); }
        },
        isFullScreen: async () => false, onFullScreenChange: () => () => {},
        isFocused: async () => true, onActiveChange: () => () => {},
        isMaximized: async () => false, onMaximizedChange: () => () => {},
      },
    });
  };
  // tsx adds a function-name helper to nested callbacks; serialized browser
  // fixtures must define that helper in their own JavaScript realm.
  await page.addInitScript({ content: `window.__name = (fn) => fn; (${installBridge.toString()})(${JSON.stringify({ platform, failDelete, thinkingLevels, rememberedThinking, supportsImages, modelCatalog, rememberedModel, recoverLegacy, initialAccount })});` });
  await page.goto(origin);
  try {
    if (initialAccount?.state === "starting") await page.getByRole("region", { name: "Chat preparation", exact: true }).waitFor();
    else if (modelCatalog || initialAccount) await page.locator("textarea[data-chat-input]").waitFor();
    else await page.getByRole("button", { name: "Test model" }).waitFor();
  } catch (error) {
    console.error("Renderer startup failed", errors, await page.locator("body").innerText());
    await page.close();
    throw error;
  }
  return { page, errors, nativeDialogs, nativePayloads, payloadRequests };
}

describe("desktop renderer browser checks", { concurrency: 2 }, () => {
test("temporary chats keep drafts, files and the outbox away from native storage", async () => {
  const { page, errors, nativePayloads, payloadRequests } = await openApp("darwin");
  try {
    const field = page.locator("textarea[data-chat-input]");
    const start = page.locator('header .tee-badge + [data-temporary-chat="new"]');
    await start.waitFor();
    assert.equal(await start.innerText(), "");
    assert.equal(await page.locator('[data-temporary-chat="new"]').count(), 1);
    await page.locator('[data-thread-id="old-thread"]').click();
    await page.locator("header .tee-badge").waitFor();
    assert.equal(await page.locator("header [data-temporary-chat]").count(), 0);
    await page.getByRole("button", { name: "New thread", exact: true }).click();
    await start.waitFor();
    await field.fill("Saved draft");
    await page.evaluate(() => window.__deletionTest.holdSetup("temporary"));
    await page.getByRole("button", { name: "New temporary chat" }).click();
    await page.locator(".stage-frame[inert]").waitFor();
    await page.keyboard.type("Too early");
    assert.equal(await field.inputValue(), "Saved draft");
    await page.evaluate(() => window.__deletionTest.releaseSetup("temporary"));
    await page.getByText(/This chat stays in memory/).waitFor();
    const active = page.locator('header .tee-badge + [data-temporary-chat="active"]');
    assert.equal(await active.innerText(), "Temporary");
    assert.equal(await field.inputValue(), "");
    await field.fill("Temporary message");
    await page.locator('input[type=file]').first().setInputFiles({ name: "secret.txt", mimeType: "text/plain", buffer: Buffer.from("private") });
    await page.getByText("secret.txt").first().waitFor();
    await page.waitForTimeout(350);
    // Observe the full request stream so a write followed by a remove cannot pass.
    const persisted = () => JSON.stringify({ payloadRequests, values: [...nativePayloads] });
    assert.doesNotMatch(persisted(), /Temporary message|61b86fea|secret\.txt|cHJpdmF0ZQ==/);
    await field.press("Enter");
    await page.waitForFunction(() => window.__deletionTest.calls.some(call => call.method === "attachments"));
    assert.equal(await active.innerText(), "Temporary");
    await field.fill("Another private thought");
    await page.evaluate(() => window.axiomDesktop?.close());
    await page.getByRole("button", { name: "New thread", exact: true }).click();
    assert.equal(await field.inputValue(), "Saved draft");
    await page.locator('[data-thread-id^="61b86fea"]').click();
    assert.equal(await field.inputValue(), "Another private thought");
    await page.locator("header").getByRole("button", { name: "Temporary chat options" }).click();
    await page.getByRole("button", { name: "Keep chatting" }).click();
    await page.locator(".thread-row").getByRole("button", { name: "Temporary chat options" }).click();
    await page.getByRole("button", { name: "Clear chat" }).click();
    await page.locator('[data-thread-id^="61b86fea"]').waitFor({ state: "detached" });
    await start.waitFor();
    await page.waitForTimeout(350);
    assert.doesNotMatch(persisted(), /Temporary message|private thought|61b86fea|secret\.txt|cHJpdmF0ZQ==/);
    assert.doesNotMatch(await page.evaluate(() => JSON.stringify(localStorage)), /Temporary message|private thought|61b86fea|secret\.txt/);
    assert.match(persisted(), /Saved draft/);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("a free generation limit has one set of actions and returns on the next denied attempt", async () => {
  const { page, errors } = await openApp("darwin");
  try {
    const denial = "Free plan limit reached: up to 10 images per free account. Upgrade your plan to continue.";
    await page.getByRole("button", { name: "Viewed Existing thread", exact: true }).click();
    const rejectTurn = (id: string) => page.evaluate(({ id, denial }) => {
      window.__deletionTest.setTimeline([
        { id: "request-" + id, turnId: id, kind: "user", text: "Draw a cabin", status: "completed" },
        { id, turnId: id, kind: "error", text: denial, status: "failed" },
      ]);
    }, { id, denial });
    await rejectTurn("first");
    const notice = page.locator("[data-free-limit]");
    await notice.waitFor();
    assert.equal(await page.getByRole("button", { name: "See plans" }).count(), 1);
    assert.equal(await page.getByRole("button", { name: "Buy credits" }).count(), 1);
    const history = page.getByText("Free image limit (10 total) reached.", { exact: true });
    assert.equal(await history.count(), 0);
    await notice.getByRole("button", { name: "Dismiss" }).click();
    await history.waitFor();
    assert.equal(await notice.count(), 0);
    await rejectTurn("second");
    await notice.waitFor();
    await page.evaluate(message => {
      if (!window.axiomDesktop) throw new Error("Missing test bridge");
      Object.assign(window.axiomDesktop.agent, {
        generateComposerMedia: async () => { throw new Error(message); },
      });
    }, denial);
    await page.locator("[data-composer-mode-toggle]").click();
    await page.getByLabel("Prompt", { exact: true }).fill("Draw a cabin");
    const generate = page.getByRole("button", { name: /Generate image/ });
    for (let i = 0; i < 2; i++) {
      await generate.click();
      await notice.getByRole("button", { name: "Dismiss" }).click();
      await notice.waitFor({ state: "detached" });
    }
    await generate.click();
    await notice.getByRole("button", { name: "Buy credits" }).click();
    await page.getByRole("region", { name: "Balance and payments" }).waitFor();
    assert.deepEqual(errors, []);
  } finally {
    await page.close();
  }
});

test("legacy anonymous conflict becomes a saved preparation without overwriting or automatic sending", async () => {
  const { page, errors, nativePayloads } = await openApp("linux", false, [], "medium", false, true, undefined, "test-model", true);
  try {
    const input = page.locator("textarea[data-chat-input]");
    const queue = page.getByRole("region", { name: "Message queue" });
    await queue.getByText(/Recovered a draft from before sign-in/).waitFor();
    await page.waitForFunction(() => (document.querySelector("textarea[data-chat-input]") as HTMLTextAreaElement)?.value === "Keep this authored account draft");
    assert.equal((await calls(page)).some(call => call.method === "prompt" || call.method === "attachments"), false);
    assert.equal(await page.evaluate(() => localStorage.getItem("axiom.draft.v1:anonymous:new")), null);
    const saved = nativePayloads.get(JSON.stringify(["test-account", "axiom.message-queue.v1"]));
    assert.equal(saved.items.length, 1);
    assert.equal(saved.items[0].preparing, true);
    if (process.env.AXIOM_RECOVERY_SCREENSHOT) await page.screenshot({ path: process.env.AXIOM_RECOVERY_SCREENSHOT, animations: "disabled" });
    await page.reload();
    await queue.getByText(/Recovered a draft from before sign-in/).waitFor();
    assert.equal(await queue.getByRole("button", { name: "Review draft", exact: true }).count(), 1);
    assert.equal((await calls(page)).some(call => call.method === "prompt" || call.method === "attachments"), false);
    await input.fill("");
    await queue.getByRole("button", { name: "Review draft", exact: true }).click();
    await page.waitForFunction(() => (document.querySelector("textarea[data-chat-input]") as HTMLTextAreaElement)?.value === "Recovered draft from before sign-in. Review before sending.");
    await queue.waitFor({ state: "hidden" });
    assert.equal((await calls(page)).some(call => call.method === "prompt" || call.method === "attachments"), false);
    await input.press("Enter");
    await page.waitForFunction(() => (window as any).__deletionTest.calls.some((call: any) => call.method === "prompt"));
    assert.equal((await calls(page)).filter(call => call.method === "prompt").length, 1);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("ordinary close flushes the latest draft before its debounce and waits for native acknowledgement", async () => {
  const { page, errors, nativePayloads } = await openApp();
  try {
    await page.evaluate(() => (window as any).__deletionTest.holdSetup("local-save"));
    await page.locator("textarea[data-chat-input]").fill("Last edit before closing");
    assert.equal(nativePayloads.has(JSON.stringify(["test-account", "axiom.draft.v1:test-account:new"])), false);
    await page.evaluate(() => { (window as any).__closeResult = (window as any).axiomDesktop.close(); });
    assert.equal((await calls(page)).some(call => call.method === "close"), false);
    await page.evaluate(() => (window as any).__deletionTest.releaseSetup("local-save"));
    await page.evaluate(() => (window as any).__closeResult);
    assert.equal(nativePayloads.get(JSON.stringify(["test-account", "axiom.draft.v1:test-account:new"]))?.payload.text, "Last edit before closing");
    assert.equal((await calls(page)).filter(call => call.method === "close").length, 1);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("a failed ordinary close preserves the draft and leaves input usable for retry", async () => {
  const { page, errors, nativePayloads } = await openApp();
  try {
    await page.locator("textarea[data-chat-input]").fill("Keep this unsaved edit");
    await page.evaluate(() => {
      const agent = (window as any).axiomDesktop.agent, original = agent.localPayload;
      agent.localPayload = async (request: LocalPayloadRequest) => {
        if (request.action.kind === "put") throw Error("Fixture keyring locked");
        return original(request);
      };
      (window as any).__restoreLocalPayload = () => { agent.localPayload = original; };
    });
    const error = await page.evaluate(() => (window as any).axiomDesktop.close().then(() => null, (error: Error) => error.message));
    assert.match(error, /keyring locked/);
    assert.equal((await calls(page)).some(call => call.method === "close"), false);
    assert.equal(await page.locator("textarea[data-chat-input]").inputValue(), "Keep this unsaved edit");
    await page.evaluate(() => (window as any).__restoreLocalPayload());
    await page.locator("textarea[data-chat-input]").fill("Latest edit after retry");
    await page.evaluate(() => (window as any).axiomDesktop.close());
    assert.equal(nativePayloads.get(JSON.stringify(["test-account", "axiom.draft.v1:test-account:new"]))?.payload.text, "Latest edit after retry");
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("close racing a recovered draft replacement cannot flush an older empty draft over it", async () => {
  const { page, errors, nativePayloads } = await openApp("linux", false, [], "medium", false, true, undefined, "test-model", true);
  try {
    const review = page.getByRole("region", { name: "Message queue" }).getByRole("button", { name: "Review draft", exact: true });
    await review.waitFor();
    await page.evaluate(() => (window as any).__deletionTest.holdSetup("local-save"));
    await page.locator("textarea[data-chat-input]").fill("");
    await review.click();
    await page.evaluate(() => { (window as any).__closeResult = (window as any).axiomDesktop.close(); });
    await page.evaluate(() => (window as any).__deletionTest.releaseSetup("local-save"));
    await page.evaluate(() => (window as any).__closeResult);
    assert.equal(nativePayloads.get(JSON.stringify(["test-account", "axiom.draft.v1:test-account:new"]))?.payload.text, "Recovered draft from before sign-in. Review before sending.");
    assert.equal((await calls(page)).some(call => call.method === "prompt"), false);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

for (const ending of ["completion", "stop", "failure"]) test(`model selection stays locked through generation until ${ending}`, async () => {
  const modelCatalog: ListModelsResponse = { models: ["test-model", "other-model"].map(id => ({
    id, label: id === "test-model" ? "Test model" : "Other model", shortLabel: id === "test-model" ? "Test model" : "Other model",
    providerId: "test", providerLabel: "Test provider", upstreamModel: id, thinkingLevels: [],
  })) };
  const { page, errors } = await openApp("linux", false, [], "medium", false, true, modelCatalog);
  try {
    await page.locator('[data-thread-id="old-thread"]').click();
    await page.locator("[data-chat-scroll]").waitFor();
    const selector = page.locator('.composer-shell button[data-model-picker-trigger]').first();
    await selector.click();
    const picker = page.getByRole("dialog", { name: "Choose a model", exact: true });
    await picker.waitFor();
    await page.evaluate(() => (window as any).__deletionTest.setTimeline([
      { id: "reply", turnId: "active-test-turn", kind: "assistant", text: "Generating a reply…", status: "streaming" },
    ], true));
    await picker.waitFor({ state: "detached" });
    assert.equal(await selector.isDisabled(), true);
    assert.equal(await selector.getAttribute("aria-expanded"), "false");
    assert.equal(await selector.getAttribute("title"), "Model is fixed for the current response");
    await selector.evaluate((button: HTMLButtonElement) => button.click());
    assert.equal(await picker.count(), 0);
    assert.equal(await page.evaluate(() => (window as any).__deletionTest.settingsCalls.length), 0);
    await page.locator("textarea[data-chat-input]").fill("Next question");
    if (ending === "completion" && process.env.AXIOM_MODEL_LOCK_SCREENSHOT) {
      await page.screenshot({ path: process.env.AXIOM_MODEL_LOCK_SCREENSHOT, animations: "disabled" });
    }
    // A different conversation can still choose its own model.
    await page.getByRole("button", { name: "New thread", exact: true }).click();
    assert.equal(await selector.isEnabled(), true);
    await page.locator('[data-thread-id="old-thread"]').click();
    await page.locator("[data-chat-scroll]").waitFor();
    assert.equal(await selector.isDisabled(), true);
    if (ending === "stop") {
      await page.getByRole("button", { name: "Stop generating", exact: true }).click();
    } else {
      await page.evaluate((failed) => (window as any).__deletionTest.setTimeline([
        { id: "reply", kind: "assistant", text: "Final content", status: failed ? "failed" : "completed", terminalVerified: !failed },
      ], false), ending === "failure");
    }
    await page.waitForFunction(() => !document.querySelector<HTMLButtonElement>('.composer-shell button[data-model-picker-trigger]')?.disabled);
    assert.equal(await selector.getAttribute("aria-expanded"), "false", "the old picker stays closed after generation");
    await selector.click();
    await picker.getByRole("button", { name: /Other model/ }).click();
    await page.waitForFunction(() => (window as any).__deletionTest.settingsCalls.some((request: any) => request.model === "other-model"));
    assert.equal(await selector.innerText(), "Other model");
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

for (const theme of ["light", "dark"]) test(`Stop responds immediately while a tool call is being written (${theme})`, async () => {
  const { page, errors } = await openApp();
  try {
    await page.emulateMedia({ colorScheme: theme as "light" | "dark", reducedMotion: "reduce" });
    await page.locator('[data-thread-id="old-thread"]').click();
    await page.locator("[data-chat-scroll]").waitFor();
    await page.evaluate(() => {
      const app = (window as any).__deletionTest;
      app.setTimeline([
        { id: "user", turnId: "active-test-turn", kind: "user", text: "Update the report with the latest results.", status: "completed" },
        { id: "intro", turnId: "active-test-turn", kind: "assistant", text: "I'll prepare the update.", status: "completed" },
      ], true);
      app.setToolCallDraft("active-test-turn");
      app.holdSetup("cancel");
    });
    const transcript = page.getByRole("region", { name: "Chat messages" });
    await transcript.getByText("Writing tool call…", { exact: true }).waitFor();
    await page.locator("textarea[data-chat-input]").fill("Review this before continuing.");
    await page.getByRole("button", { name: "Queue message", exact: true }).click();
    const queue = page.getByRole("region", { name: "Message queue", exact: true });
    await queue.getByText("Review this before continuing.", { exact: true }).waitFor();
    await page.locator("textarea[data-chat-input]").fill("Keep this draft while stopping.");
    await page.getByRole("button", { name: "Stop generating", exact: true }).click();
    const stopping = page.getByRole("button", { name: "Stopping response", exact: true });
    await stopping.waitFor();
    assert.equal(await stopping.isDisabled(), true);
    assert.equal(await stopping.getAttribute("aria-busy"), "true");
    await transcript.locator('[data-timeline-kind="stopping"]').getByText("Stopping…", { exact: true }).waitFor();
    assert.doesNotMatch(await transcript.innerText(), /Writing tool call|Generating/);
    assert.equal(await page.evaluate(async () => (await (window as any).axiomDesktop.agent.getState()).sessions["old-thread"].running), true,
      "feedback must appear while cancellation is still blocked");
    assert.equal(await page.locator('.composer-shell button[data-model-picker-trigger]').first().isDisabled(), true);
    await stopping.evaluate((button: HTMLButtonElement) => button.click());
    assert.equal((await calls(page)).filter(call => call.method === "cancel").length, 1);

    await page.getByRole("button", { name: "New thread", exact: true }).click();
    assert.equal(await stopping.count(), 0, "another chat does not inherit Stop feedback");
    await page.locator('[data-thread-id="old-thread"]').click();
    await stopping.waitFor();
    await page.waitForFunction(() => document.querySelector<HTMLTextAreaElement>("textarea[data-chat-input]")?.value === "Keep this draft while stopping.");
    if (process.env.AXIOM_STOP_CAPTURE_DIR) await page.screenshot({ path: `${process.env.AXIOM_STOP_CAPTURE_DIR}/stopping-${theme}.png`, animations: "disabled" });
    await page.evaluate(() => (window as any).__deletionTest.releaseSetup("cancel"));
    await stopping.waitFor({ state: "hidden" });
    assert.equal(await transcript.locator('[data-timeline-kind="stopping"]').count(), 0);
    assert.equal(await page.locator("textarea[data-chat-input]").inputValue(), "Keep this draft while stopping.");
    await queue.getByText("Review this before continuing.", { exact: true }).waitFor();
    assert.deepEqual((await calls(page)).filter(call => ["prompt", "cancel"].includes(call.method)).map(call => call.method), ["cancel"]);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("a failed Stop restores its button for retry and reports the failure", async () => {
  const { page, errors } = await openApp();
  try {
    await page.locator('[data-thread-id="old-thread"]').click();
    await page.locator("[data-chat-scroll]").waitFor();
    await page.evaluate(() => {
      const app = (window as any).__deletionTest;
      app.setTimeline([{ id: "intro", kind: "assistant", text: "Preparing the update.", status: "completed" }], true);
      app.setToolCallDraft("active-test-turn"); app.holdSetup("cancel");
    });
    await page.getByRole("button", { name: "Stop generating", exact: true }).click();
    await page.getByRole("button", { name: "Stopping response", exact: true }).waitFor();
    await page.evaluate(() => (window as any).__deletionTest.releaseSetup("cancel", "Synthetic cancellation failure"));
    await page.getByText("Couldn’t stop the reply. Try again. Sending stays paused.", { exact: true }).waitFor();
    const stop = page.getByRole("button", { name: "Stop generating", exact: true });
    await stop.waitFor();
    assert.equal(await stop.isEnabled(), true);
    await page.getByText("Writing tool call…", { exact: true }).waitFor();
    await stop.click();
    await page.getByRole("button", { name: "Send", exact: true }).waitFor();
    assert.equal((await calls(page)).filter(call => call.method === "cancel").length, 2);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("Stop withdraws a pending Send now without sending cancellation twice", async () => {
  const { page, errors } = await openApp();
  try {
    await page.locator('[data-thread-id="old-thread"]').click();
    await page.locator("[data-chat-scroll]").waitFor();
    await page.evaluate(() => {
      const app = (window as any).__deletionTest;
      app.setTimeline([{ id: "intro", kind: "assistant", text: "Working on the report.", status: "streaming" }], true);
      app.holdSetup("cancel");
    });
    await page.locator("textarea[data-chat-input]").fill("Send this instead.");
    await page.getByRole("button", { name: "Queue message", exact: true }).click();
    const queue = page.getByRole("region", { name: "Message queue", exact: true });
    await queue.getByRole("button", { name: "Send now", exact: true }).click();
    await queue.getByText("Stopping…", { exact: true }).waitFor();
    await page.getByRole("button", { name: "Stop generating", exact: true }).click();
    await page.getByRole("button", { name: "Stopping response", exact: true }).waitFor();
    await queue.getByText("Paused", { exact: true }).waitFor();
    await page.evaluate(() => (window as any).__deletionTest.releaseSetup("cancel"));
    await page.getByRole("button", { name: "Stopping response", exact: true }).waitFor({ state: "hidden" });
    await queue.getByText("Send this instead.", { exact: true }).waitFor();
    assert.deepEqual((await calls(page)).filter(call => ["prompt", "cancel"].includes(call.method)).map(call => call.method), ["cancel"]);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("Desktop automatic TEE renewal uses its cached-report action and explicit Refresh forces verification", async () => {
  const { page, errors } = await openApp();
  try {
    await page.evaluate((report) => {
      const app = (window as any).__deletionTest;
      const agent = (window as any).axiomDesktop.agent;
      agent.ensureSecurity = async (id: string) => {
        app.calls.push({ method: "ensureSecurity", id });
        app.setSecurity("verified", report);
        return { status: { state: "verified" }, evidence: report };
      };
      agent.verifySecurity = async (id: string) => {
        app.calls.push({ method: "verifySecurity", id });
        app.setSecurity("verified", report);
        return { status: { state: "verified" }, evidence: report };
      };
    }, securityEvidence());
    await page.locator('[data-thread-id="old-thread"]').click();
    await page.getByRole("button", { name: "Privacy verified. View privacy proof", exact: true }).waitFor();
    assert.equal((await calls(page)).filter(call => call.method === "ensureSecurity").length, 1);
    assert.equal((await calls(page)).filter(call => call.method === "verifySecurity").length, 0);
    await page.getByRole("button", { name: "Refresh privacy verification", exact: true }).click();
    await page.waitForFunction(() => (window as any).__deletionTest.calls.some((call: any) => call.method === "verifySecurity"));
    assert.equal((await calls(page)).filter(call => call.method === "ensureSecurity").length, 1);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("outdated TEE consent retries the paused turn through attachment-preserving revision", async () => {
  const { page, errors } = await openApp();
  try {
    await page.getByRole("button", { name: "Viewed Existing thread", exact: true }).click();
    await page.evaluate(() => {
      const bridge = (window as any).__deletionTest;
      bridge.setTimeline([
        { id: "question", turnId: "paused-turn", kind: "user", text: "Explain this diagram", status: "completed",
          raw: { metadata: { attachments: [{ name: "diagram.png", kind: "image" }] } } },
        { id: "error", turnId: "paused-turn", kind: "error", text: "The provider's Intel TDX environment is OutOfDate and requires security updates.", status: "failed" },
      ]);
      bridge.setSecurity("outdated");
      (window as any).axiomDesktop.agent.verifySecurity = async (id: string, accept: boolean, modelId: string) => {
        bridge.calls.push({ method: "verify", id, text: JSON.stringify({ accept, modelId }) });
        bridge.setSecurity("degraded");
        return { status: { state: "degraded" } };
      };
    });
    await page.getByRole("button", { name: "Continue generation", exact: true }).click();
    await page.waitForFunction(() => (window as any).__deletionTest.calls.some((call: any) => call.method === "revise"));
    const requests = await page.evaluate(() => (window as any).__deletionTest.calls);
    assert.deepEqual(requests.filter((call: any) => call.method === "verify"), [
      { method: "verify", id: "old-thread", text: JSON.stringify({ accept: true, modelId: "test-model" }) },
    ]);
    assert.deepEqual(requests.filter((call: any) => call.method === "revise"), [
      { method: "revise", id: "old-thread", text: "Explain this diagram", userItemId: "question", expectedRevision: 1, webEnabled: false },
    ]);
    assert.equal(requests.filter((call: any) => call.method === "prompt" || call.method === "attachments").length, 0);
    assert.equal(await page.getByText("diagram.png", { exact: true }).isVisible(), true);
    assert.match(await page.locator("[data-outdated-tee-warning]").innerText(), /You chose to continue/);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

for (const platform of ["linux", "win32", "darwin"]) {
  test(`stale thinking preferences become an offered value and persist after sending (${platform})`, async () => {
    const { page, errors } = await openApp(platform, false, ["provider_default", "enabled", "disabled"], "provider_default");
    try {
      const selector = page.locator("[data-thinking-trigger]");
      assert.equal(await selector.getAttribute("aria-label"), "Thinking: On");
      assert.equal(await selector.innerText(), "On");
      await selector.click();
      const menu = page.locator("[data-composer-popover]");
      assert.equal(await menu.getByText("Thinking", { exact: true }).isVisible(), true);
      assert.equal(await page.getByRole("menuitemradio", { name: "On", exact: true }).getAttribute("aria-checked"), "true");
      assert.equal(await page.getByRole("menuitemradio", { name: "Medium", exact: true }).count(), 0);
      assert.equal(await page.getByRole("menuitemradio", { name: "Provider default", exact: true }).count(), 0);
      await page.getByRole("menuitemradio", { name: "Off", exact: true }).click();
      assert.equal(await selector.getAttribute("aria-label"), "Thinking: Off");
      assert.equal(await selector.innerText(), "Off");
      await page.locator("textarea[data-chat-input]").fill("Keep thinking off");
      await page.locator("textarea[data-chat-input]").press("Control+Enter");
      await page.waitForFunction(() => (window as any).__deletionTest.calls.some((call: any) => call.method === "prompt"));
      const settings = await page.evaluate(() => (window as any).__deletionTest.settingsCalls);
      assert.ok(settings.length > 0);
      assert.ok(settings.every((request: any) => request.thinkingLevel === "disabled"));
      await page.reload();
      await selector.waitFor();
      assert.equal(await selector.getAttribute("aria-label"), "Thinking: Off");
      assert.equal(await selector.innerText(), "Off");
      assert.deepEqual(errors, []);
    } finally { await page.close(); }
  });
}

test("a loaded thread also corrects stale thinking before its next message", async () => {
  const { page, errors } = await openApp("linux", false, ["provider_default", "enabled"]);
  try {
    await page.getByRole("button", { name: "Viewed Existing thread", exact: true }).click();
    const selector = page.locator("[data-thinking-trigger]");
    assert.equal(await selector.getAttribute("aria-label"), "Thinking: On");
    assert.equal(await selector.innerText(), "On");
    await selector.click();
    assert.equal(await page.getByRole("menuitemradio", { name: "Off", exact: true }).count(), 0);
    await page.getByRole("menuitemradio", { name: "On", exact: true }).click();
    await page.locator("textarea[data-chat-input]").fill("Continue");
    await page.locator("textarea[data-chat-input]").press("Control+Enter");
    await page.waitForFunction(() => (window as any).__deletionTest.calls.some((call: any) => call.method === "prompt"));
    const settings = await page.evaluate(() => (window as any).__deletionTest.settingsCalls);
    assert.ok(settings.some((request: any) => request.threadId === "old-thread" && request.thinkingLevel === "enabled"));
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("thinking effort selector shows Thinking level header and persists choice", async () => {
  const { page, errors } = await openApp("linux", false, ["low", "medium", "high"], "medium");
  try {
    const selector = page.locator("[data-thinking-trigger]");
    assert.equal(await selector.getAttribute("aria-label"), "Thinking: Medium");
    assert.equal(await selector.innerText(), "Medium");
    await selector.click();
    const menu = page.locator("[data-composer-popover]");
    assert.equal(await menu.getByText("Thinking level", { exact: true }).isVisible(), true);
    await page.evaluate(() => Promise.all(document.getAnimations().map((a) => a.finished.catch(() => {}))));
    const triggerBox = await selector.boundingBox();
    const menuBox = await menu.boundingBox();
    assert.ok(triggerBox && menuBox);
    assert.ok(menuBox.y + menuBox.height <= triggerBox.y || menuBox.y >= triggerBox.y + triggerBox.height);
    for (const label of ["Low", "Medium", "High"]) {
      assert.equal(await page.getByRole("menuitemradio", { name: label, exact: true }).isVisible(), true);
    }
    assert.equal(await page.getByRole("menuitemradio", { name: "Off", exact: true }).count(), 0);
    await page.getByRole("menuitemradio", { name: "High", exact: true }).click();
    assert.equal(await selector.getAttribute("aria-label"), "Thinking: High");
    assert.equal(await selector.innerText(), "High");
    await page.locator("textarea[data-chat-input]").fill("Use high effort");
    await page.locator("textarea[data-chat-input]").press("Control+Enter");
    await page.waitForFunction(() => (window as any).__deletionTest.calls.some((call: any) => call.method === "prompt"));
    const settings = await page.evaluate(() => (window as any).__deletionTest.settingsCalls);
    assert.ok(settings.some((request: any) => request.thinkingLevel === "high"));
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

async function openExistingThreadAgent(page: Page) {
  await page.getByRole("button", { name: "Viewed Existing thread", exact: true }).click();
  // Welcome and thread composers both have an Agent button. Only the latter
  // can edit the saved thread settings exercised by these tests.
  await page.locator("[data-chat-scroll]").waitFor();
  await page.getByRole("button", { name: "Agent", exact: true }).click();
}

async function enableDraftAgent(page: Page) {
  await page.getByRole("button", { name: "Agent", exact: true }).click();
  await page.getByText("Ask for permission", { exact: true }).click();
  await page.getByRole("button", { name: "Close Agent settings", exact: true }).click();
  await page.getByRole("dialog", { name: "Agent settings" }).waitFor({ state: "hidden" });
}

for (const platform of ["linux", "win32", "darwin"]) {
  test(`new Agent threads show the message immediately throughout setup and send it only once (${platform})`, async () => {
    const { page, errors } = await openApp(platform);
    try {
      await enableDraftAgent(page);
      await page.evaluate(() => {
        for (const stage of ["new", "settings", "agent", "prompt"]) (window as any).__deletionTest.holdSetup(stage);
      });
      await page.locator("textarea[data-chat-input]").fill("Work on my project");
      await page.locator("textarea[data-chat-input]").press("Enter");
      const messages = page.getByRole("region", { name: "Chat messages", exact: true });
      await messages.getByRole("status").waitFor();
      assert.equal(await messages.getByRole("status").innerText(), "Sending…");
      assert.equal(await messages.locator('[data-timeline-kind="user"]').count(), 1);
      assert.match(await messages.innerText(), /Work on my project/);
      assert.equal(await messages.locator('[data-timeline-kind="user"] > .group').evaluate((element) => getComputedStyle(element).opacity), "1");
      const composer = page.locator("textarea[data-chat-input]");
      assert.equal(await composer.count(), 1, "the composer stays visible while creating the thread");
      const preparedInput = await composer.elementHandle();
      const checkPreparingComposer = async () => {
        assert.equal(await composer.isVisible(), true);
        assert.equal(await composer.isDisabled(), true, "wait for a thread before accepting another draft");
        const bounds = await composer.boundingBox();
        assert.ok(bounds && bounds.y > 0 && bounds.y + bounds.height <= page.viewportSize()!.height,
          "the composer is inside the window, below the transcript");
        for (const name of ["Add files or create media", "Web", "Agent", "Send"]) {
          assert.equal(await page.getByRole("button", { name, exact: true }).isDisabled(), true);
        }
      };
      await checkPreparingComposer();
      await page.keyboard.press("Enter");
      assert.equal((await calls(page)).filter((call) => call.method === "new").length, 1);
      assert.equal((await calls(page)).some((call) => call.method === "prompt"), false);
      if (platform === "linux" && process.env.AXIOM_PREPARING_SCREENSHOT) {
        await page.screenshot({ path: process.env.AXIOM_PREPARING_SCREENSHOT, animations: "disabled" });
        await page.emulateMedia({ colorScheme: "dark" });
        await page.waitForFunction(() => document.documentElement.dataset.theme === "dark");
        await page.screenshot({ path: `${process.env.AXIOM_PREPARING_SCREENSHOT}.dark.png`, animations: "disabled" });
      }
      await page.evaluate(() => (window as any).__deletionTest.releaseSetup("new"));
      await page.waitForFunction(() => (window as any).__deletionTest.settingsCalls.length === 1);
      assert.equal(await messages.getByRole("status").innerText(), "Sending…");
      await checkPreparingComposer();
      await page.evaluate(() => (window as any).__deletionTest.releaseSetup("settings"));
      await page.waitForFunction(() => (window as any).__deletionTest.calls.some((call: any) => call.method === "configureAgent"));
      assert.equal(await messages.getByRole("status").innerText(), "Sending…");
      await checkPreparingComposer();
      assert.equal((await calls(page)).some((call) => call.method === "prompt"), false);
      await page.evaluate(() => (window as any).__deletionTest.releaseSetup("agent"));
      await page.waitForFunction(() => (window as any).__deletionTest.calls.some((call: any) => call.method === "prompt"));
      await page.locator("textarea[data-chat-input]").waitFor();
      assert.equal(await preparedInput!.evaluate((element) => element === document.querySelector("textarea[data-chat-input]")), true,
        "setup completes without replacing the composer");
      assert.equal(await composer.isEnabled(), true, "typing resumes before the provider finishes");
      await composer.fill("My next message");
      assert.equal(await messages.locator('[data-timeline-kind="user"]').count(), 1);
      assert.equal(await page.getByRole("status", { name: "Sending message" }).count(), 1);
      assert.equal(await page.getByRole("region", { name: "Message queue" }).count(), 0);
      assert.equal(await page.getByRole("button", { name: "Agent", exact: true }).getAttribute("aria-pressed"), "true");
      await page.evaluate(() => (window as any).__deletionTest.releaseSetup("prompt"));
      await page.getByRole("status", { name: "Sending message" }).waitFor({ state: "hidden" });
      assert.equal(await messages.locator('[data-timeline-kind="user"]').count(), 1);
      assert.equal((await calls(page)).filter((call) => call.method === "prompt").length, 1);
      assert.equal(await composer.inputValue(), "My next message", "finishing delivery preserves the next draft");
      assert.deepEqual(errors, []);
    } finally { await page.close(); }
  });
}

for (const stage of ["new", "settings", "agent"]) {
  test(`failed ${stage} setup restores the durable draft and requested Agent mode without sending`, async () => {
    const { page, errors } = await openApp();
    try {
      await enableDraftAgent(page);
      await page.evaluate((stage) => (window as any).__deletionTest.holdSetup(stage), stage);
      await page.locator("textarea[data-chat-input]").fill("Keep the complete draft");
      await page.locator("textarea[data-chat-input]").press("Enter");
      await page.getByRole("status", { name: "Sending message" }).waitFor();
      await page.waitForFunction((stage) => stage === "settings"
        ? (window as any).__deletionTest.settingsCalls.length > 0
        : (window as any).__deletionTest.calls.some((call: any) => call.method === (stage === "agent" ? "configureAgent" : "new")), stage);
      await page.evaluate((stage) => (window as any).__deletionTest.releaseSetup(stage, "Setup could not finish"), stage);
      await page.getByText("Setup could not finish", { exact: true }).waitFor();
      assert.equal(await page.locator("textarea[data-chat-input]").inputValue(), "Keep the complete draft");
      assert.equal(await page.getByRole("button", { name: "Agent", exact: true }).getAttribute("aria-pressed"), "true");
      assert.equal((await calls(page)).some((call) => call.method === "prompt"), false);
      await page.locator("textarea[data-chat-input]").press("Enter");
      await page.waitForFunction(() => (window as any).__deletionTest.calls.some((call: any) => call.method === "prompt"));
      assert.equal((await calls(page)).filter((call) => call.method === "prompt").length, 1);
      assert.deepEqual(errors, []);
    } finally { await page.close(); }
  });
}

for (const destination of ["new", "existing", "account", "runtime"]) {
  test(`leaving thread preparation for ${destination} preserves the message without stealing focus`, async () => {
    const { page, errors, nativePayloads } = await openApp();
    try {
      await page.evaluate(() => (window as any).__deletionTest.holdSetup("new"));
      await page.locator("textarea[data-chat-input]").fill("Private pending message");
      await page.locator("textarea[data-chat-input]").press("Enter");
      await page.getByRole("status", { name: "Sending message" }).waitFor();
      if (destination === "new") await page.getByRole("button", { name: "New thread", exact: true }).click();
      else if (destination === "existing") await page.getByRole("button", { name: "Viewed Existing thread", exact: true }).click();
      else if (destination === "account") await page.evaluate(() => (window as any).__deletionTest.setAccount("another-account"));
      else await page.evaluate(() => (window as any).__deletionTest.setRuntime("another-runtime"));
      await page.locator("textarea[data-chat-input]").waitFor();
      if (destination === "account") assert.equal(await page.locator("textarea[data-chat-input]").inputValue(), "");
      await page.locator("textarea[data-chat-input]").fill("A different draft");
      await page.evaluate(() => (window as any).__deletionTest.releaseSetup("new"));
      await page.waitForFunction(() => document.querySelector('[data-thread-id="new-thread"]'));
      assert.equal(await page.getByRole("status", { name: "Sending message" }).count(), 0);
      assert.equal(await page.locator("textarea[data-chat-input]").inputValue(), "A different draft");
      if (destination === "new" || destination === "existing") {
        await page.waitForFunction(() => (window as any).__deletionTest.calls.some((call: any) => call.method === "prompt"));
        assert.equal((await calls(page)).filter((call) => call.method === "prompt").length, 1);
        assert.equal(await page.locator("textarea[data-chat-input]").inputValue(), "A different draft");
      } else {
        assert.equal((await calls(page)).some((call) => call.method === "prompt"), false);
        assert.equal(await page.evaluate(() => (window as any).__deletionTest.settingsCalls.length), 0);
        assert.equal(await page.evaluate(() => localStorage.getItem("axiom.message-queue.v1:test-account")), null);
        const saved = nativePayloads.get(JSON.stringify(["test-account", "axiom.message-queue.v1"]))!.items;
        assert.equal(saved[0].text, "", "queue metadata refers to the separately saved payload");
        const payload = nativePayloads.get(JSON.stringify(["test-account", saved[0].payloadId]))!.payload;
        assert.equal(payload.text, "Private pending message");
        assert.equal(saved[0].preparing, true);
      }
      assert.deepEqual(errors, []);
    } finally { await page.close(); }
  });
}

for (const batched of [false, true]) for (const change of ["disconnect", "runtime", "account"]) {
  test(`${batched ? "batched " : ""}first-message preparation stays paused after ${change} and return, even when old setup completes`, async () => {
    const { page, errors } = await openApp("darwin");
    try {
      await page.evaluate(() => (window as any).__deletionTest.holdSetup("new"));
      const input = page.locator("textarea[data-chat-input]");
      await input.fill("hi");
      await input.press("Enter");
      await page.getByRole("status", { name: "Sending message" }).waitFor();
      await page.evaluate(({ change, batched }) => {
        const app = (window as any).__deletionTest;
        if (change === "account") app.setAccount("another-account");
        else app.setRuntime(change === "runtime" ? "another-runtime" : "test-runtime", change !== "disconnect");
        if (batched) { app.setAccount("test-account"); app.setRuntime("test-runtime"); }
      }, { change, batched });
      if (!batched && change === "disconnect") {
        await page.getByRole("region", { name: "Chat preparation", exact: true }).waitFor();
        assert.equal(await input.count(), 0, "the composer is replaced while the runtime reconnects");
      } else await input.waitFor({ state: "visible" });
      await page.waitForFunction(() => !document.querySelector('[aria-label="Sending message"]'));
      if (!batched) await page.evaluate(() => {
        const app = (window as any).__deletionTest;
        app.setAccount("test-account"); app.setRuntime("test-runtime");
      });
      await input.waitFor({ state: "visible" });
      const queue = page.getByRole("region", { name: "Message queue" });
      await queue.getByText("Restored after reconnect. Review and send when ready.", { exact: true }).waitFor();
      await page.evaluate(() => (window as any).__deletionTest.releaseSetup("new"));
      await page.waitForFunction(() => document.querySelector('[data-thread-id="new-thread"]'));
      assert.equal((await calls(page)).some(call => call.method === "prompt"), false);
      await queue.getByRole("button", { name: "Review draft", exact: true }).waitFor();
      assert.equal(await queue.getByRole("button", { name: "Review draft", exact: true }).count(), 1);
      assert.equal(await input.isEnabled(), true, "the privacy lock does not disable the welcome composer");
      await queue.getByRole("button", { name: "Review draft", exact: true }).click();
      await page.waitForFunction(() => (document.querySelector("textarea[data-chat-input]") as HTMLTextAreaElement)?.value === "hi");
      await queue.waitFor({ state: "hidden" });
      await input.press("Enter");
      await page.waitForFunction(() => (window as any).__deletionTest.calls.some((call: any) => call.method === "prompt"));
      assert.equal((await calls(page)).filter(call => call.method === "prompt").length, 1);
      assert.deepEqual(errors, []);
    } finally { await page.close(); }
  });
}

test("a long draft keeps its sending indicator in view during thread preparation", async () => {
  const { page, errors } = await openApp();
  try {
    await page.evaluate(() => (window as any).__deletionTest.holdSetup("new"));
    await page.locator("textarea[data-chat-input]").fill(Array.from({ length: 80 }, (_, index) => `Project requirement ${index}\n`).join("\n"));
    await page.locator("textarea[data-chat-input]").press("Control+Enter");
    await page.getByRole("status", { name: "Sending message" }).waitFor();
    await page.waitForFunction(() => {
      const viewport = document.querySelector("[data-chat-scroll]")!.getBoundingClientRect();
      const status = document.querySelector('[aria-label="Sending message"]')!.getBoundingClientRect();
      return status.top >= viewport.top && status.bottom <= viewport.bottom;
    });
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("an idle existing chat shows its dispatched message in the transcript while later input waits in the queue", async () => {
  const { page, errors } = await openApp();
  try {
    await page.getByRole("button", { name: "Viewed Existing thread", exact: true }).click();
    await page.evaluate(() => (window as any).__deletionTest.holdSetup("prompt"));
    const input = page.locator("textarea[data-chat-input]");
    const transcript = page.getByRole("region", { name: "Chat messages", exact: true });
    const queue = page.getByRole("region", { name: "Message queue", exact: true });
    await input.fill("Send this immediately");
    await page.getByRole("button", { name: "Send", exact: true }).click();
    await page.waitForFunction(() => (window as any).__deletionTest.calls.some((call: any) => call.method === "prompt"));
    await transcript.getByRole("status", { name: "Sending message", exact: true }).waitFor();
    assert.equal(await transcript.getByText("Send this immediately", { exact: true }).count(), 1);
    assert.equal(await queue.count(), 0, "an active send is not a queued follow-up");
    assert.equal(await input.inputValue(), "");
    await page.getByRole("button", { name: "Stop generating", exact: true }).waitFor();
    if (process.env.AXIOM_IDLE_SEND_CAPTURE) {
      await page.screenshot({ path: process.env.AXIOM_IDLE_SEND_CAPTURE, animations: "disabled" });
      await page.emulateMedia({ colorScheme: "dark" });
      await page.waitForFunction(() => document.documentElement.dataset.theme === "dark");
      await page.screenshot({ path: `${process.env.AXIOM_IDLE_SEND_CAPTURE}.dark.png`, animations: "disabled" });
    }
    await page.getByRole("button", { name: "New thread", exact: true }).click();
    assert.equal(await page.getByRole("status", { name: "Sending message", exact: true }).count(), 0);
    await page.getByRole("button", { name: "Viewed Existing thread", exact: true }).click();
    await transcript.getByRole("status", { name: "Sending message", exact: true }).waitFor();
    assert.equal(await queue.count(), 0, "returning to the chat preserves the active send");
    await input.fill("Wait until that finishes");
    await page.getByRole("button", { name: "Queue message", exact: true }).click();
    await queue.getByText("Wait until that finishes", { exact: true }).waitFor();
    assert.equal(await queue.locator("[data-queued-message]").count(), 1);
    assert.equal((await calls(page)).filter((call) => call.method === "prompt").length, 1);
    await page.evaluate(() => (window as any).__deletionTest.releaseSetup("prompt"));
    await queue.waitFor({ state: "hidden" });
    await transcript.getByRole("status", { name: "Sending message", exact: true }).waitFor({ state: "hidden" });
    assert.deepEqual((await calls(page)).filter((call) => call.method === "prompt").map((call) => call.text), ["Send this immediately", "Wait until that finishes"]);
    assert.equal(await transcript.getByText("Send this immediately", { exact: true }).count(), 1);
    assert.equal(await transcript.getByText("Wait until that finishes", { exact: true }).count(), 1);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

for (const existing of [false, true]) test(`an unconfirmed message leaves sending state and remains queued for an explicit retry (${existing ? "existing" : "new"} thread)`, async () => {
  const { page, errors } = await openApp();
  try {
    if (existing) await page.getByRole("button", { name: "Viewed Existing thread", exact: true }).click();
    await page.evaluate(() => (window as any).__deletionTest.holdSetup("prompt"));
    await page.locator("textarea[data-chat-input]").fill("Do not lose this message");
    await page.locator("textarea[data-chat-input]").press("Enter");
    await page.waitForFunction(() => (window as any).__deletionTest.calls.some((call: any) => call.method === "prompt"));
    await page.getByRole("status", { name: "Sending message" }).waitFor();
    await page.evaluate(() => (window as any).__deletionTest.releaseSetup("prompt", "Delivery unavailable"));
    const queue = page.getByRole("region", { name: "Message queue" });
    await queue.waitFor();
    await page.getByRole("status", { name: "Sending message" }).waitFor({ state: "hidden" });
    assert.match(await queue.innerText(), /Do not lose this message/);
    assert.equal(await page.locator('[data-timeline-kind="user"]').count(), 0);
    await page.evaluate(() => (window as any).__deletionTest.holdSetup("prompt"));
    await queue.getByRole("button", { name: "Send now", exact: true }).click();
    await page.waitForFunction(() => (window as any).__deletionTest.calls.filter((call: any) => call.method === "prompt").length === 2);
    await page.getByRole("status", { name: "Sending message", exact: true }).waitFor();
    await queue.waitFor({ state: "hidden" });
    await page.evaluate(() => (window as any).__deletionTest.releaseSetup("prompt"));
    await page.getByRole("status", { name: "Sending message", exact: true }).waitFor({ state: "hidden" });
    assert.equal(await page.locator('[data-timeline-kind="user"]').count(), 1);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

for (const platform of ["linux", "win32", "darwin"]) {
  test(`trailing orange dots distinguish unread and working threads without marking metadata unread (${platform})`, async () => {
    const { page, errors } = await openApp(platform);
    try {
      const row = page.locator('[data-thread-id="old-thread"]');
      const title = row.locator(".overflow-title");
      const initialX = (await title.boundingBox())!.x;
      assert.equal(await row.locator(".thread-dot").count(), 0);
      await page.evaluate(() => (window as any).__deletionTest.refreshMetadata());
      assert.equal(await row.locator(".thread-dot").count(), 0);
      await page.evaluate(() => (window as any).__deletionTest.bumpLiveMessage("old-thread", "2026-09-08T12:00:00Z"));
      await row.locator(".thread-dot").waitFor();
      assert.equal((await title.boundingBox())!.x, initialX, "dot visibility must not move the title");
      assert.ok((await row.locator(".thread-dot").boundingBox())!.x > (await title.boundingBox())!.x + (await title.boundingBox())!.width);
      assert.equal(await row.locator(".thread-dot").evaluate((element) => getComputedStyle(element).backgroundColor), "rgb(255, 118, 83)");
      await row.click();
      await row.locator(".thread-dot").waitFor({ state: "detached" });
      await page.evaluate(() => (window as any).__deletionTest.bumpLiveMessage("old-thread", "2026-09-08T12:01:00Z"));
      assert.equal(await row.locator(".thread-dot").count(), 0, "messages in the open chat are already read");
      await page.getByRole("button", { name: "New thread", exact: true }).click();
      await page.evaluate(() => (window as any).__deletionTest.setTimeline([], true));
      await page.waitForFunction(() => document.querySelector('[data-thread-id="old-thread"]')?.getAttribute("aria-label")?.startsWith("Replying"));
      assert.equal(await row.locator(".thread-dot-working").count(), 1, "working uses the trailing pulsing dot");
      assert.equal(await row.locator(".thread-dot-working").evaluate((element) => getComputedStyle(element).animationName), "dot-working");
      await page.emulateMedia({ reducedMotion: "reduce" });
      assert.equal(await row.locator(".thread-dot-working").evaluate((element) => getComputedStyle(element).animationName), "none");
      await page.evaluate(() => (window as any).__deletionTest.setTimeline([], false));
      assert.equal(await row.locator(".thread-dot").count(), 0);
      await page.evaluate(() => (window as any).__deletionTest.bumpLiveMessage("old-thread", "2026-09-08T12:02:00Z"));
      await row.locator(".thread-dot").waitFor();
      await row.click();
      await row.locator(".thread-dot").waitFor({ state: "detached" });
      assert.equal((await title.boundingBox())!.x, initialX);
      assert.deepEqual(errors, []);
    } finally { await page.close(); }
  });
}

for (const platform of ["linux", "win32", "darwin"]) {
  test(`overflowing titles fade and reveal the entire title on hover or keyboard focus (${platform})`, async () => {
    const { page, errors } = await openApp(platform);
    const fullTitle = "Investigating how the desktop app handles very long conversation titles and preserves the final words";
    try {
      await page.evaluate((title) => (window as any).axiomDesktop.agent.renameThread("old-thread", title), fullTitle);
      const row = page.locator('[data-thread-id="old-thread"]');
      const viewport = row.locator(".overflow-title");
      const track = row.locator(".overflow-title-track");
      await page.waitForFunction(() => document.querySelector('[data-thread-id="old-thread"] .overflow-title')?.getAttribute("data-overflow") === "true");
      assert.equal(await viewport.innerText(), fullTitle);
      assert.equal(await viewport.evaluate((element) => getComputedStyle(element).textOverflow), "clip");
      assert.match(await viewport.evaluate((element) => getComputedStyle(element).maskImage), /linear-gradient/);
      assert.equal(await track.evaluate((element) => getComputedStyle(element).animationName), "none");
      assert.equal(await row.getAttribute("aria-label"), `Viewed ${fullTitle}`);
      // Hover the row's padding, not just the text. An idle row has no trailing indicator slot.
      await row.hover({ position: { x: 3, y: 10 } });
      await page.waitForFunction(() => document.querySelector('[data-thread-id="old-thread"] .overflow-title-track')!.getAnimations().length > 0);
      const atEnd = await track.evaluate((element) => {
        const animation = element.getAnimations()[0]!;
        animation.pause();
        animation.currentTime = Number(animation.effect!.getTiming().duration) * 0.99;
        const viewport = element.parentElement!.getBoundingClientRect();
        const text = element.querySelector(".overflow-title-text")!.getBoundingClientRect();
        return { start: text.left, end: text.right, left: viewport.left, right: viewport.right };
      });
      assert.ok(atEnd.start < atEnd.left);
      assert.ok(atEnd.end <= atEnd.right - 20 && atEnd.end > atEnd.left, "the final characters must be outside the fading edge");
      await page.getByPlaceholder("Search threads").hover();
      assert.equal(await track.evaluate((element) => getComputedStyle(element).transform), "none");
      await row.focus();
      await page.keyboard.press("Tab");
      await page.keyboard.press("Shift+Tab");
      assert.equal(await row.evaluate((element) => element.matches(":focus-visible")), true);
      assert.equal(await track.evaluate((element) => getComputedStyle(element).animationName), "title-carousel");
      await page.emulateMedia({ reducedMotion: "reduce" });
      await page.waitForFunction(() => document.querySelector('[data-thread-id="old-thread"] .overflow-title')?.hasAttribute("title"));
      assert.equal(await viewport.getAttribute("title"), fullTitle);
      assert.equal(await track.evaluate((element) => getComputedStyle(element).animationName), "none");
      await page.evaluate(() => (window as any).axiomDesktop.agent.renameThread("old-thread", "Short title"));
      await page.waitForFunction(() => !document.querySelector('[data-thread-id="old-thread"] .overflow-title')?.hasAttribute("data-overflow"));
      assert.equal(await viewport.evaluate((element) => getComputedStyle(element).maskImage), "none");
      assert.equal(await viewport.getAttribute("title"), null);
      assert.deepEqual(errors, []);
    } finally { await page.close(); }
  });
}

test("title fades update with available width, and cover folder and chat header titles", async () => {
  const { page, errors } = await openApp();
  const fullTitle = "A detailed investigation into desktop application behavior ".repeat(5).trim();
  try {
    await page.evaluate(async (title) => {
      await (window as any).axiomDesktop.agent.renameThread("old-thread", title);
      await (window as any).axiomDesktop.agent.renameCollection("folder", title);
    }, fullTitle);
    const row = page.locator('[data-thread-id="old-thread"]');
    const folder = page.locator('[data-folder-id="folder"] .overflow-title');
    await page.waitForFunction(() => document.querySelector('[data-folder-id="folder"] .overflow-title')?.getAttribute("data-overflow") === "true");
    assert.match(await folder.evaluate((element) => getComputedStyle(element).maskImage), /linear-gradient/);
    await row.click();
    const header = page.locator("header .overflow-title").first();
    await page.waitForFunction(() => document.querySelector("header .overflow-title")?.getAttribute("data-overflow") === "true");
    assert.equal(await header.innerText(), fullTitle);
    const before = await header.evaluate((element) => Math.abs(parseFloat(element.style.getPropertyValue("--title-scroll-distance"))));
    await page.setViewportSize({ width: 850, height: 900 });
    await page.waitForFunction((before) => Math.abs(parseFloat((document.querySelector("header .overflow-title") as HTMLElement).style.getPropertyValue("--title-scroll-distance"))) > before, before);
    if (process.env.AXIOM_TITLE_SCREENSHOT) {
      await page.setViewportSize({ width: 1320, height: 900 });
      await page.getByPlaceholder("Search threads").hover();
      await page.screenshot({ path: process.env.AXIOM_TITLE_SCREENSHOT, animations: "disabled" });
      await page.emulateMedia({ colorScheme: "dark" });
      await page.waitForFunction(() => document.documentElement.dataset.theme === "dark");
      await page.screenshot({ path: `${process.env.AXIOM_TITLE_SCREENSHOT}.dark.png`, animations: "disabled" });
    }
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

async function openDeleteDialog(page: Page) {
  await page.getByRole("button", { name: "Viewed Existing thread", exact: true }).click();
  await page.locator("textarea").waitFor();
  await page.locator('[data-thread-id="old-thread"]').click({ button: "right" });
  await page.getByRole("menuitem", { name: "Delete", exact: true }).click();
  await page.getByRole("alertdialog").waitFor();
}

// Model prewarming runs on its own timer once the composer is ready, so thread
// and menu assertions ignore it; the prewarm test reads the raw call log.
async function calls(page: Page) {
  return page.evaluate(() => (window as unknown as { __deletionTest: { calls: { method: string; id?: string; text?: string }[] } }).__deletionTest.calls
    .filter((call) => call.method !== "prewarm"));
}

async function assertComposerFocused(page: Page) {
  await page.waitForFunction(() => document.activeElement?.matches("textarea[data-chat-input]"));
  assert.equal(await page.locator("dialog:modal").count(), 0);
}

for (const platform of ["linux", "win32", "darwin"]) {
  test(`chat links request an external window without navigating or losing the chat (${platform})`, async () => {
    const { page, errors } = await openApp(platform);
    try {
      // Only the destination is stubbed. Exercise the real Markdown, anchor,
      // and browser new-window behavior without contacting external websites.
      await page.context().route("**://example.invalid/**", (route) => route.fulfill({ contentType: "text/html", body: "<title>External page fixture</title>" }));
      await page.getByRole("button", { name: "Viewed Existing thread", exact: true }).click();
      await page.evaluate(() => (window as any).__deletionTest.setReply("[Cat resources](https://example.invalid/cats)\n\n[More resources](http://example.invalid/more)"));
      await page.locator("textarea[data-chat-input]").fill("Keep this draft");
      for (const [name, url, keyboard] of [["Cat resources", "https://example.invalid/cats", false], ["More resources", "http://example.invalid/more", true]] as const) {
        const link = page.getByRole("link", { name, exact: true });
        const opened = page.waitForEvent("popup");
        if (keyboard) { await link.focus(); await link.press("Enter"); }
        else await link.click();
        const popup = await opened;
        await popup.waitForLoadState("domcontentloaded");
        assert.equal(popup.url(), url);
        assert.equal(await popup.evaluate(() => window.opener === null), true);
        await popup.close();
        assert.equal(page.url(), origin);
        assert.equal(await page.locator("textarea[data-chat-input]").inputValue(), "Keep this draft");
      }
      assert.deepEqual(errors, []);
    } finally { await page.close(); }
  });

  test(`Agent levels save on every dismissal and preserve per-thread folders and safe defaults (${platform})`, async () => {
    const { page, errors, nativeDialogs } = await openApp(platform);
    const agent = page.getByRole("button", { name: "Agent", exact: true });
    try {
      assert.equal(await agent.getAttribute("aria-pressed"), "false");
      await agent.click();
      const dialog = page.getByRole("dialog", { name: "Agent settings" });
      await page.setViewportSize({ width: 960, height: 640 });
      await page.waitForFunction(() => {
        const rect = document.querySelector('[aria-label="Agent settings"]')!.getBoundingClientRect();
        return rect.top >= 0 && rect.left >= 0 && rect.right <= innerWidth && rect.bottom <= innerHeight
          && Math.abs(rect.left + rect.width / 2 - innerWidth / 2) < 2
          && Math.abs(rect.top + rect.height / 2 - innerHeight / 2) < 2;
      });
      if (platform === "linux" && process.env.AXIOM_AGENT_SCREENSHOT) {
        await page.setViewportSize({ width: 1320, height: 900 });
        await page.screenshot({ path: `${process.env.AXIOM_AGENT_SCREENSHOT}.light.png` });
        await page.emulateMedia({ colorScheme: "dark" });
        await page.waitForFunction(() => document.documentElement.dataset.theme === "dark");
        await page.waitForTimeout(350); // Settle the theme transition for visual inspection.
        await page.screenshot({ path: process.env.AXIOM_AGENT_SCREENSHOT });
        await dialog.screenshot({ path: process.env.AXIOM_AGENT_SCREENSHOT.replace(/\.png$/, "-dialog.png"), animations: "disabled" });
        await page.setViewportSize({ width: 960, height: 640 });
      }
      assert.equal(await page.locator("dialog:modal").count(), 1);
      // The native HTML modal makes the composer inert, rather than merely
      // placing a visual overlay above it.
      await page.locator("textarea[data-chat-input]").evaluate((element: HTMLTextAreaElement) => element.focus());
      assert.equal(await dialog.evaluate((element) => element.contains(document.activeElement)), true);
      const close = dialog.getByRole("button", { name: "Close Agent settings" });
      assert.equal(await dialog.getByRole("radio").count(), 3);
      assert.equal(await dialog.getByRole("switch").count(), 0);
      assert.equal(await dialog.getByRole("button", { name: "Save changes" }).count(), 0);
      assert.equal(await dialog.getByRole("button", { name: "Cancel", exact: true }).count(), 0);
      const browse = dialog.getByRole("button", { name: "Choose working directory" });
      await close.focus(); await page.keyboard.press("Shift+Tab");
      assert.equal(await browse.evaluate((element) => element === document.activeElement), true);
      await page.keyboard.press("Tab");
      assert.equal(await close.evaluate((element) => element === document.activeElement), true);
      await page.setViewportSize({ width: 1320, height: 900 });
      assert.equal(await dialog.getByRole("radio", { name: "Off", exact: true }).isChecked(), true);
      await dialog.getByRole("radio", { name: "Off", exact: true }).focus();
      await page.keyboard.press("ArrowRight");
      assert.equal(await dialog.getByRole("radio", { name: "Ask for permission", exact: true }).isChecked(), true);
      await page.keyboard.press("Escape");
      await dialog.waitFor({ state: "hidden" });
      assert.equal(await agent.getAttribute("aria-pressed"), "true", "Escape saves the draft access level");
      await openExistingThreadAgent(page);
      await dialog.getByText("Full access", { exact: true }).click();
      await dialog.getByRole("button", { name: "Choose working directory" }).click();
      const custom = platform === "win32" ? "C:\\Projects\\My Project 日本語" : "/Projects/My Project 日本語";
      assert.equal(await dialog.getByLabel("Working directory", { exact: true }).inputValue(), custom);
      await close.click();
      await dialog.waitFor({ state: "hidden" });
      assert.equal(await agent.getAttribute("aria-pressed"), "true");
      let applied = await page.evaluate(async () => (await (window as any).axiomDesktop.agent.getState()).sessions["old-thread"].desktopAgent);
      assert.equal(applied.permission, "full_access");
      assert.equal(applied.workingDirectory, custom);
      await page.reload();
      await openExistingThreadAgent(page);
      assert.equal(await dialog.getByLabel("Full access", { exact: true }).isChecked(), true);
      assert.equal(await dialog.getByLabel("Working directory", { exact: true }).inputValue(), custom);
      await dialog.getByRole("button", { name: "Use default thread folder" }).click();
      await dialog.getByText("Ask for permission", { exact: true }).click();
      await page.keyboard.press("Escape");
      await dialog.waitFor({ state: "hidden" });
      applied = await page.evaluate(async () => (await (window as any).axiomDesktop.agent.getState()).sessions["old-thread"].desktopAgent);
      assert.equal(applied.enabled, true);
      assert.equal(applied.permission, "approve_commands");
      assert.equal(applied.usesDefaultDirectory, true);
      await agent.click();
      assert.equal(await dialog.getByRole("radio", { name: "Ask for permission", exact: true }).isChecked(), true);
      await dialog.getByText("Off", { exact: true }).click();
      await page.mouse.click(12, 12);
      await dialog.waitFor({ state: "hidden" });
      assert.equal(await agent.getAttribute("aria-pressed"), "false", "clicking the backdrop saves Off");
      applied = await page.evaluate(async () => (await (window as any).axiomDesktop.agent.getState()).sessions["old-thread"].desktopAgent);
      assert.equal(applied.enabled, false);
      assert.equal(applied.permission, "approve_commands");
      assert.equal(await agent.evaluate((element) => element === document.activeElement), true);
      const savedCalls = (await calls(page)).filter(call => call.method === "configureAgent").length;
      await agent.click();
      await close.click();
      await dialog.waitFor({ state: "hidden" });
      assert.equal((await calls(page)).filter(call => call.method === "configureAgent").length, savedCalls, "closing unchanged settings makes no write");
      await page.getByRole("button", { name: "New thread", exact: true }).click();
      await agent.click();
      assert.equal(await dialog.getByRole("radio", { name: "Off", exact: true }).isChecked(), true);
      await dialog.getByText("Ask for permission", { exact: true }).click();
      await close.click();
      await dialog.waitFor({ state: "hidden" });
      await page.locator("textarea[data-chat-input]").fill("Work in this thread folder");
      await page.locator("textarea[data-chat-input]").press("Enter");
      await page.waitForFunction(() => (window as any).__deletionTest.calls.some((call: any) => call.method === "prompt"));
      const actions = await calls(page);
      assert.ok(actions.findIndex((call) => call.method === "configureAgent") < actions.findIndex((call) => call.method === "prompt"));
      assert.equal(await agent.getAttribute("aria-pressed"), "true");
      assert.deepEqual(nativeDialogs, []);
      assert.deepEqual(errors, []);
    } finally { await page.close(); }
  });

  test(`Agent configuration failures retain the welcome draft and never send with wrong permissions (${platform})`, async () => {
    const { page, errors } = await openApp(platform);
    try {
      await page.getByRole("button", { name: "Agent", exact: true }).click();
      await page.getByText("Ask for permission", { exact: true }).click();
      await page.getByRole("button", { name: "Close Agent settings", exact: true }).click();
      await page.getByRole("dialog", { name: "Agent settings" }).waitFor({ state: "hidden" });
      await page.evaluate(() => (window as any).__deletionTest.failAgent(true));
      await page.locator("textarea[data-chat-input]").fill("Keep my draft");
      await page.locator("textarea[data-chat-input]").press("Enter");
      await page.getByText("Working directory is unavailable", { exact: true }).waitFor();
      assert.equal(await page.locator("textarea[data-chat-input]").inputValue(), "Keep my draft");
      assert.equal((await calls(page)).some((call) => call.method === "prompt"), false);
      assert.equal(await page.getByRole("button", { name: "Agent", exact: true }).getAttribute("aria-pressed"), "true");
      await page.evaluate(() => (window as any).__deletionTest.failAgent(false));
      await page.locator("textarea[data-chat-input]").press("Enter");
      await page.waitForFunction(() => (window as any).__deletionTest.calls.some((call: any) => call.method === "prompt"));
      assert.deepEqual(errors, []);
    } finally { await page.close(); }
  });

  test(`Agent modal retains failed autosaves for retry and supports explicit discard (${platform})`, async () => {
    const { page, errors } = await openApp(platform);
    try {
      await openExistingThreadAgent(page);
      const dialog = page.getByRole("dialog", { name: "Agent settings" });
      await dialog.getByText("Full access", { exact: true }).click();
      const input = dialog.getByLabel("Working directory", { exact: true });
      await input.fill("/unavailable/project");
      await page.evaluate(() => (window as any).__deletionTest.failAgent(true));
      await input.press("Enter");
      await dialog.getByRole("alert").waitFor();
      assert.equal(await page.locator("dialog:modal").count(), 1);
      assert.equal(await input.inputValue(), "/unavailable/project");
      assert.equal(await dialog.getByLabel("Full access", { exact: true }).isChecked(), true);
      assert.equal(await page.locator("[data-agent-toggle]").getAttribute("aria-pressed"), "false");
      assert.equal((await calls(page)).some((call) => call.method === "prompt"), false);
      await page.keyboard.press("Escape");
      await dialog.getByRole("alert").waitFor();
      assert.equal(await dialog.getByLabel("Full access", { exact: true }).isChecked(), true, "failed Escape never discards the selection");
      await page.evaluate(() => (window as any).__deletionTest.failAgent(false));
      await dialog.getByRole("button", { name: "Try again", exact: true }).click();
      await dialog.waitFor({ state: "hidden" });
      assert.equal(await page.locator("[data-agent-toggle]").getAttribute("aria-pressed"), "true");
      assert.equal(await page.locator("[data-agent-toggle]").evaluate((element) => document.activeElement === element), true);
      await page.keyboard.press("Enter");
      assert.equal(await dialog.getByLabel("Full access", { exact: true }).isChecked(), true);
      await dialog.getByText("Ask for permission", { exact: true }).click();
      await page.evaluate(() => (window as any).__deletionTest.failAgent(true));
      await dialog.getByRole("button", { name: "Close Agent settings", exact: true }).click();
      await dialog.getByRole("alert").waitFor();
      await dialog.getByRole("button", { name: "Discard changes", exact: true }).click();
      await dialog.waitFor({ state: "hidden" });
      await page.keyboard.press("Enter");
      assert.equal(await dialog.getByLabel("Full access", { exact: true }).isChecked(), true);
      assert.equal(await dialog.getByRole("alert").count(), 0);
      assert.deepEqual(errors, []);
    } finally { await page.close(); }
  });

  test(`stopped partial replies stay readable and copyable without cancellation warnings (${platform})`, async () => {
    const { page, errors } = await openApp(platform);
    try {
      await page.getByRole("button", { name: "Viewed Existing thread", exact: true }).click();
      await page.evaluate(() => {
        (window as any).__copiedPartialReplies = [];
        Object.defineProperty(navigator, "clipboard", { configurable: true, value: {
          writeText: async (text: string) => { (window as any).__copiedPartialReplies.push(text); },
        } });
      });
      for (const status of ["cancelled", "interrupted"]) {
        await page.evaluate((status) => (window as any).__deletionTest.setTimeline([
          { id: `partial-${status}`, turnId: "stopped-turn", kind: "assistant", text: `Keep the ${status} partial answer.`, status, terminalVerified: false },
        ], false), status);
        const transcript = page.getByRole("region", { name: "Chat messages" });
        if (status === "interrupted") {
          await transcript.getByText("Interrupted attempt · Show partial answer", { exact: true }).click();
        }
        await transcript.getByText(`Keep the ${status} partial answer.`, { exact: true }).waitFor();
        assert.doesNotMatch(await transcript.innerText(), /before verified completion|unverified|cannot be copied|Generating|E2EE/);
        const copy = transcript.getByRole("button", { name: "Copy", exact: true });
        assert.equal(await copy.isEnabled(), true);
        await copy.click();
        await transcript.getByRole("button", { name: "Copied", exact: true }).waitFor();
      }
      assert.deepEqual(await page.evaluate(() => (window as any).__copiedPartialReplies), [
        "Keep the cancelled partial answer.", "Keep the interrupted partial answer.",
      ]);
      assert.deepEqual(errors, []);
    } finally { await page.close(); }
  });

  test(`a full free-trial window offers Upgrade plan, which opens Balance (${platform})`, async () => {
    const { page, errors } = await openApp(platform);
    try {
      await page.getByRole("button", { name: "Viewed Existing thread", exact: true }).click();
      const transcript = page.getByRole("region", { name: "Chat messages" });
      await page.evaluate(() => (window as any).__deletionTest.setTimeline([
        { id: "prompt", turnId: "capacity-turn", kind: "user", text: "Tell me more.", status: "completed" },
        { id: "capacity", turnId: "capacity-turn", kind: "error", status: "failed",
          text: "Free trials are currently at capacity. Check back at 2:30 PM." },
      ], false));
      const notice = transcript.getByRole("alert");
      await notice.getByText("Free trials are currently at capacity. Check back at 2:30 PM.", { exact: true }).waitFor();
      await notice.getByText("Plans and paid credit aren’t affected, so you can keep chatting now.", { exact: true }).waitFor();
      if (platform === "linux" && process.env.AXIOM_TRIAL_CAPACITY_SCREENSHOT) {
        await page.setViewportSize({ width: 865, height: 650 });
        for (const theme of ["light", "dark"] as const) {
          await page.emulateMedia({ colorScheme: theme });
          await page.waitForFunction((theme) => document.documentElement.dataset.theme === theme, theme);
          await page.screenshot({ path: `${process.env.AXIOM_TRIAL_CAPACITY_SCREENSHOT}-${theme}.png`, animations: "disabled" });
        }
      }
      await notice.getByRole("button", { name: "Upgrade plan", exact: true }).click();
      await page.getByRole("region", { name: "Balance and payments" }).waitFor();
      assert.deepEqual(errors, []);
    } finally { await page.close(); }
  });

  test(`unexpected stream endings show one notice with optional details (${platform})`, async () => {
    const { page, errors } = await openApp(platform);
    try {
      await page.getByRole("button", { name: "Viewed Existing thread", exact: true }).click();
      const transcript = page.getByRole("region", { name: "Chat messages" });
      const detail = "Tinfoil stream ended without authenticated completion";
      await page.evaluate((detail) => (window as any).__deletionTest.setTimeline([
        { id: "prompt", turnId: "failed-turn", kind: "user", text: "Tell me more.", status: "completed" },
        { id: "partial", turnId: "failed-turn", kind: "assistant", text: "Here is the beginning of the reply.", status: "failed", terminalVerified: false },
        { id: "failure", turnId: "failed-turn", kind: "error", text: detail },
      ], false), detail);
      const notice = transcript.getByRole("status");
      await notice.getByText("The reply ended early. Try again.", { exact: true }).waitFor();
      assert.equal(await notice.count(), 1);
      assert.equal(await transcript.getByRole("alert").count(), 0);
      assert.doesNotMatch(await transcript.innerText(), /final response could not be verified|authenticated completion|E2EE/);
      assert.equal(await transcript.getByRole("button", { name: "Copy", exact: true }).isDisabled(), true);
      const disclosure = notice.locator("summary");
      await disclosure.focus();
      await disclosure.press("Enter");
      await notice.getByText(detail, { exact: true }).waitFor();
      await disclosure.press("Enter");
      assert.equal(await notice.getByText(detail, { exact: true }).isVisible(), false);
      if (platform === "linux" && process.env.AXIOM_REPLY_ERROR_SCREENSHOT) {
        await page.setViewportSize({ width: 865, height: 650 });
        for (const theme of ["light", "dark"] as const) {
          await page.emulateMedia({ colorScheme: theme });
          await page.waitForFunction((theme) => document.documentElement.dataset.theme === theme, theme);
          await page.screenshot({ path: `${process.env.AXIOM_REPLY_ERROR_SCREENSHOT}-${theme}.png`, animations: "disabled" });
        }
      }
      await notice.getByRole("button", { name: "Dismiss notice", exact: true }).focus();
      await page.keyboard.press("Enter");
      assert.equal(await notice.count(), 0);
      assert.equal(await transcript.locator('[data-timeline-kind="activity"]').count(), 0);
      assert.equal(await transcript.evaluate((element) => element === document.activeElement), true);
      assert.equal(await transcript.getByRole("button", { name: "Copy", exact: true }).isDisabled(), true);
      await page.evaluate(async () => {
        const state = await (window as any).axiomDesktop.agent.getState();
        (window as any).__deletionTest.setTimeline(state.sessions["old-thread"].timeline, false);
      });
      assert.equal(await notice.count(), 0, "routine updates must not restore a dismissed notice");
      assert.equal(await transcript.getByRole("alert").count(), 0, "dismissal must not reveal the duplicate warning");
      const status = await page.evaluate(async () => {
        const state = await (window as any).axiomDesktop.agent.getState();
        return state.sessions["old-thread"].timeline.find((item: ClientTimelineItem) => item.id === "partial");
      });
      assert.equal(status.status, "failed");
      assert.equal(status.terminalVerified, false);
      await transcript.getByRole("button", { name: "Regenerate", exact: true }).click();
      await page.getByRole("button", { name: "Regenerate from here", exact: true }).click();
      await page.waitForFunction(() => (window as any).__deletionTest.calls.some((call: any) => call.method === "revise"));
      const revisions = await page.evaluate(() => (window as any).__deletionTest.calls.filter((call: any) => call.method === "revise"));
      assert.equal(revisions.length, 1);
      assert.equal(revisions[0].userItemId, "prompt");
      assert.equal(revisions[0].text, "Tell me more.");
      assert.deepEqual(errors, []);
    } finally { await page.close(); }
  });

  test(`Send now stops the reply and sends the selected queued message first (${platform})`, async () => {
    const { page, errors } = await openApp(platform);
    try {
      await page.getByRole("button", { name: "Viewed Existing thread", exact: true }).click();
      await page.evaluate(() => {
        (window as any).__deletionTest.setTimeline([
          { id: "intro", kind: "assistant", text: "I am checking that now.", status: "streaming" },
        ], true);
        (window as any).__deletionTest.holdSetup("cancel");
        (window as any).__deletionTest.holdSetup("prompt");
      });
      const queue = page.getByRole("region", { name: "Message queue", exact: true });
      await page.locator("textarea").fill("After that, summarize the result.");
      await page.getByRole("button", { name: "Queue message", exact: true }).click();
      await queue.getByText("After that, summarize the result.", { exact: true }).waitFor();
      await page.locator("textarea").fill("Use the revised requirements instead.");
      await page.locator("textarea").press("Enter");
      await page.waitForFunction(() => document.querySelectorAll("[data-queued-message]").length === 2);
      assert.equal(await page.locator("textarea").inputValue(), "");
      assert.equal((await calls(page)).filter((call) => ["prompt", "steer", "cancel"].includes(call.method)).length, 0);
      if (platform === "linux" && process.env.AXIOM_QUEUE_CAPTURE_DIR) {
        await queue.screenshot({ path: `${process.env.AXIOM_QUEUE_CAPTURE_DIR}/queued-light.png` });
        await page.emulateMedia({ colorScheme: "dark" });
        await page.waitForFunction(() => document.documentElement.dataset.theme === "dark");
        await queue.screenshot({ path: `${process.env.AXIOM_QUEUE_CAPTURE_DIR}/queued-dark.png` });
      }
      await queue.getByRole("button", { name: "Send now", exact: true }).last().click();
      await queue.getByText("Stopping…", { exact: true }).waitFor();
      assert.equal(await queue.getByRole("button", { name: "Cancel queued message", exact: true }).count(), 2);
      assert.equal(await queue.getByRole("button", { name: "Send now", exact: true }).isEnabled(), false);
      assert.deepEqual((await calls(page)).filter((call) => ["prompt", "steer", "cancel"].includes(call.method)).map((call) => call.method), ["cancel"]);
      const transcript = page.getByRole("region", { name: "Chat messages" });
      assert.equal(await transcript.getByText("Use the revised requirements instead.", { exact: true }).count(), 0);
      await page.evaluate(() => (window as any).__deletionTest.releaseSetup("cancel"));
      await page.waitForFunction(() => (window as any).__deletionTest.calls.some((call: any) => call.method === "prompt"));
      assert.deepEqual((await calls(page)).filter((call) => call.method === "prompt").map((call) => call.text), ["Use the revised requirements instead."]);
      await transcript.getByRole("status", { name: "Sending message", exact: true }).waitFor();
      assert.equal(await transcript.getByText("Use the revised requirements instead.", { exact: true }).count(), 1);
      assert.equal(await queue.locator("[data-queued-message]").count(), 1, "only the waiting follow-up remains queued");
      await page.evaluate(() => (window as any).__deletionTest.releaseSetup("prompt"));
      await queue.waitFor({ state: "hidden" });
      // The next item enters its sending state before its native outbox commit
      // acknowledges dispatch; wait for that asynchronous boundary as well.
      await page.waitForFunction(() => (window as any).__deletionTest.calls.filter((call: any) => call.method === "prompt").length === 2);
      assert.deepEqual((await calls(page)).filter((call) => call.method === "prompt").map((call) => call.text), [
        "Use the revised requirements instead.", "After that, summarize the result.",
      ]);
      assert.equal(await transcript.getByText("Use the revised requirements instead.", { exact: true }).count(), 1);
      assert.deepEqual(errors, []);
    } finally { await page.close(); }
  });

  for (const stopping of [false, true]) test(`cancel a queued message${stopping ? " while Send now is stopping" : " without interrupting the reply"} (${platform})`, async () => {
    const { page, errors } = await openApp(platform);
    try {
      await page.getByRole("button", { name: "Viewed Existing thread", exact: true }).click();
      await page.evaluate(() => {
        (window as any).__deletionTest.setTimeline([], true);
        (window as any).__deletionTest.holdSetup("cancel");
      });
      await page.locator("textarea").fill("Do not send this queued message.");
      await page.locator("textarea").press("Enter");
      const queue = page.getByRole("region", { name: "Message queue", exact: true });
      await queue.getByText("Do not send this queued message.", { exact: true }).waitFor();
      if (stopping) {
        await queue.getByRole("button", { name: "Send now", exact: true }).click();
        await queue.getByText("Stopping…", { exact: true }).waitFor();
      }
      const cancel = queue.getByRole("button", { name: "Cancel queued message", exact: true });
      await cancel.focus(); await page.keyboard.press("Enter");
      await queue.waitFor({ state: "hidden" });
      await page.evaluate(() => (window as any).__deletionTest.releaseSetup("cancel"));
      if (stopping) await page.getByRole("button", { name: "Stop generating", exact: true }).waitFor({ state: "hidden" });
      else assert.equal(await page.getByRole("button", { name: "Stop generating", exact: true }).count(), 1);
      assert.deepEqual((await calls(page)).filter((call) => ["prompt", "steer", "cancel"].includes(call.method)).map((call) => call.method), stopping ? ["cancel"] : []);
      await page.reload();
      await page.getByRole("button", { name: "Viewed Existing thread", exact: true }).click();
      assert.equal(await queue.count(), 0, "cancelled messages do not return after reload");
      assert.deepEqual(errors, []);
    } finally { await page.close(); }
  });

  test(`queued messages recover paused after reload and can be removed (${platform})`, async () => {
    const { page, errors } = await openApp(platform);
    try {
      await page.getByRole("button", { name: "Viewed Existing thread", exact: true }).click();
      await page.evaluate(() => (window as any).__deletionTest.setTimeline([], true));
      await page.locator("textarea").fill("Keep this pending across restart.");
      await page.locator("textarea").press("Enter");
      await page.getByRole("region", { name: "Message queue", exact: true }).waitFor();
      await page.reload();
      await page.getByRole("button", { name: "Viewed Existing thread", exact: true }).click();
      const queue = page.getByRole("region", { name: "Message queue", exact: true });
      await queue.getByText("Restored after reconnect. Review and send when ready.", { exact: true }).waitFor();
      assert.equal((await calls(page)).filter((call) => call.method === "prompt").length, 0);
      const cancel = queue.getByRole("button", { name: "Cancel queued message", exact: true });
      await cancel.focus(); await page.keyboard.press("Enter");
      await queue.waitFor({ state: "hidden" });
      assert.deepEqual(errors, []);
    } finally { await page.close(); }
  });

  test(`streaming follows through hover and layout changes, pausing only for user interaction (${platform})`, async () => {
    const { page, errors } = await openApp(platform);
    const feed = (count: number, running = true) => page.evaluate(({ count, running }) => {
      (window as any).__deletionTest.setTimeline([{
        id: "streaming-reply", kind: "assistant", turnId: "scroll-turn",
        text: Array.from({ length: count }, (_, index) => `Paragraph ${index + 1}: more streamed text arrives here.`).join("\n\n"),
        status: running ? "streaming" : "completed",
      }], running);
    }, { count, running });
    const atBottom = () => page.waitForFunction(() => {
      const el = document.querySelector<HTMLElement>("[data-chat-scroll]")!;
      return el.scrollHeight > el.clientHeight && el.scrollHeight - el.clientHeight - el.scrollTop <= 2;
    });
    const settle = () => page.evaluate(() => new Promise<void>((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
    try {
      await page.getByRole("button", { name: "Viewed Existing thread", exact: true }).click();
      const viewport = page.getByRole("region", { name: "Chat messages" });
      const jump = page.getByRole("button", { name: "Scroll to latest", exact: true });
      await feed(25);
      await atBottom();
      await page.locator(".markdown-prose p").last().hover();
      for (const count of [30, 40, 50]) {
        await feed(count);
        await atBottom();
        assert.equal(await jump.count(), 0, "hover must never disable following");
      }
      // A layout/anchoring scroll event can arrive with a newly opened gap,
      // before the next follow frame. It is not an intentional upward scroll.
      await viewport.evaluate((el) => {
        (el.firstElementChild as HTMLElement).style.paddingBottom = "350px";
        el.dispatchEvent(new Event("scroll"));
      });
      await atBottom();
      assert.equal(await jump.count(), 0);
      await viewport.evaluate((el) => { (el.firstElementChild as HTMLElement).style.paddingBottom = "32px"; });
      await atBottom();

      const pageHeight = await viewport.evaluate((el) => el.clientHeight);
      const beforeWheel = await viewport.evaluate((el) => el.scrollTop);
      await page.mouse.wheel(0, -300);
      await page.waitForFunction((before) => document.querySelector("[data-chat-scroll]")!.scrollTop <= before - 299, beforeWheel);
      assert.equal(await jump.count(), 0, "scroll-to-bottom stays hidden within one page of the bottom");
      const pausedTop = await viewport.evaluate((el) => el.scrollTop);
      await feed(60);
      await settle();
      assert.equal(await viewport.evaluate((el) => el.scrollTop), pausedTop, "scrolling up preserves the reading position");
      await page.mouse.wheel(0, -(pageHeight + 250));
      await jump.waitFor();

      await jump.hover(); // Floating controls must pass wheel scrolling through to the chat.
      await page.mouse.wheel(0, 10_000);
      await atBottom();
      await jump.waitFor({ state: "hidden" });
      await feed(65);
      await atBottom();

      await page.locator(".markdown-prose p").last().click();
      const clickedTop = await viewport.evaluate((el) => el.scrollTop);
      await feed(70);
      await settle();
      assert.equal(await viewport.evaluate((el) => el.scrollTop), clickedTop, "clicking text pauses even while already at the bottom");
      assert.equal(await jump.count(), 0, "button stays hidden within one page of bottom");
      await page.mouse.wheel(0, -(pageHeight + 250));
      await jump.waitFor();
      await jump.click();
      await atBottom();
      await jump.waitFor({ state: "hidden" });
      await feed(75, false);
      await atBottom();

      await viewport.dispatchEvent("pointerdown", { button: 0, pointerType: "mouse" });
      await viewport.evaluate((el) => new Promise<void>((resolve) => {
        el.addEventListener("scroll", () => resolve(), { once: true });
        el.scrollTop -= 200;
      }));
      await viewport.dispatchEvent("pointerup", { button: 0, pointerType: "mouse" });
      const draggedTop = await viewport.evaluate((el) => el.scrollTop);
      await feed(80);
      await settle();
      assert.equal(await viewport.evaluate((el) => el.scrollTop), draggedTop, "scrollbar scrolling upward also pauses following");
      assert.equal(await jump.count(), 0);
      await viewport.dispatchEvent("pointerdown", { button: 0, pointerType: "mouse" });
      await viewport.evaluate((el, up) => { el.scrollTop -= up; }, pageHeight + 200);
      await jump.waitFor();
      await viewport.dispatchEvent("pointerup", { button: 0, pointerType: "mouse" });
      await jump.click();
      await atBottom();

      await viewport.evaluate((el) => {
        const touch = (y: number) => new Touch({ identifier: 1, target: el, clientX: 100, clientY: y });
        el.dispatchEvent(new TouchEvent("touchstart", { bubbles: true, touches: [touch(100)] }));
        el.dispatchEvent(new TouchEvent("touchmove", { bubbles: true, touches: [touch(200)] }));
      });
      const touchTop = await viewport.evaluate((el) => el.scrollTop);
      await feed(85);
      await settle();
      assert.equal(await viewport.evaluate((el) => el.scrollTop), touchTop, "touch swipe upward pauses following");
      await page.mouse.wheel(0, -(pageHeight + 250));
      await jump.waitFor();
      await jump.click();
      await atBottom();
      // Keyboard scrolling has its own compositor animation; exercise it last
      // so it cannot continue moving the viewport during the drag assertion.
      await viewport.focus();
      await viewport.press("ArrowUp");
      await settle();
      const keyTop = await viewport.evaluate((el) => el.scrollTop);
      await feed(90);
      await settle();
      const afterKey = await viewport.evaluate((el) => ({
        top: el.scrollTop,
        gap: el.scrollHeight - el.clientHeight - el.scrollTop,
      }));
      assert(afterKey.top <= keyTop && afterKey.gap > 100, "ArrowUp pauses following");
      await viewport.press("Home");
      await jump.waitFor();
      await jump.click();
      await atBottom();
      assert.deepEqual(errors, []);
    } finally { await page.close(); }
  });

  test(`a stale desktop bridge cannot bypass Web-off after a renderer update (${platform})`, async () => {
    const { page, errors } = await openApp(platform);
    try {
      await page.evaluate(() => {
        const agent = (window as any).axiomDesktop.agent;
        agent.prompt = agent.promptWithWebConsent; // The pre-consent preload API.
        delete agent.promptWithWebConsent;
      });
      assert.equal(await page.getByRole("button", { name: "Web", exact: true }).getAttribute("aria-pressed"), "false");
      await page.locator("textarea").fill("Search the web for the latest news");
      await page.locator("textarea").press("Enter");
      await page.getByText("Restart AstreaAI to apply the Web privacy controls. No message was sent.", { exact: true }).waitFor();
      assert.equal(await page.locator("textarea").inputValue(), "Search the web for the latest news");
      assert.deepEqual((await calls(page)).filter((call) => call.method === "prompt" || call.method === "new"), []);
      assert.deepEqual(errors, []);
    } finally { await page.close(); }
  });

  test(`Web is off by default, requires consent, and sends an explicit per-message choice (${platform})`, async () => {
    const { page, errors, nativeDialogs } = await openApp(platform);
    try {
      const web = page.getByRole("button", { name: "Web", exact: true });
      assert.equal(await web.getAttribute("aria-pressed"), "false");
      await page.locator("textarea").fill("Keep my draft");
      await web.click();
      const warning = page.getByRole("alertdialog", { name: "Turn on Web?" });
      await warning.waitFor();
      assert.match(await warning.innerText(), /Web searches run outside AstreaAI’s verified private environment/);
      assert.doesNotMatch(await warning.innerText(), /Decodo/i);
      if (platform === "linux") {
        await page.emulateMedia({ colorScheme: "dark" });
        await page.waitForFunction(() => getComputedStyle(document.querySelector("dialog")!).color === "rgb(244, 244, 246)");
        await page.screenshot({ path: "/tmp/axiom-web-consent.png" });
      }
      assert.equal(await page.getByRole("button", { name: "No thanks", exact: true }).evaluate((el) => el === document.activeElement), true);
      await page.getByRole("checkbox", { name: "Don’t show this warning again" }).check();
      await page.getByRole("button", { name: "No thanks", exact: true }).click();
      assert.equal(await web.getAttribute("aria-pressed"), "false");
      assert.equal(await page.locator("textarea").inputValue(), "Keep my draft");
      assert.equal(await page.evaluate(() => Object.keys(localStorage).filter((key) => key.startsWith("axiom.web-warning")).length), 0);
      await web.click();
      await warning.waitFor();
      await page.keyboard.press("Escape");
      await warning.waitFor({ state: "detached" });
      assert.equal(await web.getAttribute("aria-pressed"), "false");
      await web.click();
      await page.getByRole("button", { name: "Yes, I understand", exact: true }).click();
      assert.equal(await web.getAttribute("aria-pressed"), "true");
      await page.getByRole("button", { name: "Send", exact: true }).click();
      await page.waitForFunction(() => (window as unknown as { __deletionTest: { calls: { method: string }[] } }).__deletionTest.calls.some((call) => call.method === "prompt"));
      const flags = () => page.evaluate(() => (window as unknown as { __deletionTest: { calls: { method: string; webEnabled?: boolean }[] } }).__deletionTest.calls.filter((call) => call.method === "prompt").map((call) => call.webEnabled));
      assert.deepEqual(await flags(), [true]);
      assert.equal(await web.getAttribute("aria-pressed"), "true", "welcome opt-in transfers to the created chat");
      await web.click();
      assert.equal(await web.getAttribute("aria-pressed"), "false");
      await page.locator("textarea").fill("No web this time");
      await page.getByRole("button", { name: "Send", exact: true }).click();
      await page.waitForFunction(() => (window as unknown as { __deletionTest: { calls: { method: string }[] } }).__deletionTest.calls.filter((call) => call.method === "prompt").length === 2);
      assert.deepEqual(await flags(), [true, false]);
      await web.click();
      await warning.waitFor(); // Not remembered: every off -> on asks again.
      await page.getByRole("checkbox", { name: "Don’t show this warning again" }).check();
      await page.getByRole("button", { name: "Yes, I understand", exact: true }).click();
      await page.getByRole("button", { name: "New thread", exact: true }).click();
      assert.equal(await web.getAttribute("aria-pressed"), "false", "new chat always starts off");
      await web.click();
      assert.equal(await web.getAttribute("aria-pressed"), "true");
      assert.equal(await warning.count(), 0, "remembering the warning does not enable a new draft without clicking Web");
      if (platform === "linux") {
        await page.reload();
        await web.waitFor();
        assert.equal(await web.getAttribute("aria-pressed"), "false", "a fresh welcome draft always starts off");
        await web.click();
        assert.equal(await web.getAttribute("aria-pressed"), "true");
        assert.equal(await warning.count(), 0, "warning preference survives reload");
      }
      assert.deepEqual(errors, []);
      assert.deepEqual(nativeDialogs, []);
    } finally { await page.close(); }
  });
}

test("an account switch dismisses web consent and never transfers the previous account's preference", async () => {
  const { page, errors } = await openApp();
  try {
    const web = page.getByRole("button", { name: "Web", exact: true });
    await web.click();
    await page.getByRole("alertdialog", { name: "Turn on Web?" }).waitFor();
    await page.evaluate(() => (window as unknown as { __deletionTest: { setAccount: (id: string) => void } }).__deletionTest.setAccount("account-b"));
    await page.getByRole("alertdialog").waitFor({ state: "detached" });
    assert.equal(await web.getAttribute("aria-pressed"), "false");
    await web.click();
    await page.getByRole("alertdialog", { name: "Turn on Web?" }).waitFor();
    await page.getByRole("button", { name: "No thanks", exact: true }).click();
    await page.locator("textarea").fill("Still usable");
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

for (const platform of ["linux", "win32", "darwin"]) {
  test(`Web remembers both on and off per chat across renderer and sidecar restarts (${platform})`, async () => {
    const { page, errors } = await openApp(platform);
    try {
      const web = page.getByRole("button", { name: "Web", exact: true });
      const warning = page.getByRole("alertdialog", { name: "Turn on Web?" });
      const openThread = async () => {
        await page.locator('[data-thread-id="old-thread"]').click();
        await page.locator("[data-chat-scroll]").waitFor();
      };
      const expectWeb = (enabled: boolean) => page.waitForFunction((enabled) =>
        document.querySelector("[data-web-toggle]")?.getAttribute("aria-pressed") === String(enabled), enabled);
      await openThread();
      await expectWeb(false);
      await web.click();
      await page.getByRole("button", { name: "Yes, I understand", exact: true }).click();
      await expectWeb(true);
      assert.equal((await calls(page)).filter((call) => call.method === "prompt").length, 0, "toggle saves without a message");

      await page.reload();
      await web.waitFor();
      await expectWeb(false); // New welcome draft, not an account-wide opt-in.
      await openThread();
      await expectWeb(true);
      assert.equal(await warning.count(), 0, "restoring explicit consent does not re-prompt");
      await page.locator("textarea").fill("Restored Web choice");
      await page.getByRole("button", { name: "Send", exact: true }).click();
      await page.waitForFunction(() => (window as any).__deletionTest.calls.some((call: any) => call.method === "prompt" && call.webEnabled === true));

      await page.evaluate(() => (window as any).__deletionTest.setRuntime("restarted-runtime", false));
      await page.getByRole("region", { name: "Chat preparation", exact: true }).waitFor();
      assert.equal(await web.count(), 0, "a disconnected runtime has no composer or Web control");
      await page.evaluate(() => (window as any).__deletionTest.setRuntime("restarted-runtime"));
      await expectWeb(true);
      await page.evaluate(() => (window as any).__deletionTest.setAccount("another-account"));
      await expectWeb(false);
      await page.evaluate(() => (window as any).__deletionTest.setAccount("test-account"));
      await expectWeb(true);

      await web.click();
      await expectWeb(false); // Persist off without sending another message.
      await page.reload();
      await web.waitFor();
      await openThread();
      await expectWeb(false);
      await page.locator("textarea").fill("Restored off choice");
      await page.getByRole("button", { name: "Send", exact: true }).click();
      await page.waitForFunction(() => (window as any).__deletionTest.calls.some((call: any) => call.method === "prompt" && call.webEnabled === false));
      await web.click();
      await warning.waitFor(); // No warning-checkbox opt-in was saved above.
      await page.getByRole("button", { name: "No thanks", exact: true }).click();
      await expectWeb(false);
      assert.deepEqual(errors, []);
    } finally { await page.close(); }
  });
}

test("saved Web choices from the welcome draft stay with its new thread and are removed on deletion", async () => {
  const { page, errors } = await openApp();
  try {
    const web = page.getByRole("button", { name: "Web", exact: true });
    await web.click();
    await page.getByRole("button", { name: "Yes, I understand", exact: true }).click();
    await page.locator("textarea").fill("Create with Web on");
    await page.getByRole("button", { name: "Send", exact: true }).click();
    await page.waitForFunction(() => (window as any).__deletionTest.calls.some((call: any) => call.method === "prompt"));
    assert.equal(await page.evaluate(() => localStorage.getItem('axiom.thread-web.v1:["test-account","new-thread"]')), "enabled");
    assert.equal(await page.evaluate(() => localStorage.getItem('axiom.thread-web.v1:["test-account","new"]')), null);
    await page.getByRole("button", { name: "New thread", exact: true }).click();
    assert.equal(await web.getAttribute("aria-pressed"), "false");
    await page.locator('[data-thread-id="new-thread"]').click();
    await page.waitForFunction(() => document.querySelector("[data-web-toggle]")?.getAttribute("aria-pressed") === "true");
    await page.locator('[data-thread-id="new-thread"]').click({ button: "right" });
    await page.getByRole("menuitem", { name: "Delete", exact: true }).click();
    await page.getByRole("alertdialog").getByRole("button", { name: "Delete thread", exact: true }).click();
    await page.waitForFunction(() => localStorage.getItem('axiom.thread-web.v1:["test-account","new-thread"]') === null);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("Web storage failures never silently enable Web or claim an opt-out was saved", async () => {
  const { page, errors } = await openApp();
  try {
    const web = page.getByRole("button", { name: "Web", exact: true });
    await page.locator('[data-thread-id="old-thread"]').click();
    await page.locator("[data-chat-scroll]").waitFor();
    await page.evaluate(() => {
      const setItem = Storage.prototype.setItem;
      Object.assign(window, { __restoreWebStorage: () => { Storage.prototype.setItem = setItem; } });
      Storage.prototype.setItem = () => { throw new Error("Storage full"); };
    });
    await web.click();
    await page.getByRole("button", { name: "Yes, I understand", exact: true }).click();
    await page.getByText("Web could not be saved and remains off. Please try again.", { exact: true }).waitFor();
    assert.equal(await web.getAttribute("aria-pressed"), "false");
    await page.evaluate(() => (window as any).__restoreWebStorage());
    await web.click();
    await page.getByRole("button", { name: "Yes, I understand", exact: true }).click();
    assert.equal(await web.getAttribute("aria-pressed"), "true");
    await page.evaluate(() => { Storage.prototype.setItem = () => { throw new Error("Storage full"); }; });
    await web.click();
    await page.getByText("Web is off, but could not be saved. It may turn back on after restarting.", { exact: true }).waitFor();
    assert.equal(await web.getAttribute("aria-pressed"), "false");
    await page.evaluate(() => (window as any).__restoreWebStorage());
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("usage distinguishes a failed partial request, exact turn totals, and auxiliary charges", async () => {
  const { page, errors } = await openApp();
  try {
    await page.locator('[data-thread-id="old-thread"]').click();
    await page.locator("textarea").waitFor();
    await page.evaluate(() => {
      const base = { providerId:"near", modelId:"test-model", purpose:"conversation", turnId:"t",
        state:"completed", completeness:"final", settled:true, responseVerified:true,
        startedAtMs:"1000", finishedAtMs:"2000", contextWindowTokens:1000000, autoCompactThresholdTokens:850000,
        inputTokens:"77326", outputTokens:"266", costMicrousd:"1000" };
      (window as any).__deletionTest.setRequestUsage([
        { ...base, requestId:"a".repeat(32) },
        { ...base, requestId:"b".repeat(32), inputTokens:"81173", outputTokens:"3495", costMicrousd:"9285",
          state:"failed", completeness:"partial", responseVerified:false, startedAtMs:"2100", finishedAtMs:"4000" },
        { ...base, requestId:"c".repeat(32), purpose:"title", turnId:null, inputTokens:"10", outputTokens:"5", costMicrousd:"100" },
      ]);
    });
    await page.locator("[data-context-usage]").hover();
    const tooltip = page.getByRole("dialog", { name: "Usage", exact: true });
    await tooltip.waitFor();
    assert.doesNotMatch(await tooltip.innerText(), /This reply|158,499|Titles/);
    const trigger = page.getByRole("button", { name: "Usage", exact: true });
    await trigger.focus();
    await page.keyboard.press("Tab");
    const details = tooltip.getByText("Details", { exact: true });
    assert.equal(await details.evaluate(element => element === document.activeElement), true);
    await page.keyboard.press("Enter");
    const text = await tooltip.innerText();
    assert.match(text, /Partial request usage/);
    assert.match(text, /84,668 of 1,000,000 tokens/);
    assert.match(text, /Model requests\s+2\s+Input\s+158,499\s+Output\s+3,761\s+Cost\s+\$0\.010285\s+Time\s+3s/);
    assert.doesNotMatch(text, /pending/);
    assert.match(text, /Titles\s+\$0\.000100/);
    await page.keyboard.press("Escape");
    await tooltip.waitFor({ state: "detached" });
    assert.equal(await trigger.evaluate(element => element === document.activeElement), true);
    await trigger.click();
    await tooltip.waitFor();
    assert.doesNotMatch(await tooltip.innerText(), /This reply|158,499|Titles/);
    await page.locator("textarea").click();
    await tooltip.waitFor({ state: "detached" });
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

for (const platform of ["linux", "win32", "darwin"]) {
  test(`context ring replaces shortcut hint and exposes live usage on hover and focus (${platform})`, async () => {
    const { page, errors } = await openApp(platform);
    try {
      const indicator = page.locator("[data-context-usage]");
      await indicator.waitFor();
      assert.equal(await indicator.innerText(), "");
      assert.doesNotMatch(await page.locator(".composer-shell").innerText(), /Ctrl|⌘|↵/);
      await page.locator('[data-thread-id="old-thread"]').click();
      await page.locator("textarea").waitFor();
      assert.equal(await indicator.innerText(), "");
      const setUsage = (total: number, modelId = "test-model") => page.evaluate((usage) => (window as any).__deletionTest.setContextUsage(usage), {
        inputTokens: total - 1_000, outputTokens: 1_000, modelId,
        reportedAt: "2026-09-07T00:00:00Z", contextWindowTokens: 100_000, autoCompactThresholdTokens: 85_000,
      });
      await setUsage(76_000);
      await page.waitForFunction(() => document.querySelector("[data-context-usage]")?.getAttribute("aria-valuenow") === "76");
      await indicator.hover();
      const tooltip = page.getByRole("dialog", { name: "Usage", exact: true });
      await tooltip.waitFor();
      assert.equal(await indicator.getAttribute("aria-label"), "Usage");
      assert.equal(await tooltip.getByText("Usage", { exact: true }).count(), 1);
      assert.doesNotMatch(await tooltip.innerText(), /Last reported usage|Provider counts from|Edits and compaction/);
      assert.match(await tooltip.innerText(), /76,000 of 100,000 tokens/);
      assert.doesNotMatch(await tooltip.innerText(), /75,000 input|1,000 output/);
      assert.doesNotMatch(await tooltip.innerText(), /About |Estimated/);
      assert.match(await tooltip.innerText(), /76% used/);
      assert.match(await tooltip.innerText(), /85,000 tokens \(85%\)/);
      const tooltipBox = await tooltip.boundingBox();
      assert.ok(tooltipBox && tooltipBox.x >= 0 && tooltipBox.y >= 0 && tooltipBox.x + tooltipBox.width <= 1320);
      // Moving onto the tooltip keeps it open; it contains no OS/native dialog.
      await tooltip.hover();
      assert.equal(await tooltip.isVisible(), true);
      await page.locator("textarea").hover();
      await tooltip.waitFor({ state: "detached" });
      await page.getByRole("button", { name: "Usage", exact: true }).focus();
      await tooltip.waitFor();
      await page.getByRole("button", { name: "Usage", exact: true }).press("Escape");
      await tooltip.waitFor({ state: "detached" });
      await page.getByRole("button", { name: "Usage", exact: true }).blur();
      await page.getByRole("button", { name: "Usage", exact: true }).focus();
      await page.locator("textarea").fill("Unsent changes");
      await page.evaluate(() => (window as any).__deletionTest.setTimeline([{ id: "compact", kind: "activity", text: "Context compacted" }], true));
      assert.equal(await indicator.getAttribute("aria-valuenow"), "76");
      await indicator.hover();
      await tooltip.waitFor();
      assert.doesNotMatch(await tooltip.innerText(), /Provider counts from|Edits and compaction|Updates when the current request finishes/);
      await setUsage(3_000); // new provider report after compaction
      await page.getByText("3,000 of 100,000 tokens", { exact: true }).waitFor();
      assert.equal(await indicator.getAttribute("aria-valuenow"), "3");
      await page.evaluate(() => (window as any).__deletionTest.setTimeline([]));
      await setUsage(76_000, "previous-model");
      // Finishing the turn removes Stop beside a nonempty draft, moving the
      // meter away from the pointer. Hover its new position explicitly.
      await indicator.hover();
      await page.getByText("Reported for previous-model", { exact: true }).waitFor();
      if (platform === "linux") {
        await setUsage(76_000);
        await page.evaluate(() => { document.documentElement.dataset.theme = "dark"; });
        await page.waitForTimeout(350); // allow the theme's color transition to settle
        await page.screenshot({ path: "/tmp/axiom-context-usage.png" });
      }
      await page.getByRole("button", { name: "New thread", exact: true }).click();
      assert.equal(await indicator.innerText(), "");
      await page.locator("textarea").fill("Composer still works");
      assert.deepEqual(errors, []);
    } finally { await page.close(); }
  });

  test(`fetches and errors show readable, non-expandable summaries (${platform})`, async () => {
    const { page, errors } = await openApp(platform);
    try {
      await page.locator('[data-thread-id="old-thread"]').click();
      await page.locator("textarea").waitFor();
      const fetch = (id: string, url: string, status: string, output: string): ClientTimelineItem => ({
        id, turnId: "turn", kind: "tool", text: "fetch_url", status, tool: {
          callId: id, title: "fetch_url", name: "fetch_url", kind: "fetch", status,
          input: { url }, locations: [], content: [{ type: "text", text: output }],
        },
      });
      const timeline = [
        fetch("ok", "https://en.wikipedia.org/wiki/UTC", "completed", '{"content":"RAW_FETCHED_HTML_AND_SCRIPT"}'),
        fetch("blocked", "https://www.timeanddate.com/time/time-zones-interesting.html", "failed", "tool error: fetch returned HTTP 403 Forbidden"),
        fetch("missing", "https://example.com/missing", "failed", "tool error: fetch returned HTTP 404 Not Found"),
        fetch("timeout", "https://example.com/slow", "failed", "tool error: operation timed out"),
        { id: "search", turnId: "turn", kind: "tool", text: "web_search", status: "in_progress", tool: {
          callId: "search", name: "web_search", title: "web_search", kind: "search", status: "in_progress",
          input: { query: "time zones" }, locations: [], content: [],
        } } as ClientTimelineItem,
      ];
      const setTimeline = (items: ClientTimelineItem[]) => page.evaluate((items) => (window as any).__deletionTest.setTimeline(items), items);
      await setTimeline(timeline);
      await page.getByText("Fetched en.wikipedia.org/wiki/UTC", { exact: true }).waitFor();
      await page.getByText("Blocked by website: www.timeanddate.com/time/time-zones-interesting.html", { exact: true }).waitFor();
      await page.getByText("Page not found: example.com/missing", { exact: true }).waitFor();
      await page.getByText("Request timed out: example.com/slow", { exact: true }).waitFor();
      for (const id of ["ok", "blocked", "missing", "timeout"]) {
        const row = page.locator(`[data-tool-call-id="${id}"]`);
        assert.equal(await row.locator("button, pre, [aria-expanded]").count(), 0);
        await row.click();
        assert.equal(await row.locator("pre").count(), 0);
      }
      assert.doesNotMatch(await page.locator(".chat-timeline").innerText(), /RAW_FETCHED|tool error:|HTTP 403|Forbidden/);
      // An already-expanded running tool must drop its raw details on failure.
      await page.getByRole("button", { name: /Searching the web for “time zones”/ }).click();
      await page.locator('[data-tool-call-id="search"] pre').waitFor();
      timeline[4]!.status = "failed";
      timeline[4]!.tool!.status = "failed";
      timeline[4]!.tool!.content = [{ type: "text", text: "Search limit reached (60 per minute per account). Retry after 20 seconds." }];
      await setTimeline(timeline);
      await page.getByText("Search limit reached: Web search for “time zones”", { exact: true }).waitFor();
      assert.equal(await page.locator(".chat-timeline button, .chat-timeline pre, .chat-timeline [aria-expanded]").count(), 0);
      if (platform === "linux") {
        await page.emulateMedia({ colorScheme: "dark" });
        await page.evaluate(() => document.getAnimations().forEach((animation) => animation.finish()));
        await page.screenshot({ path: "/tmp/axiom-readable-tools.png" });
      }
      assert.deepEqual(errors, []);
    } finally { await page.close(); }
  });

  test(`inline tools remain compact, chronological, and keyboard-expandable (${platform})`, async () => {
    const { page, errors } = await openApp(platform);
    try {
      await page.locator('[data-thread-id="old-thread"]').click();
      await page.locator("textarea").waitFor();
      const text = (id: string, content: string): ClientTimelineItem => ({
        id, turnId: "turn", kind: "assistant", text: content, status: "completed", terminalVerified: true,
      });
      const tool = (id: string, query: string): ClientTimelineItem => ({
        id, turnId: "turn", kind: "tool", text: "web_search", status: "completed", tool: {
          callId: id, title: "web_search", name: "web_search", kind: "search", status: "completed",
          input: { query }, locations: [], content: [{ type: "text", text: JSON.stringify({ results: [
            { title: "Current news — source article", url: "https://example.com/news", snippet: "A short summary of the latest headlines." },
            { title: "<script>unsafe()</script>", url: "javascript:alert(1)" },
          ] }) }],
        },
      });
      const timeline = [
        { ...text("user", "What's in the news?"), kind: "user" as const },
        text("intro", "Let me check the web for that:"),
        tool("search-1", "current news"), tool("search-2", "current news source confirmation"),
        text("answer", "The current news is xyz. Here are the details from the sources above."),
      ];
      await page.evaluate((timeline) => {
        (window as unknown as { __deletionTest: { setTimeline: (items: ClientTimelineItem[], running?: boolean) => void } }).__deletionTest.setTimeline(timeline);
      }, timeline);
      const cards = page.locator('[data-timeline-kind="tool"]');
      await cards.nth(1).waitFor();
      await page.evaluate(() => document.getAnimations().forEach((animation) => animation.finish()));
      assert.deepEqual(await page.locator(".chat-timeline > [data-timeline-kind]").evaluateAll((nodes) => nodes.map((node) => node.getAttribute("data-timeline-kind"))), [
        "user", "assistant", "tool", "tool", "assistant",
      ]);
      const first = (await cards.nth(0).boundingBox())!;
      const second = (await cards.nth(1).boundingBox())!;
      assert.ok(first.height >= 28 && first.height <= 34, `compact tool height ${first.height}`);
      assert.ok(second.y - first.y - first.height <= 3, "adjacent tools only have a 2px gap");
      assert.equal(await page.getByRole("button", { name: "Copy", exact: true }).count(), 1);
      const search = page.getByRole("button", { name: "Searched the web for “current news”; show details", exact: true });
      await search.focus();
      await page.keyboard.press("Enter");
      assert.equal(await search.getAttribute("aria-expanded"), "true");
      const source = page.getByRole("link", { name: "Current news — source article" });
      await source.waitFor();
      assert.equal(await source.getAttribute("href"), "https://example.com/news");
      assert.equal(await page.getByRole("link", { name: /unsafe/ }).count(), 0);
      if (platform === "linux") {
        await page.emulateMedia({ colorScheme: "dark" });
        await page.waitForFunction(() => {
          const button = document.querySelector('[data-tool-call-id="search-1"] button');
          return button && getComputedStyle(button).color === "rgb(180, 180, 186)";
        });
        await search.evaluate((element) => (element as HTMLElement).blur());
        await page.evaluate(() => document.getAnimations().forEach((animation) => animation.finish()));
        await page.screenshot({ path: "/tmp/axiom-inline-tools.png" });
      }
      await search.focus();
      await page.keyboard.press("Space");
      assert.equal(await search.getAttribute("aria-expanded"), "false");
      assert.equal(await source.count(), 0);
      // Tool-only running phase owns the indicator, without a stale blank reply.
      const running = timeline.slice(0, 3);
      running[1] = { ...text("placeholder", ""), status: "in_progress" };
      running[2]!.tool!.status = "in_progress";
      await page.evaluate((timeline) => {
        (window as unknown as { __deletionTest: { setTimeline: (items: ClientTimelineItem[], running: boolean) => void } }).__deletionTest.setTimeline(timeline, true);
      }, running);
      await page.getByRole("button", { name: /Searching the web for/ }).waitFor();
      assert.equal(await page.getByText("Generating", { exact: true }).count(), 0);
      assert.deepEqual(errors, []);
    } finally { await page.close(); }
  });
}

test("right-click menus dismiss outside, on Escape/Tab, scroll, and replacement without selecting rows", async () => {
  const { page, errors, nativeDialogs } = await openApp();
  try {
    const thread = page.locator('[data-thread-id="old-thread"]');
    const folder = page.locator('[data-folder-id="folder"]');
    await thread.click({ button: "right" });
    assert.equal(await page.getByRole("menu", { name: "Thread actions" }).count(), 1);
    assert.deepEqual(await page.getByRole("menuitem").allTextContents(), ["Rename", "Delete"]);
    assert.deepEqual(await calls(page), [], "right click must not load a thread");
    await page.locator("textarea").click();
    await page.getByRole("menu").waitFor({ state: "detached" });
    await assertComposerFocused(page);
    await thread.click({ button: "right" });
    await folder.click({ button: "right" });
    assert.equal(await page.getByRole("menu").count(), 1);
    assert.equal(await page.getByRole("menu", { name: "Folder actions" }).count(), 1);
    assert.deepEqual(await calls(page), [], "right click must not toggle a folder");
    await page.keyboard.press("Escape");
    await page.getByRole("menu").waitFor({ state: "detached" });
    assert.equal(await folder.evaluate((element) => element === document.activeElement), true);
    await page.keyboard.press("Shift+F10");
    await page.getByRole("menu").waitFor();
    await page.keyboard.press("ArrowUp");
    assert.equal(await page.evaluate(() => document.activeElement?.textContent), "Delete");
    await page.keyboard.press("Home");
    assert.equal(await page.evaluate(() => document.activeElement?.textContent), "Rename");
    await page.keyboard.press("Tab");
    await page.getByRole("menu").waitFor({ state: "detached" });
    await thread.click({ button: "right" });
    await page.locator("aside").dispatchEvent("scroll");
    await page.getByRole("menu").waitFor({ state: "detached" });
    await thread.evaluate((element) => element.dispatchEvent(new MouseEvent("contextmenu", {
      bubbles: true, cancelable: true, clientX: 1318, clientY: 898, button: 2,
    })));
    const box = (await page.getByRole("menu").boundingBox())!;
    assert.ok(box.x >= 8 && box.x + box.width <= 1312 && box.y + box.height <= 892, `menu stays inside viewport: ${JSON.stringify(box)}`);
    await page.keyboard.press("Escape");
    await folder.dblclick();
    assert.equal(await page.locator("aside input").count(), 1, "no double-click rename input (only search)");
    assert.equal(await page.getByRole("dialog").count(), 0);
    assert.equal(await page.getByRole("button", { name: "Delete folder", exact: true }).count(), 0);
    assert.deepEqual(errors, []);
    assert.deepEqual(nativeDialogs, []);
  } finally { await page.close(); }
});

test("thread actions appear on row hover or keyboard focus and stay visible in the open menu", async () => {
  const { page, errors } = await openApp("win32");
  try {
    await page.evaluate(() => (window as any).__deletionTest.setOrdering([
      { id: "Existing thread", lastMessageAt: null, folder: "Newer" },
      { id: "Another thread", lastMessageAt: null, folder: null },
    ]));
    const thread = page.locator('[data-thread-id="Existing thread"]');
    const actions = page.getByRole("button", { name: "Actions for Existing thread", exact: true });
    const otherActions = page.getByRole("button", { name: "Actions for Another thread", exact: true });
    const menu = page.getByRole("menu", { name: "Thread actions" });
    const showsActions = () => actions.evaluate(button => button.checkVisibility({ opacityProperty: true }));
    const outside = page.getByRole("textbox", { name: "Search threads" });
    await outside.hover();
    assert.equal(await showsActions(), false);
    await thread.hover();
    assert.equal(await showsActions(), true);
    assert.equal(await otherActions.evaluate(button => button.checkVisibility({ opacityProperty: true })), false);
    await outside.hover();
    assert.equal(await showsActions(), false);
    await thread.hover();
    await actions.click();
    await menu.waitFor();
    await menu.getByRole("menuitem", { name: "Rename" }).hover();
    assert.equal(await showsActions(), true);
    assert.equal(await actions.getAttribute("aria-expanded"), "true");
    assert.deepEqual(await menu.getByRole("menuitem").allTextContents(), ["Rename", "Delete"]);
    await actions.click();
    await menu.waitFor({ state: "detached" });
    assert.equal(await actions.getAttribute("aria-expanded"), "false");
    await outside.hover();
    await thread.focus();
    await page.keyboard.press("Tab");
    assert.ok(await actions.evaluate(button => button === document.activeElement));
    assert.equal(await showsActions(), true);
    await page.keyboard.press("Enter");
    await menu.waitFor();
    assert.equal(await page.evaluate(() => document.activeElement?.textContent), "Rename");
    await page.keyboard.press("Escape");
    assert.ok(await actions.evaluate(button => button === document.activeElement));
    await actions.click();
    await menu.getByRole("menuitem", { name: "Rename" }).click();
    const dialog = page.getByRole("dialog", { name: "Rename thread" });
    assert.equal(await dialog.getByRole("textbox", { name: "Name" }).inputValue(), "Existing thread");
    assert.deepEqual(await calls(page), []);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("thread actions can be tapped on a device without hover", async () => {
  const { page } = await openApp();
  try {
    const session = await page.context().newCDPSession(page);
    await session.send("Emulation.setTouchEmulationEnabled", { enabled: true });
    await page.waitForFunction(() => matchMedia("(hover: none)").matches);
    const actions = page.getByRole("button", { name: "Actions for Existing thread" });
    assert.ok(await actions.evaluate(button => button.checkVisibility({ opacityProperty: true })));
    const box = (await actions.boundingBox())!;
    await session.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{ x: box.x + box.width / 2, y: box.y + box.height / 2 }] });
    await session.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
    await page.getByRole("menu", { name: "Thread actions" }).waitFor();
    assert.deepEqual(await calls(page), []);
  } finally { await page.close(); }
});

for (const kind of ["thread", "folder"] as const) {
  test(`${kind} right-click rename saves, validates, cancels, and recovers from failure`, async () => {
    const { page, errors, nativeDialogs } = await openApp();
    try {
      const row = page.locator(kind === "thread" ? '[data-thread-id="old-thread"]' : '[data-folder-id="folder"]');
      if (kind === "thread") await row.click();
      await page.locator("textarea").fill("Keep my draft");
      const openRename = async () => {
        await row.click({ button: "right" });
        await page.getByRole("menuitem", { name: "Rename", exact: true }).click();
        await page.getByRole("dialog", { name: `Rename ${kind}` }).waitFor();
        assert.equal(await page.getByRole("menu").count(), 0);
      };
      await openRename();
      const input = page.getByRole("textbox", { name: "Name", exact: true });
      assert.equal(await input.inputValue(), kind === "thread" ? "Existing thread" : "Test folder");
      assert.equal(await input.evaluate((element: HTMLInputElement) => element.selectionEnd! - element.selectionStart!), (await input.inputValue()).length);
      await page.keyboard.press("Shift+Tab");
      assert.equal(await page.evaluate(() => document.activeElement?.textContent), "Save");
      await page.keyboard.press("Tab");
      assert.equal(await input.evaluate((element) => element === document.activeElement), true);
      await input.fill("Do not save");
      await page.keyboard.press("Escape");
      await assertComposerFocused(page);
      assert.equal((await calls(page)).filter((call) => call.method.startsWith("rename")).length, 0);
      await openRename();
      await input.fill("  ");
      assert.equal(await page.getByRole("button", { name: "Save", exact: true }).isDisabled(), true);
      await input.fill("🔒".repeat(130));
      assert.equal(await page.getByRole("button", { name: "Save", exact: true }).isDisabled(), true);
      await input.fill("  Renamed item  ");
      await page.evaluate(() => (window as any).__deletionTest.failRename(true));
      await page.getByRole("button", { name: "Save", exact: true }).click();
      await page.getByRole("alert").getByText("Rename test failure").waitFor();
      await page.evaluate(() => (window as any).__deletionTest.failRename(false));
      await page.getByRole("button", { name: "Save", exact: true }).click();
      await page.getByRole("dialog").waitFor({ state: "detached" });
      assert.equal(await row.innerText(), "Renamed item");
      await assertComposerFocused(page);
      assert.equal(await page.locator("textarea").inputValue(), "Keep my draft");
      assert.deepEqual((await calls(page)).filter((call) => call.method.startsWith("rename")), [0, 1].map(() => ({
        method: kind === "thread" ? "renameThread" : "renameFolder", id: kind === "thread" ? "old-thread" : "folder", text: "Renamed item",
      })));
      assert.deepEqual(errors, []);
      assert.deepEqual(nativeDialogs, []);
    } finally { await page.close(); }
  });
}

for (const platform of ["linux", "win32", "darwin"]) {
  test(`IME candidate confirmation preserves the draft until a separate Enter (${platform})`, async () => {
    const { page, errors } = await openApp(platform);
    try {
      const input = page.locator("textarea");
      await input.fill("日本語の下書き");
      for (const composing of [
        { isComposing: true, keyCode: 13 },
        // Some IMEs report the confirming key after compositionend.
        { isComposing: false, keyCode: 229 },
      ]) {
        const prevented = await input.evaluate((element, state) => {
          const event = new KeyboardEvent("keydown", {
            key: "Enter", code: "Enter", bubbles: true, cancelable: true, ...state,
          });
          element.dispatchEvent(event);
          return event.defaultPrevented;
        }, composing);
        assert.equal(prevented, false, "candidate confirmation must reach the input method");
        assert.equal(await input.inputValue(), "日本語の下書き");
        assert.equal((await calls(page)).some((call) => call.method === "new" || call.method === "prompt"), false);
      }
      await input.press("Shift+Enter");
      assert.equal(await input.inputValue(), "日本語の下書き\n");
      await input.press("Enter");
      await page.waitForFunction(() => (window as any).__deletionTest.calls.some((call: any) => call.method === "prompt"));
      const prompts = (await calls(page)).filter((call) => call.method === "prompt");
      assert.equal(prompts.length, 1);
      assert.equal(prompts[0]!.text, "日本語の下書き");
      assert.deepEqual(errors, []);
    } finally { await page.close(); }
  });

  test(`${platform} layout: open, delete, new thread, click, type, and submit`, async () => {
    const { page, errors, nativeDialogs } = await openApp(platform);
    try {
      await openDeleteDialog(page);
      await page.getByRole("alertdialog").getByRole("button", { name: "Delete thread", exact: true }).click();
      await page.getByRole("alertdialog").waitFor({ state: "detached" });
      await assertComposerFocused(page);
      await page.getByRole("button", { name: "New thread", exact: true }).click();
      await page.locator("textarea").click();
      await page.keyboard.type("Typing after deletion");
      assert.equal(await page.locator("textarea").inputValue(), "Typing after deletion");
      await page.keyboard.press("Enter");
      await page.waitForFunction(() => (window as any).__deletionTest.calls.some((call: any) => call.method === "prompt"));
      const recorded = await calls(page);
      assert.equal(recorded.filter((call) => call.method === "delete").length, 1);
      assert.equal(recorded.filter((call) => call.method === "load").length, 1, "deleted thread must not reload");
      assert.deepEqual(recorded.find((call) => call.method === "prompt"), { method: "prompt", id: "new-thread", text: "Typing after deletion", webEnabled: false });
      assert.deepEqual(errors, []);
      assert.deepEqual(nativeDialogs, [], "must not invoke OS confirmation dialogs");
    } finally { await page.close(); }
  });
}

for (const cancelWith of ["button", "Escape"]) {
  test(`cancel using ${cancelWith} preserves the draft, restores input, and never starts deletion`, async () => {
    const { page, errors, nativeDialogs } = await openApp();
    try {
      await page.getByRole("button", { name: "Viewed Existing thread", exact: true }).click();
      await page.locator("textarea").fill("Keep this draft");
      await page.locator('[data-thread-id="old-thread"]').click({ button: "right" });
      await page.getByRole("menuitem", { name: "Delete", exact: true }).click();
      const dialog = page.getByRole("alertdialog");
      await dialog.waitFor();
      assert.equal(await page.evaluate(() => document.activeElement?.textContent), "Cancel");
      await page.keyboard.press("Shift+Tab");
      assert.equal(await page.evaluate(() => document.activeElement?.textContent), "Delete thread");
      await page.keyboard.press("Tab");
      assert.equal(await page.evaluate(() => document.activeElement?.textContent), "Cancel");
      if (cancelWith === "button") await dialog.getByRole("button", { name: "Cancel" }).click();
      else await page.keyboard.press("Escape");
      await dialog.waitFor({ state: "detached" });
      await assertComposerFocused(page);
      await page.keyboard.type(" still editable");
      assert.equal(await page.locator("textarea").inputValue(), "Keep this draft still editable");
      assert.equal((await calls(page)).filter((call) => ["preview", "delete"].includes(call.method)).length, 0);
      assert.deepEqual(errors, []);
      assert.deepEqual(nativeDialogs, []);
    } finally { await page.close(); }
  });
}

test("deletion failure leaves the new-thread composer usable and the old thread available", async () => {
  const { page, errors, nativeDialogs } = await openApp("linux", true);
  try {
    await openDeleteDialog(page);
    await page.getByRole("alertdialog").getByRole("button", { name: "Delete thread", exact: true }).click();
    await page.getByText("Deletion test failure", { exact: true }).waitFor();
    await assertComposerFocused(page);
    await page.keyboard.type("Still works");
    assert.equal(await page.locator("textarea").inputValue(), "Still works");
    assert.equal((await calls(page)).filter((call) => call.method === "load").length, 1);
    await page.getByRole("button", { name: "Viewed Existing thread", exact: true }).click();
    await page.locator("textarea").fill("Old thread works too");
    assert.deepEqual(errors, []);
    assert.deepEqual(nativeDialogs, []);
  } finally { await page.close(); }
});

test("folder deletion uses the same modal without deleting its threads or blocking the draft", async () => {
  const { page, errors, nativeDialogs } = await openApp();
  try {
    await page.locator("textarea").fill("Folder draft");
    await page.locator('[data-folder-id="folder"]').click({ button: "right" });
    await page.getByRole("menuitem", { name: "Delete", exact: true }).click();
    await page.getByRole("alertdialog").getByRole("button", { name: "Delete folder", exact: true }).click();
    await assertComposerFocused(page);
    await page.keyboard.type(" remains editable");
    assert.equal(await page.locator("textarea").inputValue(), "Folder draft remains editable");
    await page.getByRole("button", { name: "Viewed Existing thread", exact: true }).waitFor();
    // Editing the preserved draft may prewarm verification without touching threads.
    assert.deepEqual(await calls(page), [
      { method: "deleteFolder", id: "folder" },
    ]);
    assert.deepEqual(errors, []);
    assert.deepEqual(nativeDialogs, []);
  } finally { await page.close(); }
});

test("dollar amounts preserve prose and formatting alongside streamed LaTeX", async () => {
  const { page, errors } = await openApp();
  try {
    await page.getByRole("button", { name: "Viewed Existing thread", exact: true }).click();
    const reply = async (text: string) => page.evaluate((text) => (window as any).__deletionTest.setReply(text), text);
    const prose = "Almost true, but a bit generous. The budget remains in the **high-$8–10 billion** range, hovering just under or around $10bn depending on the accounting period. It is **not dramatically above $10bn**.";
    for (const partial of ["Cost: $5 and $", "Cost: $5 and $10.", prose]) {
      await reply(partial);
      await page.locator(".markdown-prose").getByText(partial.startsWith("Cost:") ? partial : "high-$8–10 billion", { exact: false }).waitFor();
      assert.equal(await page.locator(".katex").count(), 0);
    }
    assert.equal(await page.locator(".markdown-prose strong").first().innerText(), "high-$8–10 billion");
    assert.equal(await page.locator(".markdown-prose strong").last().innerText(), "not dramatically above $10bn");
    assert.match(await page.locator(".markdown-prose").innerText(), /around \$10bn depending on the accounting period/);
    await reply(prose + String.raw` The equation is $E = mc^2$.`);
    await page.locator(".katex").waitFor();
    assert.equal(await page.locator(".katex").count(), 1);
    assert.equal(await page.locator(".katex-error").count(), 0);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("LaTeX renders in the real chat with local fonts, safe streamed updates, and scrollable wide equations", async () => {
  const { page, errors } = await openApp();
  const remoteRequests: string[] = [];
  page.on("request", (request) => {
    if (!request.url().startsWith(origin)) remoteRequests.push(request.url());
  });
  const reply = async (text: string) => page.evaluate((text) => (window as any).__deletionTest.setReply(text), text);
  try {
    await page.getByRole("button", { name: "Viewed Existing thread", exact: true }).click();
    await page.locator("textarea").waitFor();
    await reply(String.raw`Energy $E = mc^2$. Matrix:

$$
\begin{bmatrix}1 & 2 \\ 3 & 4\end{bmatrix}
$$`);
    await page.locator(".katex-display").waitFor();
    assert.equal(await page.locator(".katex").count(), 2);
    assert.equal(await page.locator(".katex-error").count(), 0);
    assert.equal(await page.evaluate(async () => {
      await document.fonts.ready;
      return (await document.fonts.load("16px KaTeX_Main")).length > 0;
    }), true, "KaTeX fonts must load from the app bundle");
    const box = await page.locator(".katex-display").boundingBox();
    assert.ok(box && box.height > 30 && box.height < 200, "matrix must be visibly typeset");
    for (const theme of ["light", "dark"]) {
      await page.evaluate((theme) => { document.documentElement.dataset.theme = theme; }, theme);
      assert.equal(await page.locator(".katex").first().evaluate((node) => getComputedStyle(node).color),
        await page.locator(".markdown-prose").evaluate((node) => getComputedStyle(node).color));
    }
    for (const partial of [String.raw`Working $\frac{1}{`, String.raw`Working $\frac{1}{$`, String.raw`Working $\frac{1}{2}$`]) {
      await reply(partial);
      await page.getByText("Working", { exact: false }).first().waitFor();
    }
    await reply(`$$\n${"a + ".repeat(150)}z\n$$`);
    await page.locator(".katex-display").waitFor();
    assert.equal(await page.locator(".katex-display").evaluate((node) => node.scrollWidth > node.clientWidth), true);
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), true);
    assert.deepEqual(remoteRequests, []);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

async function openAccountScreen(page: Page, name: "Settings" | "Billing") {
  await page.getByRole("button", { name: "Account menu", exact: true }).click();
  await page.getByRole("menuitem", { name: name === "Settings" ? "Settings" : /^Billing/ }).click();
  await page.getByRole("region", { name, exact: true }).waitFor();
}

test("Chats omits the paused Chutes pilot even with an older preload", async () => {
  const { page, errors } = await openApp();
  try {
    await page.evaluate(() => {
      Object.assign(window.axiomDesktop.agent, {
        imageRouting: async () => false,
        setImageRouting: async () => {},
      });
    });
    await openAccountScreen(page, "Settings");
    await page.getByRole("tab", { name: "Chats", exact: true }).click();
    const panel = page.getByRole("tabpanel", { name: "Chats", exact: true });
    await panel.getByRole("button", { name: "Clear all chats…", exact: true }).waitFor();
    assert.equal(await panel.getByText(/Chutes/i).count(), 0);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("Desktop follows the system language on launch and remembers an explicit choice", async () => {
  const { page, errors } = await openApp("darwin");
  try {
    const draft = page.getByPlaceholder("Ask anything");
    await draft.fill("下書きはそのまま");
    await openAccountScreen(page, "Settings");
    await page.getByRole("combobox", { name: "Language" }).selectOption("ja");
    await page.getByRole("tab", { name: "外観", exact: true }).waitFor();
    assert.equal(await page.locator("html").getAttribute("lang"), "ja");
    await page.getByRole("button", { name: "戻る", exact: true }).click();
    const localizedDraft = page.getByPlaceholder("何でも聞いてください");
    await localizedDraft.waitFor();
    assert.equal(await localizedDraft.inputValue(), "下書きはそのまま");
    await page.getByRole("button", { name: "新しいチャット", exact: true }).waitFor();

    await page.reload();
    await localizedDraft.waitFor();
    await page.getByRole("button", { name: "アカウントメニュー" }).click();
    await page.getByRole("menuitem", { name: "設定", exact: true }).click();
    await page.getByRole("combobox", { name: "表示言語" }).selectOption("en");
    await page.getByRole("tab", { name: "Appearance", exact: true }).waitFor();
    assert.equal(await page.locator("html").getAttribute("lang"), "en");

    const japaneseSystem = new URL(origin);
    japaneseSystem.searchParams.set("system-language", "ja-JP");
    await page.addInitScript(() => Object.defineProperty(navigator, "languages", { value: ["en-US", "ja-JP"] }));
    await page.goto(japaneseSystem.href);
    await page.getByPlaceholder("Ask anything").waitFor();
    await page.evaluate(() => localStorage.removeItem("axiom.desktop.locale"));
    await page.reload();
    await localizedDraft.waitFor();
    assert.equal(await page.locator("html").getAttribute("lang"), "ja");
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

for (const platform of ["linux", "win32", "darwin"]) {
  test(`settings categories animate, work with keyboard, and preserve the chat (${platform})`, async () => {
    const { page, errors } = await openApp(platform);
    try {
      await page.locator("textarea[data-chat-input]").fill("Keep my draft");
      await openAccountScreen(page, "Settings");
      const settings = page.getByRole("region", { name: "Settings", exact: true });
      const appearance = settings.getByRole("tab", { name: "Appearance", exact: true });
      const account = settings.getByRole("tab", { name: "Account", exact: true });
      const usage = settings.getByRole("tab", { name: "Usage", exact: true });
      const updates = settings.getByRole("tab", { name: "Updates", exact: true });
      assert.equal(await settings.evaluate((element) => getComputedStyle(element).animationName), "account-screen-enter");
      assert.equal(await settings.getByRole("tab").count(), 7);
      assert.equal(await settings.getByRole("tabpanel").count(), 1);
      assert.equal(await appearance.getAttribute("aria-selected"), "true");
      assert.equal(await settings.getByText("Inference balance").count(), 0);
      assert.equal(await settings.getByRole("button", { name: /Top up|Refresh balance/ }).count(), 0);
      await page.waitForFunction(() => document.activeElement?.getAttribute("data-category") === "appearance");
      assert.equal(await page.getByRole("textbox", { name: "Search threads" }).count(), 0);
      await appearance.press("ArrowDown");
      assert.equal(await account.getAttribute("aria-selected"), "true");
      await settings.getByRole("button", { name: "Refresh account" }).click();
      await settings.getByRole("button", { name: "Manage account", exact: true }).click();
      const beforeReturn = await page.evaluate(() => (window as any).__deletionTest.calls.filter((call: any) => call.method === "accountStatus").length);
      await page.evaluate(() => window.dispatchEvent(new Event("focus")));
      await page.waitForFunction((before) => (window as any).__deletionTest.calls.filter((call: any) => call.method === "accountStatus").length === before + 1, beforeReturn);
      assert.equal(await settings.getByText("TU", {exact: true}).count(), 1);
      await account.focus();
      await account.press("ArrowDown");
      const chats = settings.getByRole("tab", { name: "Chats", exact: true });
      assert.equal(await chats.getAttribute("aria-selected"), "true");
      await settings.getByRole("tabpanel", { name: "Chats", exact: true }).getByRole("button", { name: "Factory reset AstreaAI…", exact: true }).waitFor();
      await chats.press("ArrowDown");
      assert.equal(await usage.getAttribute("aria-selected"), "true");
      await usage.press("ArrowDown");
      const mcp = settings.getByRole("tab", {name: "MCP connections", exact: true});
      assert.equal(await mcp.getAttribute("aria-selected"), "true");
      await mcp.press("ArrowDown");
      const apiKeys = settings.getByRole("tab", {name: "API keys", exact: true});
      assert.equal(await apiKeys.getAttribute("aria-selected"), "true");
      await apiKeys.press("ArrowDown");
      assert.equal(await updates.getAttribute("aria-selected"), "true");
      await updates.press("ArrowDown");
      assert.equal(await appearance.getAttribute("aria-selected"), "true");
      await appearance.press("End");
      assert.equal(await updates.getAttribute("aria-selected"), "true");
      await updates.press("Home");
      await settings.getByRole("radio", { name: "Dark", exact: true }).click();
      assert.equal(await page.evaluate(() => document.documentElement.dataset.theme), "dark");
      await settings.getByRole("radio", { name: "Dark", exact: true }).press("ArrowRight");
      assert.equal(await settings.getByRole("radio", { name: "System", exact: true }).getAttribute("aria-checked"), "true");
      await account.click();
      const nav = await settings.getByRole("tablist").boundingBox();
      const panel = await settings.getByRole("tabpanel").boundingBox();
      assert.ok(nav && panel && nav.x + nav.width <= panel.x);
      if (platform !== "darwin") {
        assert.equal(await page.getByRole("button", { name: "Minimize", exact: true }).evaluate((button) => {
          const rect = button.getBoundingClientRect();
          return button.contains(document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2));
        }), true, "window controls stay above the settings page");
      }
      // Capture the closing commit inside the page. Even a single Playwright
      // round trip can outlast the 180 ms exit on a busy runner.
      const exit = await settings.evaluateHandle(element => {
        const snapshot = { animation: "", sidebarInert: false, chatInert: false };
        const observer = new MutationObserver(() => {
          if (element.getAttribute("data-closing") !== "true") return;
          observer.disconnect();
          snapshot.animation = getComputedStyle(element).animationName;
          snapshot.sidebarInert = !!document.querySelector('input[placeholder="Search threads"]')?.closest('[inert][aria-hidden="true"]');
          snapshot.chatInert = !!document.querySelector('.stage-frame[inert][aria-hidden="true"]');
        });
        observer.observe(element, { attributeFilter: ["data-closing"] });
        return snapshot;
      });
      await page.keyboard.press("Escape");
      await page.locator(".account-screen-motion").waitFor({ state: "detached" });
      assert.deepEqual(await exit.jsonValue(), { animation: "account-screen-exit", sidebarInert: true, chatInert: true });
      await exit.dispose();
      await page.getByRole("textbox", { name: "Search threads" }).waitFor();
      assert.equal(await page.locator("textarea[data-chat-input]").inputValue(), "Keep my draft");
      await page.waitForFunction(() => document.activeElement?.getAttribute("aria-label") === "Account menu");
      const calls = await page.evaluate(() => (window as any).__deletionTest.calls.map((call: any) => call.method));
      assert.ok(calls.includes("accountStatus") && calls.includes("accountPortal"));
      await openAccountScreen(page, "Settings");
      await settings.getByRole("button", { name: "Back", exact: true }).click();
      await settings.waitFor({ state: "detached" });
      assert.deepEqual(errors, []);
    } finally { await page.close(); }
  });

  test(`account menu opens upwards, shows live balance, and dismisses safely (${platform})`, async () => {
    const { page, errors } = await openApp(platform);
    try {
      await page.evaluate((billing) => (window as any).__deletionTest.setBilling(billing), depositBilling(12_345_678));
      const trigger = page.getByRole("button", { name: "Account menu", exact: true });
      assert.equal(await trigger.innerText(), "Settings", "The account row says Settings instead of the account's name");
      assert.equal(await page.getByRole("button", { name: "Open settings" }).count(), 0, "no separate settings gear");
      await trigger.click();
      const menu = page.getByRole("menu", { name: "Account actions", exact: true });
      const bounds = await menu.boundingBox(), anchor = await trigger.boundingBox();
      assert.ok(bounds && anchor && bounds.y + bounds.height <= anchor.y);
      assert.match(await menu.getByRole("menuitem", { name: /^Billing/ }).innerText(), /\$12\.35$/);
      await page.getByRole("menuitem", { name: "Settings", exact: true }).press("ArrowDown");
      assert.equal(await page.evaluate(() => document.activeElement?.textContent?.startsWith("Billing")), true);
      await page.keyboard.press("Escape");
      assert.equal(await menu.count(), 0);
      assert.equal(await trigger.getAttribute("aria-expanded"), "false");
      await trigger.press("ArrowUp");
      await page.keyboard.press("Tab");
      assert.equal(await menu.count(), 0);
      await trigger.click();
      await page.getByPlaceholder("Search threads").click();
      assert.equal(await menu.count(), 0);
      await trigger.click();
      await trigger.click();
      assert.equal(await menu.count(), 0, "clicking the account again toggles the menu closed");
      await trigger.click();
      await page.evaluate(() => (window as any).__deletionTest.setAccount("different-account"));
      await menu.waitFor({ state: "detached" });
      await page.evaluate(() => (window as any).__deletionTest.failBalance(true));
      await trigger.click();
      await menu.getByRole("menuitem", { name: "Billing Unavailable", exact: true }).waitFor();
      const logout = menu.getByRole("menuitem", { name: "Log out", exact: true });
      if (platform === "linux") {
        await logout.click();
      } else {
        await page.keyboard.press("End");
        assert.equal(await logout.evaluate((element) => element === document.activeElement), true);
        await page.keyboard.press("Enter");
      }
      await menu.waitFor({ state: "detached" });
      await trigger.getByText("Sign in", { exact: true }).waitFor();
      assert.equal(await trigger.evaluate((element) => element === document.activeElement), true);
      assert.equal(await page.evaluate(() => (window as any).__deletionTest.calls.filter((call: any) => call.method === "logout").length), 1);
      await trigger.click();
      await menu.getByRole("menuitem", { name: "Sign in", exact: true }).waitFor();
      assert.equal(await menu.getByRole("menuitem", { name: "Log out", exact: true }).count(), 0);
      assert.deepEqual(errors, []);
    } finally { await page.close(); }
  });
}

test("balance is a separate screen and payments stay hidden after sign-out", async () => {
  const { page, errors } = await openApp();
  try {
    const billing = depositBilling(25_000_000);
    await page.evaluate((billing) => (window as any).__deletionTest.setBilling(billing), billing);
    await openAccountScreen(page, "Billing");
    assert.equal(await page.getByRole("region", { name: "Settings", exact: true }).count(), 0);
    const address = page.getByLabel("Mainnet deposit address", { exact: true });
    assert.equal(await address.innerText(), billing.paymentAccount!.address);
    assert.equal(await page.getByRole("button", { name: "Copy address", exact: true }).isEnabled(), true);
    const refreshes = await page.evaluate(() => (window as any).__deletionTest.calls.filter((call: any) => call.method === "billingStatus").length);
    await page.getByRole("button", { name: "Refresh balance" }).click();
    await page.waitForFunction((previous) => (window as any).__deletionTest.calls.filter((call: any) => call.method === "billingStatus").length > previous, refreshes);
    assert.equal(await address.innerText(), billing.paymentAccount!.address);
    await page.getByRole("button", { name: "Back", exact: true }).click();
    await openAccountScreen(page, "Settings");
    await page.getByRole("tab", { name: "Account", exact: true }).click();
    await page.getByRole("button", { name: "Sign out", exact: true }).click();
    await page.getByRole("button", { name: "Sign in", exact: true }).waitFor();
    await page.getByRole("button", { name: "Back", exact: true }).click();
    await openAccountScreen(page, "Billing");
    await page.getByText("Sign in to view your balance and payment options.").waitFor();
    assert.equal(await page.getByRole("region", { name: "Zcash deposits", exact: true }).count(), 0);
    assert.equal(await address.count(), 0);
    await page.getByRole("button", { name: "Sign in", exact: true }).click();
    await page.getByRole("region", { name: "Browser sign-in", exact: true }).waitFor();
    assert.equal(await page.getByRole("dialog").count(), 0);
    assert.deepEqual(await page.evaluate(() => (window as any).__deletionTest.calls.filter((call: any) => call.method === "nativeLoginStart").map((call: any) => call.text)), ["[]"]);
    assert.equal(await page.getByRole("region", { name: "Billing", exact: true }).count(), 0);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("balance refreshes keep one top-up panel and preserve gift code input", async () => {
  const { page, errors } = await openApp();
  const keyWarnings: string[] = [];
  page.on("console", (message) => {
    if (message.text().includes("same key")) keyWarnings.push(message.text());
  });
  try {
    await page.clock.install();
    const billing = depositBilling(900_000);
    await page.evaluate((billing) => (window as any).__deletionTest.setBilling(billing), billing);
    await openAccountScreen(page, "Billing");
    const panel = page.getByRole("region", { name: "Balance and payments", exact: true });
    const giftCode = panel.getByLabel("Gift code", { exact: true });
    await giftCode.fill("AXG-UNSUBMITTED");
    for (let revision = 2; revision <= 4; revision++) {
      const updated = { ...billing, revision, availableMicrousd: revision * 1_000_000 };
      await page.evaluate((billing) => {
        const now = Date.now();
        billing.zecUsdQuote = billing.revision % 2 === 0 ? {
          source: "coinbase", price_microusd_per_zec: "1510360000",
          as_of: new Date(now).toISOString(), expires_at: new Date(now + 60_000).toISOString(),
        } : null;
        (window as any).__deletionTest.setBilling(billing);
      }, updated);
      await panel.getByText(`$${revision}.00`, { exact: true }).first().waitFor();
      await page.getByRole("button", { name: "Refresh balance", exact: true }).click();
      await page.clock.runFor(5_001);
      assert.equal(await panel.getByRole("region", { name: "Zcash deposits", exact: true }).count(), 1);
      assert.equal(await panel.getByLabel("Mainnet deposit address", { exact: true }).count(), 1);
      assert.equal(await panel.locator("svg title").filter({ hasText: "Mainnet Zcash deposit payment URI" }).count(), 1);
      assert.equal(await panel.getByRole("button", { name: "Copy address", exact: true }).count(), 1);
      assert.equal(await panel.getByRole("region", { name: "Gift credit", exact: true }).count(), 1);
      assert.equal(await giftCode.inputValue(), "AXG-UNSUBMITTED");
      assert.match(await panel.getByLabel("Current ZEC exchange rate").innerText(),
        revision % 2 === 0 ? /1 ZEC ≈ \$1,510\.36/ : /Rate unavailable/);
    }
    assert.deepEqual(keyWarnings, []);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("failed balance reads show an error, back off, and recover without blaming deposits", async () => {
  const { page, errors } = await openApp("darwin");
  try {
    const now = await page.evaluate(() => Date.now());
    await page.clock.pauseAt(now);
    await page.evaluate(() => (window as any).__deletionTest.failBalance(true));
    await openAccountScreen(page, "Billing");
    const panel = page.getByRole("region", { name: "Balance and payments", exact: true });
    await panel.getByText("Balance unavailable", { exact: true }).waitFor();
    await panel.getByRole("alert").getByText("Balance test failure", { exact: true }).waitFor();
    assert.equal(await panel.getByText("Loading balance…", { exact: true }).count(), 0);
    assert.doesNotMatch(await panel.innerText(), /Deposit status is temporarily unavailable/);
    const refresh = page.getByRole("button", { name: "Refresh balance", exact: true });
    await page.waitForFunction(() => !(document.querySelector('[aria-label="Refresh balance"]') as HTMLButtonElement)?.disabled);
    const count = () => page.evaluate(() => (window as any).__deletionTest.calls.filter((call: any) => call.method === "billingStatus").length);
    let previous = await count();
    for (const delay of [10_000, 20_000, 40_000, 60_000]) {
      await page.clock.runFor(delay - 1);
      assert.equal(await count(), previous, "a rejected read must not keep polling every five seconds");
      await page.clock.runFor(1);
      await page.waitForFunction((before) => (window as any).__deletionTest.calls.filter((call: any) => call.method === "billingStatus").length > before, previous);
      previous = await count();
    }
    await page.evaluate((billing) => {
      (window as any).__deletionTest.failBalance(false);
      (window as any).__deletionTest.setBilling(billing);
    }, depositBilling(3_500_000));
    await refresh.click();
    await panel.getByText("$3.50", { exact: true }).first().waitFor();
    await page.waitForFunction(() => !document.querySelector('[aria-label="Balance and payments"] [role="alert"]'));
    await panel.getByLabel("Mainnet deposit address", { exact: true }).waitFor();
    assert.equal(await count(), previous + 1, "manual recovery sends exactly one fresh request");
    if (process.env.AXIOM_BALANCE_CAPTURE_PATH) await page.screenshot({ path: process.env.AXIOM_BALANCE_CAPTURE_PATH });
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("a failed deposit refresh retains loaded credit and stops polling after leaving Balance", async () => {
  const { page, errors } = await openApp();
  try {
    const now = await page.evaluate(() => Date.now());
    await page.clock.pauseAt(now);
    await page.evaluate((billing) => {
      (window as any).__deletionTest.setBilling(billing);
      (window as any).__deletionTest.failBalance(true);
    }, depositBilling(4_000_000));
    await openAccountScreen(page, "Billing");
    const panel = page.getByRole("region", { name: "Balance and payments", exact: true });
    await panel.getByRole("alert").waitFor();
    assert.equal(await panel.getByText("$4.00", { exact: true }).first().isVisible(), true);
    assert.equal(await panel.getByLabel("Mainnet deposit address", { exact: true }).isVisible(), true);
    assert.equal(await panel.getByText("Loading balance…", { exact: true }).count(), 0);
    await page.getByRole("button", { name: "Back", exact: true }).click();
    await page.clock.runFor(500);
    await panel.waitFor({ state: "detached" });
    const count = await page.evaluate(() => (window as any).__deletionTest.calls.filter((call: any) => call.method === "billingStatus").length);
    await page.clock.runFor(120_000);
    assert.equal(await page.evaluate(() => (window as any).__deletionTest.calls.filter((call: any) => call.method === "billingStatus").length), count);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("deposit monitoring resumes when a later refresh enables a payment account", async () => {
  const { page, errors } = await openApp();
  try {
    const now = await page.evaluate(() => Date.now());
    await page.clock.pauseAt(now);
    await page.evaluate((billing) => (window as any).__deletionTest.setBilling({ ...billing, paymentAccount: null }), depositBilling(1_000_000));
    await openAccountScreen(page, "Billing");
    await page.waitForFunction(() => !(document.querySelector('[aria-label="Refresh balance"]') as HTMLButtonElement)?.disabled);
    const count = () => page.evaluate(() => (window as any).__deletionTest.calls.filter((call: any) => call.method === "billingStatus").length);
    let previous = await count();
    await page.clock.runFor(15_000);
    assert.equal(await count(), previous, "there is no deposit monitoring before it is enabled");
    const pending = depositBilling(1_000_000, 2);
    pending.paymentAccount!.confirming_zatoshis = "100";
    await page.evaluate((billing) => (window as any).__deletionTest.setBilling(billing), pending);
    await page.getByLabel("Mainnet deposit address", { exact: true }).waitFor();
    await page.clock.runFor(5_001);
    assert.equal(await count(), previous + 1, "a pending deposit starts just one timer");
    await page.waitForFunction(() => !(document.querySelector('[aria-label="Refresh balance"]') as HTMLButtonElement)?.disabled);
    previous = await count();
    await page.evaluate((billing) => (window as any).__deletionTest.setBilling(billing), depositBilling(1_000_000, 3));
    await page.clock.runFor(15_001);
    assert.equal(await count(), previous, "completed deposits stop polling");
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("a stale manual balance failure cannot overwrite a new account's active refresh", async () => {
  const { page, errors } = await openApp();
  try {
    await page.evaluate((billing) => (window as any).__deletionTest.setBilling({ ...billing, paymentAccount: null }), depositBilling(1_000_000));
    await openAccountScreen(page, "Billing");
    const refresh = page.getByRole("button", { name: "Refresh balance", exact: true });
    await page.waitForFunction(() => !(document.querySelector('[aria-label="Refresh balance"]') as HTMLButtonElement)?.disabled);
    await page.evaluate(() => {
      const app = (window as any).__deletionTest;
      app.holdSetup("billing:test-account");
      app.holdSetup("billing:account-b");
    });
    await refresh.click();
    await page.evaluate(() => (window as any).__deletionTest.setAccount("account-b"));
    await page.waitForFunction(() => (window as any).__deletionTest.calls.some((call: any) => call.method === "billingStatus" && call.id === "account-b"));
    await page.evaluate(async () => {
      (window as any).__deletionTest.releaseSetup("billing:test-account", "Old account refresh failed");
      await new Promise((resolve) => setTimeout(resolve, 50));
    });
    assert.equal(await refresh.isDisabled(), true, "old finally cannot clear the current account's busy flag");
    assert.equal(await page.getByText("Old account refresh failed", { exact: true }).count(), 0);
    await page.evaluate(() => (window as any).__deletionTest.releaseSetup("billing:account-b"));
    await page.waitForFunction(() => !(document.querySelector('[aria-label="Refresh balance"]') as HTMLButtonElement)?.disabled);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("balance shows debt and a reusable deposit address without displaying a reservation", async () => {
  const { page, errors } = await openApp();
  try {
    await page.evaluate((billing) => (window as any).__deletionTest.setBilling(billing), depositBilling(-230_534));
    await openAccountScreen(page, "Billing");
    const panel = page.getByRole("region", { name: "Balance and payments", exact: true });
    // The headline and its always-visible breakdown both show the debt.
    await panel.getByText("-$0.23", { exact: true }).first().waitFor();
    await panel.getByText("Top up to send another message.", { exact: true }).waitFor();
    await page.getByLabel("Mainnet deposit address", { exact: true }).waitFor();
    assert.equal(await page.getByRole("button", { name: "Copy address", exact: true }).isEnabled(), true);
    assert.doesNotMatch(await panel.innerText(), /temporarily held|reserved/i);
    await page.evaluate((billing) => (window as any).__deletionTest.setBilling(billing), depositBilling(100_000, 2));
    await panel.getByText("$0.10", { exact: true }).first().waitFor();
    assert.equal(await panel.getByText("Top up to send another message.", { exact: true }).count(), 0);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("sign in opens browser authorization directly and leaves the composer usable", async () => {
  const { page, errors } = await openApp();
  try {
    await page.evaluate(() => (window as any).__deletionTest.setAccountState({ revision: 2, state: "signed_out" }));
    await page.getByRole("button", { name: "Sign in", exact: true }).first().click();
    const status = page.getByRole("region", { name: "Browser sign-in", exact: true });
    await status.getByText("ABCD-1234", { exact: true }).waitFor();
    assert.equal(await page.getByRole("dialog").count(), 0);
    assert.deepEqual(await page.evaluate(() => (window as any).__deletionTest.calls.filter((call: any) => call.method === "nativeLoginStart").map((call: any) => call.text)), ["[]"]);
    assert.equal(await status.getByRole("link", { name: "Reopen browser" }).getAttribute("href"), "https://auth.ai.astrea.systems/native/authorize?test=1");
    await page.locator("textarea").fill("Keep this draft while I sign in");
    await page.setViewportSize({ width: 751, height: 791 });
    await page.emulateMedia({ reducedMotion: "reduce" });
    for (const theme of ["light", "dark"] as const) {
      await page.emulateMedia({ colorScheme: theme });
      await page.waitForFunction((expected) => document.documentElement.dataset.theme === expected, theme);
      await page.screenshot({ path: `/tmp/axiom-sign-in-${theme}.png` });
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth && document.documentElement.scrollHeight <= window.innerHeight), true);
    }
    await page.evaluate(() => (window as any).__deletionTest.finishLogin("test-login-1"));
    await page.getByRole("button", { name: "Test model", exact: true }).waitFor();
    await status.waitFor({ state: "detached" });
    assert.equal(await page.locator("textarea").inputValue(), "Keep this draft while I sign in");
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("decryption screen replaces the composer, preserves drafts and keeps Settings accessible", async () => {
  const { page, errors } = await openApp("darwin");
  try {
    await page.locator("textarea[data-chat-input]").fill("Keep this draft while my chats open");
    const starting = (phase: string, revision: number) => page.evaluate(({ phase, revision }) => {
      const bridge = (window as any).__deletionTest;
      bridge.setAccountState({ revision, state: "starting", preparationPhase: phase });
    }, { phase, revision });
    await starting("checking_sign_in", 2);
    const status = page.getByRole("region", { name: "Chat preparation", exact: true });
    await status.waitFor();
    await status.getByRole("heading", { name: "Checking your sign-in", exact: true }).waitFor();
    assert.equal(await page.getByRole("button", { name: "Try again", exact: true }).count(), 0);
    assert.equal(await page.getByRole("button", { name: "Sign in", exact: true }).count(), 0);
    await starting("opening_chats", 3);
    await status.getByRole("heading", { name: "Unlocking your chats", exact: true }).waitFor();
    assert.match(await status.innerText(), /key for your encrypted chats/);
    assert.doesNotMatch(await status.innerText(), /unavailable|decrypting/i);
    await starting("decrypting_chats", 4);
    await status.getByRole("heading", { name: "Decrypting your chats", exact: true }).waitFor();
    assert.equal(await status.locator('li[aria-current="step"]').innerText(), "Decrypt chats\nIn progress");
    assert.match(await status.innerText(), /on this device/);
    assert.equal(await page.getByRole("alert").count(), 0, (await page.getByRole("alert").allTextContents()).join("; "));
    // The bar reports observed native stages only; decryption is one indivisible open.
    const progress = status.getByRole("progressbar", { name: "Chat preparation progress", exact: true });
    assert.equal(await progress.getAttribute("aria-valuenow"), "75");
    assert.equal(await progress.getAttribute("aria-valuetext"), "Step 4 of 4: Decrypt chats");
    assert.equal(await page.getByRole("button", { name: "Send", exact: true }).count(), 0);
    assert.equal(await page.locator("textarea[data-chat-input]").count(), 0);
    assert.equal(await page.getByRole("button", { name: "Web", exact: true }).count(), 0);
    assert.equal(await page.getByRole("button", { name: "Agent", exact: true }).count(), 0);
    assert.equal(await page.getByRole("dialog").count(), 0);
    assert.equal(await page.locator(".astrea-banner").count(), 0);
    for (const theme of ["dark", "light"] as const) {
      await page.emulateMedia({ colorScheme: theme, reducedMotion: "reduce" });
      await page.waitForFunction((expected) => document.documentElement.dataset.theme === expected, theme);
      if (process.env.AXIOM_STARTUP_CAPTURE_DIR) await page.screenshot({ path: `${process.env.AXIOM_STARTUP_CAPTURE_DIR}/startup-${theme}.png`, animations: "disabled" });
    }
    await page.setViewportSize({ width: 720, height: 740 });
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
    assert.equal(await status.locator(".load-progress-active").evaluate(element => getComputedStyle(element, "::after").animationName), "none");
    if (process.env.AXIOM_STARTUP_CAPTURE_DIR) await page.screenshot({ path: `${process.env.AXIOM_STARTUP_CAPTURE_DIR}/startup-narrow.png`, animations: "disabled" });
    await page.setViewportSize({ width: 1320, height: 900 });
    await page.getByRole("button", { name: "Account menu", exact: true }).click();
    await page.getByRole("menuitem", { name: "Settings", exact: true }).click();
    const settings = page.getByRole("region", { name: "Settings", exact: true });
    await settings.waitFor();
    await settings.getByRole("tab", { name: "Account", exact: true }).click();
    await settings.getByText("Decrypting your chats", { exact: true }).waitFor();
    assert.equal(await settings.getByRole("button", { name: "Getting ready…", exact: true }).isEnabled(), false);
    await page.setViewportSize({ width: 720, height: 740 });
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
    await page.evaluate(() => (window as any).__deletionTest.setAccountState({ revision: 5, state: "valid", account: { id: "test-account", displayName: "Test User", verifiedEmail: "test@example.invalid", linkedMethods: ["password"] } }));
    await page.waitForFunction(() => document.querySelector('textarea[data-chat-input]'));
    assert.equal(await page.locator("textarea[data-chat-input]").inputValue(), "Keep this draft while my chats open");
    assert.equal(await settings.evaluate(element => element.contains(document.activeElement)), true, "ready does not steal focus from Settings");
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("a real chat-storage failure stays in the preparation screen with retry and diagnostics", async () => {
  const { page, errors } = await openApp();
  try {
    await page.evaluate(() => (window as any).__deletionTest.setAccountState({ revision: 2, state: "unavailable", preparationPhase: "opening_chats", detail: "Synthetic key access was denied" }));
    const screen = page.getByRole("region", { name: "Chat preparation", exact: true });
    await screen.getByRole("heading", { name: "Couldn’t open your chats", exact: true }).waitFor();
    assert.equal(await page.locator("textarea[data-chat-input]").count(), 0);
    assert.equal(await screen.getByText("In progress", { exact: true }).count(), 0);
    await screen.getByRole("button", { name: "Try again", exact: true }).waitFor();
    await screen.getByRole("button", { name: "Sign out", exact: true }).waitFor();
    await screen.getByText("Details", { exact: true }).click();
    await screen.getByText(/Synthetic key access was denied/).waitFor();
    if (process.env.AXIOM_STARTUP_CAPTURE_DIR) await page.screenshot({ path: `${process.env.AXIOM_STARTUP_CAPTURE_DIR}/startup-failure.png`, animations: "disabled" });
    await page.evaluate(() => {
      (window as any).axiomDesktop.agent.accountStatus = async () => { throw new Error("Synthetic fresh retry failure"); };
    });
    await screen.getByRole("button", { name: "Try again", exact: true }).click();
    await screen.getByText(/Synthetic fresh retry failure/).waitFor();
    assert.equal(await page.getByRole("button", { name: "Dismiss notice", exact: true }).count(), 0, "retry errors stay in the preparation screen");
    await page.evaluate(() => {
      (window as any).axiomDesktop.agent.accountStatus = async () => {
        (window as any).__deletionTest.setAccountState({ revision: 3, state: "starting", preparationPhase: "checking_sign_in" });
        return { status: { revision: 3, state: "starting", preparationPhase: "checking_sign_in" } };
      };
    });
    await screen.getByRole("button", { name: "Try again", exact: true }).click();
    await screen.getByRole("heading", { name: "Checking your sign-in", exact: true }).waitFor();
    assert.equal(await screen.getByText("Done", { exact: true }).count(), 0, "a failed stage never becomes a completed stage on retry");
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("broken sign-in exposes Sign out across Welcome, Account menu, Settings, Billing, and recovers to signed-out", async () => {
  const { page, errors } = await openApp();
  try {
    await page.evaluate(() => {
      (window as any).__logoutCalls = 0;
      (window as any).axiomDesktop.agent.logout = async () => {
        (window as any).__logoutCalls += 1;
        (window as any).__deletionTest.setAccountState({ revision: 9, state: "signed_out" });
        return { status: { revision: 9, state: "signed_out" } };
      };
      (window as any).__deletionTest.setAccountState({
        revision: 2,
        state: "unavailable",
        detail: "AstreaAI session refresh returned HTTP 503; your saved session was kept for retry",
      });
    });

    // Welcome notice shows Sign out prominently alongside Try again.
    const notice = page.getByRole("alert").filter({ hasText: "Couldn’t check your sign-in" });
    await notice.waitFor();
    await notice.getByRole("button", { name: "Sign out", exact: true }).waitFor();
    await notice.getByRole("button", { name: "Try again", exact: true }).waitFor();

    // Sidebar account menu exposes Log out while sign-in is unavailable.
    const accountTrigger = page.getByRole("button", { name: "Account menu", exact: true });
    await accountTrigger.getByText("Couldn’t check your sign-in", { exact: true }).waitFor();
    await accountTrigger.click();
    const menu = page.getByRole("menu", { name: "Account actions", exact: true });
    await menu.getByRole("menuitem", { name: "Log out", exact: true }).waitFor();
    await menu.getByRole("menuitem", { name: "Settings", exact: true }).click();

    // Settings -> Account, MCP, Usage, and API keys show Sign out instead of a broken Sign in button.
    const settings = page.getByRole("region", { name: "Settings", exact: true });
    await settings.waitFor();
    for (const category of ["account", "mcp", "usage", "api-keys"]) {
      await settings.locator(`[role="tab"][data-category="${category}"]`).click();
      const panel = settings.locator('[role="tabpanel"]:not([hidden])');
      await panel.getByRole("button", { name: "Sign out", exact: true }).waitFor();
      assert.equal(await panel.getByRole("button", { name: "Sign in", exact: true }).count(), 0);
    }
    await settings.getByRole("button", { name: "Back", exact: true }).click();
    await settings.waitFor({ state: "detached" });

    // Billing screen also offers Sign out instead of Sign in when unavailable.
    await accountTrigger.click();
    await page.getByRole("menuitem", { name: /^Billing/ }).click();
    const billing = page.getByRole("region", { name: "Billing", exact: true });
    await billing.waitFor();
    await billing.getByRole("button", { name: "Sign out", exact: true }).waitFor();
    assert.equal(await billing.getByRole("button", { name: "Sign in", exact: true }).count(), 0);
    await billing.getByRole("button", { name: "Back", exact: true }).click();
    await billing.waitFor({ state: "detached" });

    // Clicking Sign out on the Welcome card signs out cleanly and restores Sign in.
    await notice.getByRole("button", { name: "Sign out", exact: true }).click();
    await page.getByRole("button", { name: "Sign in", exact: true }).first().waitFor();
    assert.equal(await page.evaluate(() => (window as any).__logoutCalls), 1);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("a decryption observation shows only stages the native runtime actually reported", async () => {
  const { page, errors } = await openApp("darwin", false, [], "medium", false, true, undefined, "test-model", false,
    { revision: 1, state: "starting", preparationPhase: "decrypting_chats" });
  try {
    const screen = page.getByRole("region", { name: "Chat preparation", exact: true });
    await screen.getByRole("heading", { name: "Decrypting your chats", exact: true }).waitFor();
    assert.equal(await screen.getByRole("listitem").count(), 1);
    assert.equal(await screen.getByText("Done", { exact: true }).count(), 0);
    assert.equal(await page.locator("textarea[data-chat-input]").count(), 0);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("storage migration replaces browser approval with live progress until saved data is ready", async () => {
  const { page, errors } = await openApp();
  try {
    await page.evaluate(() => (window as any).__deletionTest.setAccountState({ revision: 2, state: "signed_out" }));
    await page.locator("textarea[data-chat-input]").fill("Keep my sign-in draft");
    await page.getByRole("button", { name: "Sign in", exact: true }).first().click();
    await page.getByRole("region", { name: "Browser sign-in" }).getByText("ABCD-1234", { exact: true }).waitFor();
    await page.evaluate(() => (window as any).__deletionTest.setAccountState({ revision: 3, state: "starting", storageMigration: { phase: "encrypting" } }));
    const heading = page.getByRole("heading", { name: "Updating your local chat storage" });
    await heading.waitFor();
    await page.waitForFunction(() => document.activeElement?.id === "storage-migration-title");
    assert.equal(await page.getByRole("region", { name: "Browser sign-in" }).count(), 0);
    assert.equal(await page.locator("textarea[data-chat-input]").count(), 0);
    const progress = page.getByRole("progressbar", { name: "Current storage update step" });
    assert.equal(await progress.getAttribute("aria-valuenow"), null, "database conversion has no invented percentage");
    await page.evaluate(() => (window as any).__deletionTest.setAccountState({ revision: 4, state: "starting", storageMigration: { phase: "moving_media", completed: 4, total: 10 } }));
    await page.getByRole("status").filter({ hasText: "4 of 10 saved records" }).waitFor();
    assert.equal(await progress.getAttribute("aria-valuenow"), "40");
    if (process.env.AXIOM_MIGRATION_SCREENSHOT) await page.screenshot({ path: process.env.AXIOM_MIGRATION_SCREENSHOT });
    await page.evaluate(() => (window as any).__deletionTest.setAccountState({ revision: 5, state: "starting", storageMigration: { phase: "checking", completed: 3, total: 3 } }));
    await page.getByRole("status").filter({ hasText: "3 of 3 files" }).waitFor();
    await page.evaluate(() => (window as any).__deletionTest.setAccountState({ revision: 6, state: "starting", storageMigration: { phase: "finalizing" } }));
    await page.getByRole("status").filter({ hasText: "Finishing up" }).waitFor();
    assert.equal(await progress.getAttribute("aria-valuenow"), null);
    assert.equal((await calls(page)).filter(call => call.method === "nativeLoginStart").length, 1);
    await page.evaluate(() => (window as any).__deletionTest.finishLogin("test-login-1"));
    await heading.waitFor({ state: "detached" });
    await page.waitForFunction(() => (document.querySelector("textarea[data-chat-input]") as HTMLTextAreaElement)?.value === "Keep my sign-in draft");
    assert.equal((await calls(page)).some(call => call.method === "prompt"), false);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("restored-account migration failure stays visible and retries without browser sign-in", async () => {
  const { page, errors } = await openApp();
  try {
    await page.evaluate(() => (window as any).__deletionTest.setAccountState({ revision: 2, state: "starting", storageMigration: { phase: "checking", completed: 0, total: 2 } }));
    await page.getByRole("heading", { name: "Updating your local chat storage" }).waitFor();
    await page.evaluate(() => (window as any).__deletionTest.setAccountState({ revision: 3, state: "unavailable", detail: "Synthetic media check failed. Saved data retained.", storageMigration: { phase: "failed" } }));
    await page.getByRole("heading", { name: "Your storage update needs attention" }).waitFor();
    await page.getByText("Details", { exact: true }).click();
    await page.getByText("Synthetic media check failed. Saved data retained.", { exact: true }).waitFor();
    assert.equal(await page.locator("textarea[data-chat-input]").count(), 0);
    await page.evaluate(() => {
      const fixture = (window as any).__deletionTest;
      (window as any).axiomDesktop.agent.accountStatus = async () => {
        fixture.calls.push({ method: "migrationRetry" });
        fixture.setAccountState({ revision: 4, state: "starting", storageMigration: { phase: "finalizing" } });
        await new Promise<void>(resolve => { (window as any).__finishMigrationRetry = resolve; });
        const status = { revision: 5, state: "valid", account: { id: "test-account", displayName: "Test User", linkedMethods: ["passkey"] } };
        fixture.setAccountState(status);
        return { status };
      };
    });
    await page.getByRole("button", { name: "Try again", exact: true }).click();
    await page.getByRole("status").filter({ hasText: "Finishing up" }).waitFor();
    await page.setViewportSize({ width: 640, height: 700 });
    await page.emulateMedia({ reducedMotion: "reduce", colorScheme: "dark" });
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), true);
    await page.evaluate(() => (window as any).__finishMigrationRetry());
    await page.getByRole("heading", { name: "Updating your local chat storage" }).waitFor({ state: "detached" });
    await page.getByRole("button", { name: "Test model", exact: true }).waitFor();
    assert.equal((await calls(page)).filter(call => call.method === "migrationRetry").length, 1);
    assert.equal((await calls(page)).some(call => call.method === "nativeLoginStart" || call.method === "prompt"), false);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("sign in ignores repeated starts and cancels authorizations that arrive after dismissal", async () => {
  // Signing out can replace the button between locator resolution and the
  // two synchronous clicks. Start signed out so both hit the live button.
  const { page, errors } = await openApp("linux", false, [], "medium", false, true, undefined, "test-model", false,
    { revision: 2, state: "signed_out" });
  try {
    await page.evaluate(() => (window as any).__deletionTest.holdSetup("loginStart"));
    const signIn = page.getByRole("button", { name: "Sign in", exact: true }).first();
    await signIn.evaluate((button) => { (button as HTMLButtonElement).click(); (button as HTMLButtonElement).click(); });
    await page.getByText("Opening your browser…").waitFor();
    assert.equal(await page.evaluate(() => (window as any).__deletionTest.calls.filter((call: any) => call.method === "nativeLoginStart").length), 1);
    await page.getByRole("button", { name: "Cancel sign-in", exact: true }).click();
    await page.evaluate(() => (window as any).__deletionTest.releaseSetup("loginStart"));
    await page.waitForFunction(() => (window as any).__deletionTest.calls.some((call: any) => call.method === "nativeLoginCancel" && call.id === "test-login-1"));
    assert.equal(await page.getByRole("region", { name: "Browser sign-in", exact: true }).count(), 0);
    assert.equal(await page.evaluate(() => (window as any).__deletionTest.calls.some((call: any) => call.method === "nativeLoginComplete")), false);
    await signIn.click();
    await page.getByText("ABCD-1234", { exact: true }).waitFor();
    await page.getByRole("button", { name: "Cancel sign-in", exact: true }).click();
    assert.deepEqual(await page.evaluate(() => (window as any).__deletionTest.calls.filter((call: any) => call.method === "nativeLoginCancel").map((call: any) => call.id)), ["test-login-1", "test-login-2"]);
    assert.equal(await page.getByRole("region", { name: "Browser sign-in", exact: true }).count(), 0);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("sign in retries a failed browser authorization without a method selector", async () => {
  const { page, errors } = await openApp();
  try {
    await page.evaluate(() => (window as any).__deletionTest.setAccountState({ revision: 2, state: "signed_out" }));
    await page.getByRole("button", { name: "Sign in", exact: true }).first().click();
    const status = page.getByRole("region", { name: "Browser sign-in", exact: true });
    await status.getByText("ABCD-1234", { exact: true }).waitFor();
    await page.evaluate(() => (window as any).__deletionTest.finishLogin("test-login-1", "Authorization expired"));
    await status.getByText("Authorization expired", { exact: true }).waitFor();
    await status.getByRole("button", { name: "Try again", exact: true }).click();
    await status.getByText("ABCD-1234", { exact: true }).waitFor();
    assert.deepEqual(await page.evaluate(() => (window as any).__deletionTest.calls.filter((call: any) => call.method === "nativeLoginStart").map((call: any) => call.text)), ["[]", "[]"]);
    assert.equal(await page.getByRole("dialog").count(), 0);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("balance deposit controls fit the reference window, respect reduced motion, and match both themes", async () => {
  const { page, errors } = await openApp();
  try {
    await page.clock.install();
    await page.emulateMedia({ reducedMotion: "reduce" });
    await page.evaluate(() => {
      const address = `u1${"a".repeat(180)}`;
      const quoteTime = Date.now();
      (window as any).__deletionTest.setBilling({
        revision: 1, postedMicrousd: 2_893_999, availableMicrousd: 2_893_999,
        trialMicrousd: 999_676, paidMicrousd: 1_894_323,
        ledgerSequence: 0, currency: "microUSD",
        zecUsdQuote: { source: "coinbase", price_microusd_per_zec: "123456789",
          as_of: new Date(quoteTime).toISOString(), expires_at: new Date(quoteTime + 60_000).toISOString() },
        paymentAccount: { network: "mainnet", asset: "ZEC", conversion_status: "none", state: "ready", valuation_enabled: true,
          address, payment_uri: `zcash:${address}`, monitoring_status: "ready", required_confirmations: "10",
          confirmed_zatoshis: "100000001", confirming_zatoshis: "1", review_required: false, deposits: [],
        },
      });
    });
    const screenshot = process.env.AXIOM_SETTINGS_SCREENSHOT;
    for (const theme of ["light", "dark"] as const) {
      await page.emulateMedia({ colorScheme: theme });
      await page.waitForFunction((expected) => document.documentElement.dataset.theme === expected, theme);
      await page.getByRole("button", { name: "Account menu", exact: true }).click();
      if (screenshot) await page.screenshot({ path: `${screenshot}-${theme}-menu.png`, animations: "disabled" });
      assert.equal(await page.getByRole("menu", { name: "Account actions" }).evaluate((element) => getComputedStyle(element).animationName), "none");
      await page.getByRole("menuitem", { name: "Settings", exact: true }).click();
      for (const category of ["Appearance", "Account"]) {
        await page.getByRole("tab", { name: category, exact: true }).click();
        if (screenshot) await page.screenshot({ path: `${screenshot}-${theme}-${category}.png`, animations: "disabled" });
      }
      await page.getByRole("button", { name: "Back", exact: true }).click();
      await page.setViewportSize({ width: 751, height: 791 });
      await openAccountScreen(page, "Billing");
      assert.equal(await page.getByRole("region", { name: "Billing", exact: true }).evaluate((element) => getComputedStyle(element).animationName), "none");
      const panel = page.getByRole("region", { name: "Balance and payments", exact: true });
      if (screenshot) await page.screenshot({ path: `${screenshot}-${theme}-balance.png`, animations: "disabled" });
      assert.equal(await panel.evaluate((element) => element.scrollWidth <= element.clientWidth), true, "balance content fits the panel width");
      const action = await page.getByRole("button", { name: "Copy address", exact: true }).boundingBox();
      const panelBounds = await panel.boundingBox();
      assert.ok(action && panelBounds && action.y + action.height <= panelBounds.y + panelBounds.height);
      assert.equal(await page.getByLabel("Current ZEC exchange rate").innerText(), "1 ZEC ≈ $123.46\n\nRate at confirmation applies");
      const giftCode = panel.getByLabel("Gift code", { exact: true });
      await giftCode.scrollIntoViewIfNeeded();
      const giftBounds = await giftCode.boundingBox();
      assert.ok(giftBounds && panelBounds && giftBounds.y >= panelBounds.y && giftBounds.y + giftBounds.height <= panelBounds.y + panelBounds.height);
      await page.getByRole("button", { name: "Back", exact: true }).click();
    }
    await openAccountScreen(page, "Billing");
    for (const width of [800, 560]) {
      await page.setViewportSize({ width, height: 600 });
      const panel = page.getByRole("region", { name: "Balance and payments", exact: true });
      const back = page.getByRole("button", { name: "Back", exact: true });
      const backBefore = await back.boundingBox();
      assert.equal(await panel.evaluate((element) => element.scrollWidth <= element.clientWidth), true);
      await page.getByRole("button", { name: "Copy address", exact: true }).scrollIntoViewIfNeeded();
      assert.deepEqual(await back.boundingBox(), backBefore);
      assert.equal(await page.getByLabel("Mainnet deposit address", { exact: true }).innerText(), `u1${"a".repeat(180)}`);
      if (screenshot) await page.screenshot({ path: `${screenshot}-small-${width}.png`, animations: "disabled" });
    }
    await page.evaluate(() => {
      Object.defineProperty(navigator.clipboard, "writeText", { configurable: true, value: async (text: string) => { (window as any).__copiedAddress = text; } });
    });
    await page.getByRole("button", { name: "Copy address", exact: true }).click();
    await page.getByRole("button", { name: "Copied", exact: true }).waitFor();
    assert.equal(await page.evaluate(() => (window as any).__copiedAddress), `u1${"a".repeat(180)}`);
    await page.clock.runFor(61_000);
    assert.match(await page.getByLabel("Current ZEC exchange rate").innerText(), /Rate unavailable/);
    await page.getByRole("button", { name: "Back", exact: true }).click();
    await openAccountScreen(page, "Settings");
    const count = await page.evaluate(() => (window as any).__deletionTest.calls.filter((call: any) => call.method === "billingStatus").length);
    await page.clock.runFor(6_000);
    assert.equal(await page.evaluate(() => (window as any).__deletionTest.calls.filter((call: any) => call.method === "billingStatus").length), count);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("deposit progress keeps ZEC primary and changes estimated USD to credited USD", async () => {
  const { page, errors } = await openApp();
  try {
    await page.clock.install();
    const showDeposit = async (confirmations: string, credited = false) => page.evaluate(({ confirmations, credited }) => {
      const address = `u1${"a".repeat(180)}`;
      const quoteTime = Date.now();
      (window as any).__deletionTest.setBilling({
        revision: Number(confirmations), postedMicrousd: credited ? 100001 : 0,
        availableMicrousd: credited ? 100001 : 0, trialMicrousd: 0, paidMicrousd: credited ? 100001 : 0,
        ledgerSequence: 0, currency: "microUSD",
        zecUsdQuote: { source: "coinbase", price_microusd_per_zec: "123456789",
          as_of: new Date(quoteTime).toISOString(), expires_at: new Date(quoteTime + 60_000).toISOString() },
        paymentAccount: { network: "mainnet", asset: "ZEC", conversion_status: "none", state: "ready", valuation_enabled: true,
          address, payment_uri: `zcash:${address}`, monitoring_status: "ready", required_confirmations: "10",
          confirmed_zatoshis: credited ? "80000" : "0", confirming_zatoshis: credited ? "0" : "80000", review_required: false,
          deposits: [{ id: "deposit-progress", amount_zatoshis: "80000", state: credited ? "confirmed" : "confirming",
            object_version: credited ? "2" : "1", confirmations, required_confirmations: "10", review_required: false,
            observed_at: new Date().toISOString(), valuation_status: credited ? "credited" : "unpriced",
            ...(credited ? { credit_microusd: "100001", price_microusd_per_zec: "125001250", price_source: "coinbase", priced_at: new Date().toISOString() } : {}),
          }],
        },
      });
    }, { confirmations, credited });
    await showDeposit("3");
    await openAccountScreen(page, "Billing");
    const row = page.getByRole("region", { name: "Zcash deposits" }).locator("li summary");
    await row.getByText("~$0.10", { exact: true }).waitFor();
    // Measure both amounts in the same frame while the account panel animates.
    const [zecBounds, usdBounds] = await row.evaluate((summary) => {
      const amount = (text: string) => {
        const element = [...summary.querySelectorAll("span")].find(span => span.textContent === text);
        if (!element) throw new Error(`Missing deposit amount: ${text}`);
        const { x, y, width, height } = element.getBoundingClientRect();
        return { x, y, width, height };
      };
      return [amount("0.0008 ZEC"), amount("~$0.10")];
    });
    assert.ok(usdBounds.x > zecBounds.x + zecBounds.width);
    assert.ok(Math.abs(usdBounds.y - zecBounds.y) < 4);
    assert.match(await row.innerText(), /3\/10 confirmations/);
    assert.notEqual(await row.locator("svg.lucide-loader-circle").evaluate((el) => getComputedStyle(el).animationName), "none");
    await page.emulateMedia({ reducedMotion: "reduce" });
    assert.equal(await row.locator("svg.lucide-loader-circle").evaluate((el) => getComputedStyle(el).animationName), "none");
    await showDeposit("7");
    await row.getByText("7/10 confirmations", { exact: true }).waitFor();
    await page.setViewportSize({ width: 560, height: 650 });
    await row.scrollIntoViewIfNeeded();
    const panel = page.getByRole("region", { name: "Balance and payments", exact: true });
    assert.equal(await panel.evaluate(el => el.scrollWidth <= el.clientWidth), true);
    const screenshot = process.env.AXIOM_DEPOSIT_SCREENSHOT;
    if (screenshot) await page.screenshot({ path: `${screenshot}-confirming.png`, animations: "disabled" });
    await page.clock.runFor(60_001);
    await row.getByText("0.0008 ZEC", { exact: true }).waitFor();
    assert.equal(await row.getByText("~$0.10", { exact: true }).count(), 0);
    await showDeposit("12", true);
    await row.getByText("$0.10", { exact: true }).waitFor();
    assert.match(await row.innerText(), /Confirmed.*10\/10 confirmations/s);
    assert.doesNotMatch(await row.innerText(), /~/);
    assert.equal(await row.locator("svg.lucide-loader-circle").count(), 0);
    assert.equal(await row.locator("svg.lucide-check").count(), 1);
    if (screenshot) await page.screenshot({ path: `${screenshot}-confirmed.png`, animations: "disabled" });
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("sidebar order stays stable during live output and advances on user submissions", async () => {
  const { page, errors } = await openApp();
  try {
    await page.evaluate(() => (window as any).__deletionTest.setOrdering([
      { id: "older-1", lastMessageAt: "2026-01-01T00:00:00Z", folder: "Older" },
      { id: "older-2", lastMessageAt: "2026-01-02T00:00:00Z", folder: "Older" },
      { id: "newer-1", lastMessageAt: "2026-01-03T00:00:00Z", folder: "Newer" },
      { id: "loose-old", lastMessageAt: "2026-01-01T00:00:00Z", folder: null },
      { id: "loose-new", lastMessageAt: "2026-01-02T00:00:00Z", folder: null },
    ]));
    const folders = page.locator('button[data-folder-id]');
    const rows = page.locator('button[data-thread-id]');
    await page.locator('[data-folder-id="Newer"]').waitFor();
    const order = async () => ({
      folders: await folders.evaluateAll((buttons) => buttons.map((button) => button.getAttribute("data-folder-id"))),
      threads: await rows.evaluateAll((buttons) => buttons.map((button) => button.getAttribute("data-thread-id"))),
    });
    const initial = await order();
    assert.deepEqual(initial.folders, ["Newer", "Older", "Empty"]);
    assert.deepEqual(initial.threads, ["newer-1", "older-2", "older-1", "loose-new", "loose-old"]);
    await page.evaluate(() => (window as any).__deletionTest.refreshMetadata());
    assert.deepEqual(await order(), initial);
    await page.evaluate(() => (window as any).__deletionTest.bumpLiveMessage("older-1", "2026-01-04T00:00:00Z"));
    assert.deepEqual(await order(), initial, "streamed output must not reorder rows or folders");
    await page.evaluate(() => (window as any).__deletionTest.bumpUserMessage("older-1", "2026-01-04T00:00:00Z"));
    await page.waitForFunction(() => document.querySelector('button[data-folder-id]')?.getAttribute("data-folder-id") === "Older");
    const updated = await order();
    assert.deepEqual(updated.folders, ["Older", "Newer", "Empty"]);
    assert.deepEqual(updated.threads, ["older-1", "older-2", "newer-1", "loose-new", "loose-old"]);
    await page.getByPlaceholder("Search threads").fill("older-2");
    assert.deepEqual((await order()).folders, updated.folders, "search must not change folder ranking");
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("new-chat drafts clear on account switch and sign-out", async () => {
  const { page, errors } = await openApp();
  try {
    const input = page.locator("textarea[data-chat-input]");
    await input.fill("Private account A draft");
    await page.evaluate(() => (window as any).__deletionTest.setAccount("account-b"));
    await page.waitForFunction(() => (document.querySelector("textarea[data-chat-input]") as HTMLTextAreaElement)?.value === "");
    await input.fill("Private account B draft");
    await page.evaluate(() => (window as any).axiomDesktop.agent.logout());
    await page.getByRole("button", { name: "Sign in", exact: true }).waitFor();
    assert.equal(await input.inputValue(), "");
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("Edit and Regenerate confirm native revisions and disable while a reply is running", async () => {
  const { page, errors } = await openApp();
  try {
    await page.getByRole("button", { name: "Viewed Existing thread", exact: true }).click();
    await page.evaluate(() => (window as any).__deletionTest.setTimeline([
      { id: "user", kind: "user", text: "Original message", status: "completed" },
      { id: "assistant", kind: "assistant", text: "Original response", status: "completed" },
    ]));
    const composer = page.locator("textarea[data-chat-input]");
    await composer.fill("Keep this normal draft");
    await page.getByRole("button", { name: "Edit message", exact: true }).click();
    // No separate inline edit box inside the message bubble; the main composer is used.
    assert.equal(await page.getByRole("textbox", { name: "Edited message" }).count(), 0);
    const editBanner = page.locator('[data-revision-banner="edit"]');
    await editBanner.waitFor();
    assert.match(await editBanner.innerText(), /Files already changed stay as they are/);
    assert.equal(await composer.inputValue(), "Original message");
    // Editing turn 0 visually hides the messages without unmounting them and shows the empty-state notice.
    await page.locator("[data-editing-first-message]").waitFor();
    assert.equal(await page.locator('[data-timeline-kind="user"]').first().isVisible(), false);
    assert.equal(await page.locator('[data-timeline-kind="assistant"]').first().isVisible(), false);
    assert.equal(await page.evaluate(() => (window as any).__deletionTest.calls.filter((call: any) => call.method === "revise").length), 0);
    // Cancel restores the full transcript and untouched normal draft without calling revise.
    await editBanner.getByRole("button", { name: "Cancel", exact: true }).click();
    await editBanner.waitFor({ state: "hidden" });
    assert.equal(await page.locator('[data-timeline-kind="user"]').first().isVisible(), true);
    assert.equal(await composer.inputValue(), "Keep this normal draft");
    assert.equal(await page.evaluate(() => (window as any).__deletionTest.calls.filter((call: any) => call.method === "revise").length), 0);
    // Edit again and submit from the main composer.
    await page.getByRole("button", { name: "Edit message", exact: true }).click();
    await editBanner.waitFor();
    await composer.fill("Changed message");
    await page.getByRole("button", { name: "Save and send", exact: true }).click();
    await editBanner.waitFor({ state: "hidden" });
    const regenerateMessage = page.getByRole("button", { name: "Regenerate message", exact: true });
    assert.equal(await page.getByRole("button", { name: "Edit message", exact: true }).evaluate((button) => button.nextElementSibling?.getAttribute("aria-label")), "Regenerate message");
    await regenerateMessage.click();
    const regenBanner = page.locator('[data-revision-banner="regenerate"]');
    await regenBanner.waitFor();
    assert.equal(await page.getByRole("textbox", { name: "Edited message" }).count(), 0);
    // Regenerate keeps the user message visible while visually hiding its reply.
    assert.equal(await page.locator('[data-timeline-kind="user"]').first().isVisible(), true);
    assert.equal(await page.locator('[data-timeline-kind="assistant"]').first().isVisible(), false);
    await regenBanner.getByRole("button", { name: "Cancel", exact: true }).click();
    await regenBanner.waitFor({ state: "hidden" });
    assert.equal(await page.locator('[data-timeline-kind="assistant"]').first().isVisible(), true);
    assert.equal(await page.evaluate(() => (window as any).__deletionTest.calls.filter((call: any) => call.method === "revise").length), 1);
    await regenerateMessage.click();
    await regenBanner.getByRole("button", { name: "Regenerate from here", exact: true }).click();
    await regenBanner.waitFor({ state: "hidden" });
    await page.getByRole("button", { name: "Regenerate", exact: true }).click();
    await regenBanner.getByRole("button", { name: "Regenerate from here", exact: true }).click();
    await regenBanner.waitFor({ state: "hidden" });
    const calls = await page.evaluate(() => (window as any).__deletionTest.calls.filter((call: any) => call.method === "revise"));
    assert.deepEqual(calls.map(({ id, text, userItemId, expectedRevision, attachments }: any) => ({ id, text, userItemId, expectedRevision, attachments })), [
      { id: "old-thread", text: "Changed message", userItemId: "user", expectedRevision: 1, attachments: undefined },
      { id: "old-thread", text: "Original message", userItemId: "user", expectedRevision: 1, attachments: undefined },
      { id: "old-thread", text: "Original message", userItemId: "user", expectedRevision: 1, attachments: undefined },
    ]);
    await page.evaluate(() => (window as any).__deletionTest.setTimeline([
      { id: "user", kind: "user", text: "Original message", status: "completed" },
      { id: "assistant", kind: "assistant", text: "Original response", status: "completed" },
    ], true));
    await page.waitForFunction(() => (document.querySelector('button[aria-label="Edit message"]') as HTMLButtonElement)?.disabled);
    assert.equal(await page.getByRole("button", { name: "Edit message", exact: true }).isDisabled(), true);
    assert.equal(await regenerateMessage.isDisabled(), true);
    assert.ok(await page.getByRole("button", { name: "Copy message", exact: true }).isEnabled());
    assert.equal(await page.getByRole("button", { name: "Regenerate", exact: true }).evaluateAll((buttons) => buttons.every((button) => (button as HTMLButtonElement).disabled)), true);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("user-message regeneration resends the selected original text or attachment-only prompt", async () => {
  const { page, errors } = await openApp("linux", false, [], "medium", true);
  try {
    await page.getByRole("button", { name: "Viewed Existing thread", exact: true }).click();
    await page.context().grantPermissions(["clipboard-read", "clipboard-write"], { origin });
    for (const text of ["  Original **request**\n日本語 and trailing spaces  ", ""]) {
      await page.evaluate(({ text, image }) => {
        const attachment = { id: "reference", name: "reference.png", kind: "image", mimeType: "image/png", size: 69,
          image: { mimeType: "image/png", data: image } };
        (window as any).axiomDesktop.agent.getAttachments = async () => [attachment];
        (window as any).__deletionTest.setTimeline([
          { id: "earlier-user", turnId: "earlier", kind: "user", text, status: "completed",
            ...(text ? {} : { raw: { metadata: { attachments: [{ name: "reference.png", kind: "image" }] } } }) },
          { id: "earlier-answer", turnId: "earlier", kind: "assistant", text: "Earlier answer", status: "completed" },
          { id: "later-user", turnId: "later", kind: "user", text: "A different later request", status: "completed" },
          { id: "later-answer", turnId: "later", kind: "assistant", text: "Later answer", status: "completed" },
        ]);
      }, { text, image: tinyPng.toString("base64") });
      const row = page.locator('[data-timeline-kind="user"]').first();
      const copy = row.getByRole("button", { name: "Copy message", exact: true });
      await copy.waitFor();
      await page.mouse.move(1, 1);
      assert.equal(await copy.isEnabled(), Boolean(text));
      if (text) {
        await row.evaluate(element => element.getAnimations({ subtree: true }).forEach(animation => animation.finish()));
        for (const action of ["Edit message", "Regenerate message", "Copy message"]) {
          assert.ok(await row.getByRole("button", { name: action }).evaluate(button => button.checkVisibility({ opacityProperty: true })), action);
        }
        await copy.click();
        await row.getByRole("button", { name: "Copied", exact: true }).waitFor();
        assert.equal(await page.evaluate(() => navigator.clipboard.readText()), text);
      }
      await row.getByRole("button", { name: "Regenerate message", exact: true }).click();
      assert.equal(await page.getByRole("textbox", { name: "Edited message" }).count(), 0);
      assert.equal(await row.isVisible(), true);
      assert.equal(await page.locator('[data-timeline-kind="user"]').nth(1).isVisible(), false);
      const confirm = page.locator('[data-revision-banner="regenerate"]').getByRole("button", { name: "Regenerate from here", exact: true });
      assert.equal(await confirm.isEnabled(), true);
      await confirm.click();
      await confirm.waitFor({ state: "hidden" });
      const requests = await page.evaluate(() => (window as any).__deletionTest.calls.filter((call: any) => call.method === "revise"));
      const latest = requests.at(-1);
      assert.equal(latest.id, "old-thread");
      assert.equal(latest.userItemId, "earlier-user");
      assert.equal(latest.text, text);
      assert.equal(latest.expectedRevision, 1);
      if (text && process.env.AXIOM_REGENERATE_SCREENSHOT) {
        await row.getByRole("button", { name: "Regenerate message", exact: true }).focus();
        await row.locator(".group > div").first().screenshot({ path: process.env.AXIOM_REGENERATE_SCREENSHOT, animations: "disabled" });
      }
    }
    assert.equal((await calls(page)).filter(call => call.method === "revise").length, 2);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("proxy view follows native state and sends start, restart, stop and clipboard intents", async () => {
  const { page, errors } = await openApp();
  try {
    await page.evaluate(() => {
      const listeners = new Set<(state: unknown) => void>();
      let state = { revision: 1, status: "stopped", accountId: "test-account", port: 8484, baseUrl: null as string | null,
        completedRequests: 0, totalTokens: 0, errors: [], evidence: null, error: null };
      const calls: unknown[] = [];
      const emit = () => { for (const listener of listeners) listener(structuredClone(state)); };
      (window as any).__proxyCalls = calls;
      (window as any).__proxyEvidence = (responseVerified: boolean) => {
        state = { ...state, revision: state.revision + 1, evidence: {
          requestId: "request", modelId: "test-model", providerId: "near", protocol: "near-v3",
          verifiedAt: Math.floor(Date.now() / 1000), fingerprint: "synthetic-key", responseVerified,
        } as any };
        emit();
      };
      (window as any).axiomDesktop.proxy = {
        getState: async () => structuredClone(state),
        onState: (callback: (state: unknown) => void) => { listeners.add(callback); return () => listeners.delete(callback); },
        start: async (port: number, accountId: string, runtimeId: string) => {
          calls.push(["start", port, accountId, runtimeId]);
          state = { ...state, revision: state.revision + 1, status: "running", port, baseUrl: `http://127.0.0.1:${port}/v1` };
          emit(); return structuredClone(state);
        },
        stop: async () => { calls.push(["stop"]); state = { ...state, revision: state.revision + 1, status: "stopped", baseUrl: null }; emit(); return structuredClone(state); },
        copyToken: async (account: string, runtime: string) => { calls.push(["copyToken", account, runtime]); },
      };
    });
    assert.equal(await page.getByRole("button", { name: "Proxy", exact: true }).count(), 0);
    await page.getByRole("button", { name: "Account menu", exact: true }).click();
    const items = await page.getByRole("menuitem").allInnerTexts();
    assert.ok(items.findIndex(text => /^Billing\b/.test(text)) < items.findIndex(text => text.trim() === "Proxy"));
    await page.getByRole("menuitem", { name: "Proxy", exact: true }).click();
    await page.getByRole("heading", { name: "Proxy", exact: true }).waitFor();
    await page.getByText("Stopped", { exact: true }).waitFor();
    assert.equal(await page.getByRole("button", { name: "Copy token", exact: true }).isDisabled(), true);
    assert.doesNotMatch(await page.locator("body").innerText(), /12\.4k|axiom-local/);
    await page.getByRole("button", { name: "Start proxy", exact: true }).click();
    await page.getByText("Running", { exact: true }).waitFor();
    await page.getByRole("button", { name: "Copy token", exact: true }).click();
    await page.getByRole("button", { name: "Copied", exact: true }).waitFor();
    await page.getByText("Completed requests", { exact: true }).first().waitFor();
    assert.equal(await page.getByText("Verified requests", { exact: true }).count(), 0);
    for (const responseVerified of [false, true]) {
      await page.evaluate(value => (window as any).__proxyEvidence(value), responseVerified);
      await page.getByRole("button", { name: "Attestation Inspect evidence from this proxy run", exact: true }).click();
      await page.getByRole("heading", { name: "Attestation", exact: true }).waitFor();
      assert.doesNotMatch(await page.locator("body").innerText(), /Response receipt|verified completion|Reply verified|Reply incomplete/);
      await page.getByRole("button", { name: "Back", exact: true }).click();
      await page.getByRole("heading", { name: "Proxy", exact: true }).waitFor();
    }
    await page.getByRole("textbox", { name: "Port", exact: true }).fill("8585");
    await page.getByRole("button", { name: "Restart proxy", exact: true }).click();
    await page.getByText("http://127.0.0.1:8585/v1", { exact: true }).waitFor();
    await page.getByRole("button", { name: "Stop proxy", exact: true }).click();
    await page.getByText("Stopped", { exact: true }).waitFor();
    await page.getByRole("button", { name: "Back", exact: true }).click();
    await page.getByRole("heading", { name: "Proxy", exact: true }).waitFor({ state: "detached" });
    assert.equal(await page.evaluate(() => document.activeElement?.getAttribute("aria-label")), "Account menu");
    assert.deepEqual(await page.evaluate(() => (window as any).__proxyCalls), [
      ["start", 8484, "test-account", "test-runtime"], ["copyToken", "test-account", "test-runtime"],
      ["start", 8585, "test-account", "test-runtime"], ["stop"],
    ]);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("an anonymous draft follows sign-in and each account recovers only its own draft", async () => {
  const { page, errors, nativePayloads } = await openApp();
  try {
    const input = page.locator("textarea[data-chat-input]");
    await input.fill("Old account secret");
    await page.evaluate(async () => {
      // The mock logout changes accounts immediately; perform the same draft
      // flush that Electron's account lifecycle awaits before native logout.
      const { flushLocalState, releaseLocalStateFlush } = await import(`${location.origin}/src/updateFlush.ts`);
      try {
        await flushLocalState("account");
        await (window as any).axiomDesktop.agent.logout();
      } finally { releaseLocalStateFlush(); }
    });
    assert.equal(nativePayloads.get(JSON.stringify(["test-account", "axiom.draft.v1:test-account:new"]))?.payload.text, "Old account secret");
    await page.getByRole("button", { name: "Sign in", exact: true }).waitFor();
    assert.equal(await input.inputValue(), "");
    await input.fill("New draft written while signed out");
    await page.evaluate(() => {
      const hydration = {
        readRequested: false, writeRequested: false, writeAcknowledged: false,
        releaseRead: () => {}, releaseWrite: () => {},
      };
      const read = new Promise<void>(resolve => { hydration.releaseRead = resolve; });
      const write = new Promise<void>(resolve => { hydration.releaseWrite = resolve; });
      const agent = (window as any).axiomDesktop.agent, original = agent.localPayload;
      agent.localPayload = async (request: LocalPayloadRequest) => {
        const draft = request.accountId === "account-b" && request.id === "axiom.draft.v1:account-b:new";
        if (draft && request.action.kind === "get") { hydration.readRequested = true; await read; }
        if (draft && request.action.kind === "put") { hydration.writeRequested = true; await write; }
        const result = await original(request);
        if (draft && request.action.kind === "put") hydration.writeAcknowledged = true;
        return result;
      };
      (window as any).__draftHydration = hydration;
    });
    await page.evaluate(() => (window as any).__deletionTest.setAccountState({ revision: 3, state: "valid", account: { id: "account-b", displayName: "B", linkedMethods: ["password"] } }));
    await page.getByRole("button", { name: "Test model", exact: true }).waitFor();
    await page.waitForFunction(() => (window as any).__draftHydration.readRequested);
    // Model readiness precedes draft hydration. Hold both native operations so
    // the composer cannot appear ready merely because local storage was fast.
    assert.equal(await input.inputValue(), "");
    assert.equal(nativePayloads.has(JSON.stringify(["account-b", "axiom.draft.v1:account-b:new"])), false);
    await page.evaluate(() => (window as any).__draftHydration.releaseRead());
    await page.waitForFunction(() => (window as any).__draftHydration.writeRequested);
    assert.equal(await page.evaluate(() => (window as any).__draftHydration.writeAcknowledged), false);
    assert.equal(await input.inputValue(), "");
    assert.equal(nativePayloads.has(JSON.stringify(["account-b", "axiom.draft.v1:account-b:new"])), false);
    await page.evaluate(() => (window as any).__draftHydration.releaseWrite());
    await page.waitForFunction(() => (window as any).__draftHydration.writeAcknowledged
      && (document.querySelector("textarea[data-chat-input]") as HTMLTextAreaElement)?.value === "New draft written while signed out");
    assert.equal(nativePayloads.get(JSON.stringify(["account-b", "axiom.draft.v1:account-b:new"]))?.payload.text, "New draft written while signed out");
    await page.evaluate(() => (window as any).__deletionTest.setAccount("test-account"));
    await page.waitForFunction(() => (document.querySelector("textarea[data-chat-input]") as HTMLTextAreaElement)?.value === "Old account secret");
    assert.equal(nativePayloads.get(JSON.stringify(["test-account", "axiom.draft.v1:test-account:new"]))?.payload.text, "Old account secret");
    await page.evaluate(() => (window as any).__deletionTest.setAccount("account-b"));
    await page.waitForFunction(() => (document.querySelector("textarea[data-chat-input]") as HTMLTextAreaElement)?.value === "New draft written while signed out");
    assert.equal((await calls(page)).some(call => call.method === "prompt" || call.method === "attachments"), false);
    assert.deepEqual(errors, []);
  } finally {
    try {
      await page.evaluate(() => {
        (window as any).__draftHydration?.releaseRead();
        (window as any).__draftHydration?.releaseWrite();
      });
    } finally { await page.close(); }
  }
});

test("usage shows model shares in both themes, exact small charges, and an honest empty state", async () => {
  const { page, errors } = await openApp();
  try {
    await page.evaluate(() => {
      (window as any).axiomDesktop.agent.usageSummary = async () => ({ summary: {
        period: "all_time", totalCostMicrousd: "48650000", models: [
          { provider: "tinfoil", modelId: "qwen3", modelName: "Qwen3", costMicrousd: "24500000" },
          { provider: "near", modelId: "gpt-oss-120b", modelName: "GPT-OSS 120B", costMicrousd: "15800000" },
          { provider: "tinfoil", modelId: "deepseek", modelName: "DeepSeek V3.2", costMicrousd: "8350000" },
        ],
      } });
    });
    await openAccountScreen(page, "Settings");
    await page.getByRole("tab", { name: "Usage", exact: true }).click();
    await page.locator("[data-usage-total]").waitFor();
    assert.equal(await page.locator("[data-usage-total]").innerText(), "$48.65");
    const chart = page.getByRole("img", { name: /Spending by model/ });
    assert.equal(await chart.locator("path").count(), 3);
    await page.getByRole("button", { name: /Qwen3, tinfoil/ }).focus();
    assert.equal(await chart.locator('path[opacity="0.35"]').count(), 2);
    await page.getByRole("tab", { name: "Usage", exact: true }).focus();
    for (const theme of ["light", "dark"] as const) {
      await page.emulateMedia({ colorScheme: theme, reducedMotion: "reduce" });
      await page.waitForFunction(value => document.documentElement.dataset.theme === value, theme);
      if (process.env.AXIOM_USAGE_SCREENSHOT) await page.screenshot({ path: `${process.env.AXIOM_USAGE_SCREENSHOT}-${theme}.png`, animations: "disabled" });
    }
    await page.setViewportSize({ width: 800, height: 700 });
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
    if (process.env.AXIOM_USAGE_SCREENSHOT) await page.screenshot({ path: `${process.env.AXIOM_USAGE_SCREENSHOT}-narrow.png`, animations: "disabled" });
    await page.evaluate(() => {
      (window as any).axiomDesktop.agent.usageSummary = async () => ({ summary: {
        period: "all_time", totalCostMicrousd: "1", models: [
          { provider: "test", modelId: "one", modelName: "One model", costMicrousd: "1" },
        ],
      } });
    });
    await page.getByRole("button", { name: "Refresh usage" }).click();
    await page.getByText("$0.000001", { exact: true }).first().waitFor();
    assert.equal(await chart.locator("circle").count(), 1);
    await page.evaluate(() => {
      (window as any).axiomDesktop.agent.usageSummary = async () => ({ summary: { period: "all_time", totalCostMicrousd: "0", models: [] } });
    });
    await page.getByRole("button", { name: "Refresh usage" }).click();
    await page.getByRole("heading", { name: "No spending yet" }).waitFor();
    assert.equal(await page.locator("[data-usage-total]").innerText(), "$0.00");
    assert.equal(await chart.count(), 0);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("usage errors never become zero spend and old account requests cannot populate a new account", async () => {
  const { page, errors } = await openApp();
  try {
    await page.evaluate(() => {
      (window as any).axiomDesktop.agent.usageSummary = async () => { throw new Error("Unavailable"); };
    });
    await openAccountScreen(page, "Settings");
    await page.getByRole("tab", { name: "Usage", exact: true }).click();
    await page.getByRole("alert").filter({ hasText: "Couldn’t load your usage." }).waitFor();
    assert.equal(await page.locator("[data-usage-total]").count(), 0);
    await page.evaluate(() => {
      (window as any).axiomDesktop.agent.usageSummary = () => new Promise(resolve => { (window as any).__oldUsage = resolve; });
    });
    await page.getByRole("button", { name: "Try again" }).click();
    await page.waitForFunction(() => !!(window as any).__oldUsage);
    await page.evaluate(() => {
      (window as any).axiomDesktop.agent.usageSummary = async () => ({ summary: { period: "all_time", totalCostMicrousd: "0", models: [] } });
      (window as any).__deletionTest.setAccount("new-usage-account");
    });
    await page.getByRole("heading", { name: "No spending yet" }).waitFor();
    await page.evaluate(() => (window as any).__oldUsage({ summary: { period: "all_time", totalCostMicrousd: "999000000", models: [{ provider: "old", modelId: "old", modelName: "Old account model", costMicrousd: "999000000" }] } }));
    assert.equal(await page.locator("[data-usage-total]").innerText(), "$0.00");
    assert.equal(await page.getByText("Old account model").count(), 0);
    await page.evaluate(() => (window as any).axiomDesktop.agent.logout());
    await page.getByText("Sign in to see your spending.").waitFor();
    assert.equal(await page.locator("[data-usage-total]").count(), 0);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});


test("API keys show usage, reveal a new key once, and preserve revoked history", async () => {
  const {page, errors} = await openApp();
  try {
    await page.evaluate(() => {
      let keys: ApiKeyRecord[] = [];
      const api = window.axiomDesktop!.agent;
      api.apiKeys = async () => ({keys});
      api.createApiKey = async (name, accountId) => {
        if (accountId !== "test-account") throw new Error("Wrong account");
        const key: ApiKeyRecord = {id: "key-1", name, scopes: ["inference"], createdAt: "2026-09-10T12:00:00Z", lastUsedAt: null, expiresAt: null, revokedAt: null, usageStartedAt: "2026-09-10T12:00:00Z",
          usage: {requestCount: "123", inputTokens: "12345", cachedInputTokens: "1000", outputTokens: "4000", costMicrousd: "123456"}};
        keys = [key];
        return {key, token: "axm_desktop_fixture_1234567890"};
      };
      api.revokeApiKey = async id => {keys = keys.map(key => key.id === id ? {...key, revokedAt: "2026-09-10T13:00:00Z"} : key); return {};};
    });
    await openAccountScreen(page, "Settings");
    await page.getByRole("tab", {name: "API keys", exact: true}).click();
    const panel = page.getByRole("tabpanel", {name: "API keys", exact: true});
    await panel.getByText("No API keys yet").waitFor();
    await panel.getByRole("button", {name: "Create key", exact: true}).click();
    await panel.getByLabel("Key name", {exact: true}).fill("Coding tools");
    await panel.getByRole("form", {name: "Create API key"}).getByRole("button", {name: "Create key", exact: true}).click();
    const secret = panel.getByRole("textbox", {name: "New API key", exact: true});
    await secret.waitFor();
    assert.equal(await secret.inputValue(), "axm_desktop_fixture_1234567890");
    await page.context().grantPermissions(["clipboard-read", "clipboard-write"], {origin});
    await panel.getByRole("button", {name: "Copy key", exact: true}).click();
    await panel.getByRole("button", {name: "Copied", exact: true}).waitFor();
    assert.equal(await page.evaluate(() => navigator.clipboard.readText()), "axm_desktop_fixture_1234567890");
    await panel.getByRole("button", {name: "Done", exact: true}).click();
    assert.equal(await secret.count(), 0);
    const row = panel.getByRole("article", {name: "API key Coding tools"});
    await row.getByText("$0.12", {exact: true}).waitFor();
    await row.getByText("Usage details", {exact: true}).click();
    await row.getByText("12,345", {exact: true}).waitFor();
    for (const theme of ["light", "dark"]) {
      await page.evaluate(theme => {document.documentElement.dataset.theme = theme;}, theme);
      await panel.screenshot({path: `/tmp/axiom-api-keys-${theme}.png`, animations: "disabled"});
    }
    await row.getByRole("button", {name: "Revoke", exact: true}).click();
    await page.getByRole("dialog").getByRole("button", {name: "Cancel", exact: true}).click();
    await row.getByRole("button", {name: "Revoke", exact: true}).click();
    await page.getByRole("dialog").getByRole("button", {name: "Revoke key", exact: true}).click();
    await row.waitFor({state: "hidden"});
    await panel.getByRole("button", {name: "Show revoked and expired keys"}).click();
    await row.getByText("Revoked", {exact: true}).waitFor();
    await row.getByText("$0.12", {exact: true}).waitFor();
    await page.setViewportSize({width: 750, height: 790});
    assert.equal(await panel.evaluate(element => element.scrollWidth > element.clientWidth), false);
    await panel.screenshot({path: "/tmp/axiom-api-keys-small.png", animations: "disabled"});
    await page.evaluate(() => (window as any).__deletionTest.setAccount("other-account"));
    assert.equal(await secret.count(), 0);
    assert.deepEqual(errors, []);
  } finally {await page.close();}
});

test("API keys discard a creation response after account switching", async () => {
  const {page, errors} = await openApp();
  try {
    await page.evaluate(() => {
      window.axiomDesktop!.agent.createApiKey = () => new Promise(resolve => {(window as any).__finishKey = resolve;});
    });
    await openAccountScreen(page, "Settings");
    await page.getByRole("tab", {name: "API keys", exact: true}).click();
    const panel = page.getByRole("tabpanel", {name: "API keys", exact: true});
    await panel.getByRole("button", {name: "Create key", exact: true}).click();
    await panel.getByLabel("Key name", {exact: true}).fill("Old account");
    await panel.getByRole("form", {name: "Create API key"}).getByRole("button", {name: "Create key", exact: true}).click();
    await page.waitForFunction(() => typeof (window as any).__finishKey === "function");
    await page.evaluate(() => (window as any).__deletionTest.setAccount("other-account"));
    await page.evaluate(() => (window as any).__finishKey({key: {id: "old", name: "Old account"}, token: "axm_old_secret_do_not_show"}));
    assert.equal(await page.getByRole("textbox", {name: "New API key", exact: true}).count(), 0);
    assert.equal(await page.getByText("Old account", {exact: true}).count(), 0);
    assert.deepEqual(errors, []);
  } finally {await page.close();}
});


test("drafts survive reselecting, switching threads, reloading, and account changes", async () => {
  const { page, errors, nativePayloads } = await openApp();
  try {
    const input = page.locator("textarea[data-chat-input]");
    const existing = page.locator('[data-thread-id="old-thread"]');
    await input.fill("New conversation draft");
    await existing.click();
    assert.equal(await input.inputValue(), "");
    await input.fill("Existing conversation draft");
    await existing.click();
    assert.equal(await input.inputValue(), "Existing conversation draft");
    await page.getByRole("button", { name: "New thread", exact: true }).click();
    assert.equal(await input.inputValue(), "New conversation draft");
    // Raw renderer reload does not run the app's coordinated restart flush.
    // Await the asynchronous draft commits before testing their restoration.
    await page.evaluate(async () => {
      const { flushForUpdate, releaseUpdateFlush } = await import(`${location.origin}/src/updateFlush.ts`);
      await flushForUpdate(); releaseUpdateFlush();
    });
    assert.equal(nativePayloads.get(JSON.stringify(["test-account", "axiom.draft.v1:test-account:old-thread"]))?.payload.text, "Existing conversation draft");
    await page.reload();
    await input.waitFor();
    await page.waitForFunction(() => (document.querySelector("textarea[data-chat-input]") as HTMLTextAreaElement)?.value === "New conversation draft");
    await existing.click();
    await page.waitForFunction(() => (document.querySelector("textarea[data-chat-input]") as HTMLTextAreaElement)?.value === "Existing conversation draft");
    assert.equal(await input.inputValue(), "Existing conversation draft");
    await page.evaluate(() => (window as any).__deletionTest.setAccount("account-b"));
    await page.waitForFunction(() => (document.querySelector("textarea[data-chat-input]") as HTMLTextAreaElement)?.value === "");
    await input.fill("Account B draft");
    await page.evaluate(() => (window as any).__deletionTest.setAccount("test-account"));
    await page.waitForFunction(() => (document.querySelector("textarea[data-chat-input]") as HTMLTextAreaElement)?.value === "Existing conversation draft");
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("interrupted first-message setup survives reload without automatic dispatch", async () => {
  const { page, errors } = await openApp();
  try {
    await page.evaluate(() => (window as any).__deletionTest.holdSetup("new"));
    await page.locator("textarea[data-chat-input]").fill("Durable first message");
    await page.locator("textarea[data-chat-input]").press("Enter");
    await page.getByRole("status", { name: "Sending message" }).waitFor();
    await page.reload();
    const queue = page.getByRole("region", { name: "Message queue" });
    await queue.waitFor();
    assert.match(await queue.innerText(), /Durable first message/);
    assert.equal((await calls(page)).some((call) => call.method === "prompt"), false);
    await queue.getByRole("button", { name: "Review draft" }).click();
    await page.waitForFunction(() => (document.querySelector("textarea[data-chat-input]") as HTMLTextAreaElement)?.value === "Durable first message");
    await page.locator("textarea[data-chat-input]").press("Enter");
    await page.waitForFunction(() => (window as any).__deletionTest.calls.some((call: any) => call.method === "prompt"));
    assert.equal((await calls(page)).filter((call) => call.method === "prompt").length, 1);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

for (const width of [1320, 640]) {
  test(`code-only responses and large ordered-list markers fit at ${width}px`, async () => {
    const { page, errors } = await openApp();
    try {
      await page.setViewportSize({ width, height: 800 });
      await page.locator('[data-thread-id="old-thread"]').click();
      const text = "```typescript\nconst answer = 42;\n" + "// wide code ".repeat(80) + "\n```";
      await page.evaluate((text) => (window as any).__deletionTest.setTimeline([{ id: "code", kind: "assistant", text, status: "completed" }]), text);
      const code = page.locator(".markdown-prose pre");
      await code.waitFor();
      const dimensions = await code.evaluate((el) => ({ width: el.getBoundingClientRect().width, scroll: el.scrollWidth, viewport: el.clientWidth }));
      assert.ok(dimensions.width > 180, JSON.stringify(dimensions));
      assert.ok(dimensions.scroll > dimensions.viewport, "wide code scrolls inside its code block");
      const list = "999. First item\n1000. Second item\n1001. Third item";
      await page.evaluate((text) => (window as any).__deletionTest.setTimeline([{ id: "list", kind: "assistant", text, status: "completed" }]), list);
      const geometry = await page.locator(".markdown-prose ol").evaluate((el) => {
        const style = getComputedStyle(el);
        const canvas = document.createElement("canvas");
        const ctx = canvas.getContext("2d")!; ctx.font = style.font;
        return { padding: parseFloat(style.paddingInlineStart), marker: ctx.measureText("1001. ").width,
          documentWidth: document.documentElement.scrollWidth, viewport: innerWidth };
      });
      assert.ok(geometry.padding >= geometry.marker, JSON.stringify(geometry));
      assert.ok(geometry.documentWidth <= geometry.viewport);
      assert.deepEqual(errors, []);
    } finally { await page.close(); }
  });
}


test("two pending first messages continue independently while a third draft stays selected", async () => {
  const { page, errors } = await openApp();
  try {
    await page.evaluate(() => (window as any).__deletionTest.holdSetup("new"));
    for (const text of ["First parallel message", "Second parallel message"]) {
      await page.locator("textarea[data-chat-input]").fill(text);
      await page.locator("textarea[data-chat-input]").press("Enter");
      await page.getByRole("status", { name: "Sending message" }).waitFor();
      await page.getByRole("button", { name: "New thread", exact: true }).click();
    }
    await page.locator('[data-thread-id="old-thread"]').click();
    await page.locator("textarea[data-chat-input]").fill("Third independent draft");
    await page.evaluate(() => (window as any).__deletionTest.releaseSetup("new"));
    await page.waitForFunction(() => (window as any).__deletionTest.calls.filter((call: any) => call.method === "prompt").length === 2);
    const prompts = (await calls(page)).filter((call) => call.method === "prompt");
    assert.deepEqual(prompts.map((call) => call.text).sort(), ["First parallel message", "Second parallel message"]);
    assert.equal(new Set(prompts.map((call) => call.id)).size, 2);
    assert.equal(await page.locator("textarea[data-chat-input]").inputValue(), "Third independent draft");
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});


test("direct file bytes are sent intact through the attachment-aware bridge and survive transcript display", async () => {
  const { page, errors } = await openApp();
  try {
    const content = "local private content\n".repeat(10_000);
    await page.locator('.composer-shell input[type="file"]').setInputFiles({ name: "notes.txt", mimeType: "text/plain", buffer: Buffer.from(content) });
    await page.getByRole("button", { name: "Remove notes.txt" }).waitFor();
    await page.getByRole("button", { name: "Send", exact: true }).click();
    await page.waitForFunction(() => (window as any).__deletionTest.calls.some((call: any) => call.method === "attachments"));
    const call = (await calls(page)).find((call) => call.method === "attachments")!;
    assert.deepEqual(JSON.parse(call.text!), { text: "", attachments: [{ kind: "file", name: "notes.txt", file: { name: "notes.txt", mimeType: "text/plain", data: Buffer.from(content).toString("base64") } }] });
    await page.getByRole("region", { name: "Chat messages", exact: true }).getByText("notes.txt", { exact: true }).waitFor();
    assert.equal(await page.getByRole("button", { name: "Remove notes.txt" }).count(), 0);
    const skip = page.getByRole("checkbox", {name:/Skip earlier files for this message/});
    await skip.check();
    await page.locator("textarea[data-chat-input]").fill("skip once");
    await page.getByRole("button", {name:"Send", exact:true}).click();
    await page.waitForFunction(() => (window as any).__deletionTest.calls.some((call: any) => call.method === "skipFiles"));
    assert.equal(await skip.isChecked(), false);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

const tinyPng = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC", "base64");
for (const vision of [false, true]) {
  test(`image-only input respects model capability (${vision})`, async () => {
    const { page, errors } = await openApp("linux", false, [], "medium", vision);
    try {
      await page.locator('.composer-shell input[type="file"]').setInputFiles({ name: "pixel.png", mimeType: "image/png", buffer: tinyPng });
      await page.getByRole("button", { name: "Remove pixel.png" }).waitFor();
      const send = page.getByRole("button", { name: "Send", exact: true });
      if (!vision) {
        assert.ok(await send.isDisabled());
        await page.getByText("Choose a model that supports these image or file uploads.").waitFor();
      } else {
        await send.click();
        await page.waitForFunction(() => (window as any).__deletionTest.calls.some((call: any) => call.method === "attachments"));
        const call = (await calls(page)).find((call) => call.method === "attachments")!;
        const image = JSON.parse(call.text!).attachments[0].image;
        assert.equal(image.mimeType, "image/png");
        const decoded = await page.evaluate(async ({ original, sent }) => {
          const pixels = async (data: string) => {
            const element = new Image();
            element.src = `data:image/png;base64,${data}`;
            await element.decode();
            const canvas = document.createElement("canvas");
            canvas.width = element.naturalWidth; canvas.height = element.naturalHeight;
            const context = canvas.getContext("2d")!;
            context.drawImage(element, 0, 0);
            return [canvas.width, canvas.height, ...context.getImageData(0, 0, canvas.width, canvas.height).data];
          };
          return { original: await pixels(original), sent: await pixels(sent) };
        }, { original: tinyPng.toString("base64"), sent: image.data });
        assert.deepEqual(decoded.original.slice(0, 2), [1, 1]);
        assert.deepEqual(decoded.sent.slice(0, 2), [32, 32]);
        assert.ok(decoded.sent.slice(2).every((value, index) => value === decoded.original[2 + index % 4]),
          "the 32-pixel minimum preserves every original color and alpha channel");
      }
      assert.deepEqual(errors, []);
    } finally { await page.close(); }
  });
}

function textPdf(text: string): Buffer {
  const stream = `BT /F1 12 Tf 72 720 Td (${text}) Tj ET`;
  const objects = ["<< /Type /Catalog /Pages 2 0 R >>", "<< /Type /Pages /Kids [3 0 R] /Count 1 >>", "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>", "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>", `<< /Length ${stream.length} >>\nstream\n${stream}\nendstream`];
  let pdf = "%PDF-1.4\n";
  const offsets = [0];
  for (const [index, object] of objects.entries()) { offsets.push(pdf.length); pdf += `${index + 1} 0 obj\n${object}\nendobj\n`; }
  const xref = pdf.length;
  pdf += `xref\n0 6\n0000000000 65535 f \n${offsets.slice(1).map((offset) => String(offset).padStart(10, "0") + " 00000 n \n").join("")}trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n${xref}\n%%EOF`;
  return Buffer.from(pdf);
}

test("PDF bytes upload directly and unsupported documents keep the draft", async () => {
  const { page, errors } = await openApp("linux", false, [], "medium", false, false);
  try {
    await page.locator('.composer-shell input[type="file"]').setInputFiles({ name: "notes.pdf", mimeType: "application/pdf", buffer: textPdf("Local PDF fact") });
    await page.getByRole("button", { name: "Remove notes.pdf" }).waitFor();
    await page.getByRole("button", { name: "Send", exact: true }).click();
    await page.waitForFunction(() => (window as any).__deletionTest.calls.some((call: any) => call.method === "attachments"));
    const call = (await calls(page)).find((call) => call.method === "attachments")!;
    assert.equal(JSON.parse(call.text!).attachments[0].file.data, textPdf("Local PDF fact").toString("base64"));
    await page.locator("textarea[data-chat-input]").fill("Keep this draft");
    await page.locator('.composer-shell input[type="file"]').setInputFiles({ name: "binary.docx", mimeType: "application/octet-stream", buffer: Buffer.from("binary") });
    await page.getByRole("alert").filter({ hasText: "Choose a model that supports these image or file uploads." }).waitFor();
    assert.ok(await page.getByRole("button", { name: "Send", exact: true }).isDisabled());
    assert.equal(await page.locator("textarea[data-chat-input]").inputValue(), "Keep this draft");
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});


test("gift redemption shows the code, updates balance, retries safely and clears on account switch", async () => {
  const {page, errors} = await openApp();
  try {
    await page.evaluate(() => {
      (window as any).__giftCalls = [];
      (window as any).axiomDesktop.agent.redeemGiftCode = async (code: string, accountId: string) => {
        (window as any).__giftCalls.push({code, accountId});
        if ((window as any).__giftFail) throw new Error("Gift code is invalid or unavailable.");
        if ((window as any).__giftHold) await new Promise<void>(resolve => { (window as any).__giftRelease = resolve; });
        const status = {revision: 2, ledgerSequence: 2, currency: "microUSD", postedMicrousd: 25_000_000,
          availableMicrousd: 25_000_000, paidMicrousd: 25_000_000, trialMicrousd: 0,
          paymentReviewRequired: false, paymentAccount: null, zecUsdQuote: null};
        (window as any).__deletionTest.setBilling(status);
        return {creditedMicrousd: 25_000_000, alreadyRedeemed: false, status};
      };
    });
    await openAccountScreen(page, "Billing");
    const code = "AXG-AAAA-AAAA-AAAA-AAAA-AAAA-AAAA-AAAA-AAAA";
    const field = page.getByLabel("Gift code", {exact: true});
    await field.fill(code);
    assert.equal(await field.getAttribute("type"), "text");
    if (process.env.AXIOM_GIFT_CAPTURE_PATH) await page.screenshot({path: process.env.AXIOM_GIFT_CAPTURE_PATH, animations: "disabled"});
    await page.getByRole("button", {name: "Redeem", exact: true}).click();
    await page.getByRole("status").filter({hasText: "$25.00 added to your account."}).waitFor();
    assert.equal(await field.inputValue(), "");
    const calls = await page.evaluate(() => (window as any).__giftCalls);
    assert.deepEqual(calls, [{code, accountId: "test-account"}]);
    assert(!await page.locator("body").innerText().then(text => text.includes(code)));
    assert.equal(await page.evaluate(() => (window as any).__deletionTest.calls.filter((c: any) => c.method === "prompt").length), 0);
    await page.evaluate(() => { (window as any).__giftFail = true; });
    await field.fill(code);
    await page.getByRole("button", {name: "Redeem", exact: true}).click();
    await page.getByRole("alert").filter({hasText: "retry the same code safely"}).waitFor();
    assert.equal(await field.inputValue(), code, "retain the code for a safe retry");
    await page.evaluate(() => { (window as any).__giftFail = false; (window as any).__giftHold = true; });
    await page.getByRole("button", {name: "Redeem", exact: true}).click();
    await page.waitForFunction(() => !!(window as any).__giftRelease);
    assert.equal(await page.getByRole("button", {name: "Redeeming…", exact: true}).isDisabled(), true);
    await page.evaluate(() => (window as any).__deletionTest.setAccount("another-account"));
    // Let the account switch render before delivering the previous account's receipt.
    await page.waitForFunction(() => Array.from(document.querySelectorAll<HTMLInputElement>('input[name="gift-code"]'))
      .every(input => input.value.length === 0));
    await page.evaluate(() => (window as any).__giftRelease());
    assert.equal(await page.getByText("$25.00 added to your account.", {exact: true}).count(), 0);
    // Account navigation may dismiss Balance; whichever screen remains cannot retain the code.
    assert.equal(await page.locator('input[name="gift-code"]').evaluateAll(inputs => inputs.some(input => (input as HTMLInputElement).value.length > 0)), false);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});


for (const remembered of ["auto", "near-glm"]) test(`picker and composer name models without providers and preserve ${remembered} selection`, async () => {
  const model = (id: string, label: string, providerId: string, upstreamModel: string) => ({
    id, label, shortLabel: label, providerId, providerLabel: providerId === "near" ? "NEAR AI" : "Tinfoil",
    upstreamModel, thinkingLevels: [], contextWindowTokens: 32768, maxOutputTokens: 8192,
    autoCompactThresholdTokens: 27853, supportsImages: false, fileMimeTypes: [],
    inputPriceMicrousdPerMillionTokens: 500000, outputPriceMicrousdPerMillionTokens: 2000000,
  });
  const catalog = { models: [
    model("near-glm", "GLM 5.3 Flash", "near", "glm-5-3-flash"),
    model("tinfoil-a", "Gemma 4", "tinfoil", "gemma4-31b"),
    model("tinfoil-deepseek-v4-1-flash", "DeepSeek V4.1 Flash", "tinfoil", "deepseek-v4-1-flash"),
  ] };
  const { page, errors } = await openApp("linux", false, [], "provider_default", false, true, catalog, remembered);
  try {
    const currentLabel = remembered === "auto" ? "DeepSeek V4.1 Flash" : "GLM 5.3 Flash";
    const control = page.getByRole("button", { name: currentLabel, exact: true });
    await control.waitFor();
    await control.click();
    const picker = page.getByRole("dialog", { name: "Choose a model" });
    assert.equal(await picker.getByRole("group", { name: "Filter by host" }).count(), 0, "people choose models, not providers");
    assert.doesNotMatch(await picker.innerText(), /Tinfoil|NEAR AI/);
    assert.equal(await picker.locator("[data-model-tag-tone], .model-tag-dot").count(), 0);
    const list = picker.getByRole("group", { name: "Models" });
    assert.ok((await list.locator('[aria-current="true"]').innerText()).startsWith(currentLabel));
    const choices = list.getByRole("button");
    assert.deepEqual((await choices.allInnerTexts()).map(text => text.split("\n")[0]), ["DeepSeek V4.1 Flash", "Gemma 4", "GLM 5.3 Flash"]);
    await choices.first().click();
    const selected = page.getByRole("button", { name: "DeepSeek V4.1 Flash", exact: true });
    const logos = selected.locator("img");
    assert.deepEqual(await logos.evaluateAll(images => images.map(image => image.getAttribute("title"))), ["DeepSeek"]);
    assert.equal(await selected.getAttribute("title"), "Select model");
    await page.locator("textarea[data-chat-input]").fill("Keep the chosen model");
    await page.evaluate(() => window.dispatchEvent(new Event("focus")));
    assert.equal(await selected.isVisible(), true);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("new sessions default to NEAR's abliterated DeepSeek and fall back to Tinfoil's DeepSeek", async () => {
  const model = (id: string, label: string, providerId: string, upstreamModel: string) => ({
    id, label, shortLabel: label, providerId, providerLabel: providerId === "near" ? "NEAR AI" : "Tinfoil",
    upstreamModel, thinkingLevels: [], contextWindowTokens: 32768, maxOutputTokens: 8192,
    autoCompactThresholdTokens: 27853, supportsImages: false, fileMimeTypes: [],
    inputPriceMicrousdPerMillionTokens: 300000, outputPriceMicrousdPerMillionTokens: 1200000,
  });
  const tinfoil = model("tinfoil-deepseek-v4-1-flash", "DeepSeek V4.1 Flash", "tinfoil", "deepseek-v4-1-flash");
  const abliterated = model("deepseek-v4-1-flash-1017-abliterated", "DeepSeek V4.1 Flash Abliterated", "near", "deepseek-ai/DeepSeek-V4.1-Flash-1017-abliterated");
  for (const [models, expected] of [[[tinfoil, abliterated], "DeepSeek V4.1 Flash Abliterated"], [[tinfoil], "DeepSeek V4.1 Flash"]] as const) {
    const { page, errors } = await openApp("linux", false, [], "provider_default", false, true, { models: [...models] } as unknown as ListModelsResponse, "auto");
    try {
      await page.getByRole("button", { name: expected, exact: true }).waitFor();
      assert.deepEqual(errors, []);
    } finally { await page.close(); }
  }
});

test("a DeepSeek default upgrade leaves the old chat alone and a manual switch back survives reload", async () => {
  const model = (id: string, version: string) => ({
    id, label: `DeepSeek ${version}`, shortLabel: `DeepSeek ${version}`, providerId: "near", providerLabel: "NEAR AI",
    upstreamModel: `deepseek-ai/DeepSeek-V4.1-Flash-${version}-abliterated`, thinkingLevels: ["medium", "high"],
  });
  const catalog = { models: [model("test-model", "1017"), model("latest", "1214")] };
  const { page, errors } = await openApp("linux", false, [], "medium", false, true, catalog);
  try {
    const previous = page.getByRole("button", { name: "DeepSeek 1017", exact: true });
    const latest = page.getByRole("button", { name: "DeepSeek 1214", exact: true });
    await previous.waitFor();
    await page.locator('[data-thread-id="old-thread"]').click();
    await page.locator("[data-chat-scroll]").waitFor();
    await page.evaluate(() => window.__deletionTest.changeDefault("latest"));
    await previous.waitFor();
    await page.locator("[data-thinking-trigger]").click();
    await page.getByRole("menuitemradio", { name: "High", exact: true }).click();
    const input = page.locator("textarea[data-chat-input]");
    await input.fill("Continue this old chat");
    await input.press("Control+Enter");
    await page.waitForFunction(() => window.__deletionTest.calls.some(call => call.method === "prompt"));
    assert.equal(await previous.isVisible(), true);
    await page.getByRole("button", { name: "New thread", exact: true }).click();
    await latest.click();
    await page.getByRole("dialog", { name: "Choose a model" }).getByRole("button", { name: /DeepSeek 1017/ }).click();
    await previous.waitFor();
    assert.deepEqual((await calls(page)).filter(call => call.method === "default"), [{ method: "default", id: "test-model" }]);
    await page.reload();
    await previous.waitFor();
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("model picker filters by neutral catalog tags, capabilities and tag search", async () => {
  const tag = (id: string, label: string, tone: string, position: number) => ({ id, label, tone, position });
  const cheap = tag("cheap", "Cheap", "green", 10);
  const model = (id: string, label: string, providerId: string, tags: ReturnType<typeof tag>[], supportsImages = false) => ({
    id, label, shortLabel: label, providerId, providerLabel: providerId === "near" ? "NEAR AI" : "Tinfoil",
    upstreamModel: id, thinkingLevels: [], contextWindowTokens: 32768, maxOutputTokens: 8192,
    autoCompactThresholdTokens: 27853, supportsImages, fileMimeTypes: [],
    inputPriceMicrousdPerMillionTokens: 500000, outputPriceMicrousdPerMillionTokens: 2000000, tags,
  });
  const catalog = { models: [
    model("tinfoil-deepseek-v4-1-flash", "DeepSeek V4.1 Flash", "tinfoil", [cheap, tag("fast", "Fast", "blue", 20)]),
    model("tinfoil-kimi-k3", "Kimi K3", "tinfoil", [tag("intelligent", "Intelligent", "violet", 30)]),
    model("near-qwen", "Qwen3.6 35B", "near", [cheap, tag("uncensored", "Uncensored", "pink", 50)], true),
    model("near-minimax", "MiniMax M3", "near", [tag("new", "New", "orange", 1000)]),
  ] } as unknown as ListModelsResponse;
  const { page, errors } = await openApp("linux", false, [], "provider_default", false, true, catalog, "auto");
  try {
    await page.getByRole("button", { name: "DeepSeek V4.1 Flash", exact: true }).click();
    const picker = page.getByRole("dialog", { name: "Choose a model" });
    const tags = picker.getByRole("group", { name: "Filter by tag" });
    const rows = picker.getByRole("group", { name: "Models" }).locator(".model-row");
    const status = picker.locator('[aria-live="polite"]');
    assert.deepEqual(await tags.getByRole("button").allInnerTexts(), ["Uncensored", "Cheap", "Fast", "Intelligent", "New"]);
    assert.equal(await rows.count(), 4);
    assert.match(await rows.first().innerText(), /^DeepSeek V4.1 Flash\s*Cheap\s*Fast/);
    assert.equal(await picker.locator("[data-model-tag-tone], .model-tag-dot").count(), 0, "tags carry no catalog colours");
    assert.equal(await picker.getByRole("group", { name: "Filter by host" }).count(), 0);

    await tags.getByRole("button", { name: "Cheap", exact: true }).click();
    assert.equal(await rows.count(), 2);
    assert.equal(await tags.getByRole("button", { name: "Intelligent", exact: true }).isDisabled(), true);
    await picker.getByRole("button", { name: "Only models that accept images", exact: true }).click();
    assert.equal(await rows.count(), 1);
    assert.match(await rows.first().innerText(), /^Qwen3.6 35B/);
    assert.match(await status.innerText(), /^1 model: Cheap \+ Images$/);
    await page.evaluate(() => document.getAnimations().forEach(animation => animation.finish()));
    await picker.screenshot({ path: "/tmp/axiom-tagged-picker-filtered.png" });

    await picker.getByRole("button", { name: "Clear filters", exact: true }).click();
    assert.equal(await rows.count(), 4);
    await page.evaluate(() => document.getAnimations().forEach(animation => animation.finish()));
    await picker.screenshot({ path: "/tmp/axiom-tagged-picker.png" });
    await picker.getByRole("textbox", { name: "Search models" }).fill("new");
    assert.equal(await rows.count(), 1);
    assert.match(await rows.first().innerText(), /^MiniMax M3/);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("model picker reveals extra tags by pointer or keyboard without choosing a model", async () => {
  const tags = [
    { id: "cheap", label: "Cheap", tone: "green", position: 10 },
    { id: "intelligent", label: "Intelligent", tone: "violet", position: 20 },
    { id: "fast", label: "Fast", tone: "blue", position: 30 },
    { id: "coding", label: "Coding", tone: "amber", position: 40 },
  ];
  const catalog = { models: [{
    id: "tinfoil-deepseek-v4-1-flash", label: "DeepSeek V4.1 Flash", shortLabel: "DeepSeek V4.1 Flash",
    providerId: "tinfoil", providerLabel: "Tinfoil", upstreamModel: "deepseek-v4-1-flash",
    thinkingLevels: [], contextWindowTokens: 32768, maxOutputTokens: 8192, autoCompactThresholdTokens: 27853,
    supportsImages: true, fileMimeTypes: ["application/pdf"],
    inputPriceMicrousdPerMillionTokens: 600000, outputPriceMicrousdPerMillionTokens: 1450000, tags,
  }] } as ListModelsResponse;
  const { page, errors } = await openApp("linux", false, [], "provider_default", false, true, catalog, "auto");
  try {
    const control = page.getByRole("button", { name: "DeepSeek V4.1 Flash", exact: true });
    await control.click();
    const picker = page.getByRole("dialog", { name: "Choose a model" });
    const row = picker.locator(".model-row");
    const select = row.getByRole("button", { name: /^DeepSeek V4.1 Flash/ });
    const disclosure = row.locator("button[aria-expanded]");
    const coding = row.getByText("Coding", { exact: true });
    assert.equal(await disclosure.innerText(), "+1");
    assert.equal(await disclosure.getAttribute("aria-expanded"), "false");
    assert.equal(await coding.isVisible(), false);
    assert.equal(await row.locator("button button").count(), 0);

    await disclosure.click();
    assert.equal(await disclosure.getAttribute("aria-expanded"), "true");
    assert.equal(await coding.isVisible(), true);
    assert.equal(await select.getAttribute("aria-current"), "true");
    assert.equal(await picker.isVisible(), true);
    if (process.env.AXIOM_MODEL_TAG_SCREENSHOT) {
      await page.evaluate(() => { document.documentElement.dataset.theme = "dark"; });
      await picker.screenshot({ path: process.env.AXIOM_MODEL_TAG_SCREENSHOT, animations: "disabled" });
    }

    await disclosure.press("Enter");
    assert.equal(await coding.isVisible(), false);
    await disclosure.press("Space");
    assert.equal(await coding.isVisible(), true);
    await select.click();
    await picker.waitFor({ state: "detached" });

    const touch = await page.context().newCDPSession(page);
    await touch.send("Emulation.setTouchEmulationEnabled", { enabled: true });
    await page.setViewportSize({ width: 375, height: 740 });
    await control.press("Enter");
    await page.locator(".model-sheet").waitFor();
    await disclosure.click();
    assert.equal(await coding.isVisible(), true);
    assert.equal(await row.evaluate((element) => element.scrollWidth <= element.clientWidth), true);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("model picker is never clipped by the window or a clipping container", async () => {
  const model = (index: number) => ({
    id: `model-${index}`, label: `Model ${index}`, shortLabel: `Model ${index}`, providerId: index % 2 ? "near" : "tinfoil",
    providerLabel: index % 2 ? "NEAR AI" : "Tinfoil", upstreamModel: `model-${index}`, thinkingLevels: [],
    contextWindowTokens: 32768, maxOutputTokens: 8192, autoCompactThresholdTokens: 27853, supportsImages: index % 3 === 0,
    fileMimeTypes: [], inputPriceMicrousdPerMillionTokens: 500000, outputPriceMicrousdPerMillionTokens: 2000000,
    tags: [{ id: "cheap", label: "Cheap", tone: "green", position: 10 }],
  });
  const catalog = { models: Array.from({ length: 14 }, (_, index) => model(index)) } as unknown as ListModelsResponse;
  const { page, errors } = await openApp("linux", false, [], "provider_default", false, true, catalog, "auto");
  // Everything the picker draws must sit inside the window and inside every ancestor that clips overflow.
  const overflow = async () => {
    const result = await page.waitForFunction(() => {
    const picker = document.querySelector('[role="dialog"][aria-label="Choose a model"]') as HTMLElement;
    picker.getAnimations().forEach(animation => animation.finish());
    const rect = picker.getBoundingClientRect();
    const limits = [{ name: "window", top: 0, left: 0, right: document.documentElement.clientWidth, bottom: window.innerHeight }];
    for (let node = picker.parentElement; node; node = node.parentElement) {
      const style = getComputedStyle(node);
      if (style.overflowX === "visible" && style.overflowY === "visible") continue;
      const box = node.getBoundingClientRect();
      limits.push({ name: node.className, top: box.top, left: box.left, right: box.right, bottom: box.bottom });
    }
    const outside = limits.filter(limit => rect.top < limit.top - 0.5 || rect.left < limit.left - 0.5 || rect.right > limit.right + 0.5 || rect.bottom > limit.bottom + 0.5);
    const scrollable = picker.scrollHeight <= picker.clientHeight + 1 || getComputedStyle(picker).overflowY === "auto";
      // Allow the scroll and resize observers to place the picker after the viewport changes.
      if (outside.length || !scrollable || rect.height <= 60 || rect.width <= 200) return false;
      return { outside, scrollable, height: rect.height, width: rect.width };
    }, undefined, { polling: "raf" });
    try { return await result.jsonValue(); }
    finally { await result.dispose(); }
  };
  try {
    for (const [width, height, hostTop] of [[1280, 900, 0], [1280, 900, 320], [960, 640, 0], [960, 640, 200], [900, 520, 140], [960, 400, 0], [960, 400, 110]] as const) {
      await page.setViewportSize({ width, height });
      // A web host frames the chat lower on the page inside its own clipping panel.
      await page.evaluate((top) => {
        const root = document.getElementById("root")!;
        Object.assign(root.style, top ? { position: "fixed", inset: `${top}px 24px 16px 24px`, height: "auto", overflow: "hidden" } : { position: "", inset: "", height: "", overflow: "" });
        window.dispatchEvent(new Event("resize"));
      }, hostTop);
      await page.locator('button[title="Select model"]').click();
      const picker = page.getByRole("dialog", { name: "Choose a model" });
      await picker.waitFor();
      const result = await overflow();
      assert.equal(await picker.getByRole("textbox", { name: "Search models" }).evaluate(input => document.activeElement === input), true);
      assert.deepEqual(result.outside, [], `picker clipped at ${width}x${height} with host top ${hostTop}`);
      assert.equal(result.scrollable, true, `picker content unreachable at ${width}x${height}`);
      assert.ok(result.height > 60 && result.width > 200, `picker collapsed at ${width}x${height}`);
      await page.keyboard.press("Escape");
      await picker.waitFor({ state: "detached" });
    }
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("one row per model starts new threads on the best provider and keeps each thread's provider", async () => {
  const model = (id: string, providerId: string, upstreamModel: string, label: string, prices: [number, number], images: boolean, files: boolean) => ({
    id, label, shortLabel: label, providerId, providerLabel: providerId === "near" ? "NEAR AI" : "Tinfoil",
    upstreamModel, thinkingLevels: [], contextWindowTokens: 32768, maxOutputTokens: 8192, autoCompactThresholdTokens: 27853,
    supportsImages: images, fileMimeTypes: files ? ["application/pdf"] : [],
    inputPriceMicrousdPerMillionTokens: prices[0], outputPriceMicrousdPerMillionTokens: prices[1],
  });
  // Tinfoil is cheaper on average, but only NEAR accepts images: more capabilities win first.
  const tinfoil = (images: boolean) => model("tinfoil-deepseek-v4-1-flash", "tinfoil", "deepseek-v4-1-flash", "DeepSeek V4.1 Flash", [200_000, 800_000], images, true);
  const near = model("deepseek-v4-1-flash", "near", "deepseek-ai/DeepSeek-V4.1-Flash", "DeepSeek V4.1 Flash", [280_000, 1_100_000], true, true);
  const glm = model("glm-5-3", "near", "zai-org/GLM-5.3", "GLM 5.3", [900_000, 3_200_000], false, false);
  const catalog = { models: [tinfoil(false), near, glm] } as unknown as ListModelsResponse;
  const { page, errors } = await openApp("linux", false, [], "provider_default", false, true, catalog, "tinfoil-deepseek-v4-1-flash");
  try {
    const control = page.getByRole("button", { name: "DeepSeek V4.1 Flash", exact: true });
    await control.click();
    const picker = page.getByRole("dialog", { name: "Choose a model" });
    const rows = picker.getByRole("group", { name: "Models" }).getByRole("button");
    assert.equal(await rows.count(), 2, "both providers of DeepSeek share one row");
    assert.match(await picker.locator(".model-row").first().innerText(), /^DeepSeek V4.1 Flash[\s\S]*\$0\.28 in, \$1\.1 out/, "the row shows the price of the provider it will use");
    assert.match(await picker.locator('[aria-live="polite"]').innerText(), /^2 models$/);
    await page.keyboard.press("Escape");

    await page.locator("textarea[data-chat-input]").fill("Start on the best provider");
    await page.locator("textarea[data-chat-input]").press("Control+Enter");
    await page.waitForFunction(() => (window as any).__deletionTest.calls.some((call: any) => call.method === "prompt"));
    const started = await page.evaluate(() => (window as any).__deletionTest.settingsCalls.at(-1));
    assert.equal(started.model, "deepseek-v4-1-flash", "a remembered Tinfoil choice still starts on the provider with more capabilities");

    // Tinfoil now matches NEAR's capabilities and is cheaper. The running thread keeps NEAR.
    await page.evaluate((models) => {
      (window as any).axiomDesktop.agent.listModels = async () => ({ models });
      window.dispatchEvent(new Event("focus"));
    }, [tinfoil(true), near, glm]);
    await page.waitForFunction(() => document.querySelector(".composer-shell")?.textContent?.includes("DeepSeek V4.1 Flash"));
    const before = await page.evaluate(() => (window as any).__deletionTest.settingsCalls.length);
    await control.click();
    const selectedRow = picker.getByRole("group", { name: "Models" }).locator('[aria-current="true"]');
    await page.waitForFunction(() => document.querySelector('[role="dialog"] [aria-current="true"]')?.closest(".model-row")?.textContent?.includes("$0.28 in"));
    assert.match(await selectedRow.innerText(), /^DeepSeek V4.1 Flash/);
    await selectedRow.click();
    await page.waitForTimeout(100);
    const after = await page.evaluate((start) => (window as any).__deletionTest.settingsCalls.slice(start), before);
    assert.ok(after.every((request: any) => request.model === undefined || request.model === "deepseek-v4-1-flash"), JSON.stringify(after));

    // A new thread picks again and now gets Tinfoil.
    await page.getByRole("button", { name: "New thread", exact: true }).click();
    await page.locator("textarea[data-chat-input]").fill("New thread, new choice");
    const prompts = (await calls(page)).filter(call => call.method === "prompt").length;
    await page.locator("textarea[data-chat-input]").press("Control+Enter");
    await page.waitForFunction((count) => (window as any).__deletionTest.calls.filter((call: any) => call.method === "prompt").length > count, prompts);
    const restarted = await page.evaluate(() => (window as any).__deletionTest.settingsCalls.at(-1));
    assert.equal(restarted.model, "tinfoil-deepseek-v4-1-flash");
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("model picker greys out the models of a temporarily unavailable provider", async () => {
  const model = (id: string, label: string, providerId: string, priced = true) => ({
    id, label, shortLabel: label, providerId, providerLabel: providerId === "near" ? "NEAR AI" : "Tinfoil",
    upstreamModel: id, thinkingLevels: [], contextWindowTokens: 32768, maxOutputTokens: 8192,
    autoCompactThresholdTokens: 27853, supportsImages: false, fileMimeTypes: [],
    ...(priced ? { inputPriceMicrousdPerMillionTokens: 500000, outputPriceMicrousdPerMillionTokens: 2000000 } : {}),
  });
  const catalog = {
    models: [model("tinfoil-deepseek-v4-1-flash", "DeepSeek V4.1 Flash", "tinfoil"), model("tinfoil-kimi-k3", "Kimi K3", "tinfoil")],
    unavailableModels: [model("near-qwen", "Qwen3.6 35B", "near", false), model("near-minimax", "MiniMax M3", "near", false), { id: "broken" }],
  } as unknown as ListModelsResponse;
  const { page, errors } = await openApp("linux", false, [], "provider_default", false, true, catalog, "auto");
  try {
    await page.getByRole("button", { name: "DeepSeek V4.1 Flash", exact: true }).click();
    const picker = page.getByRole("dialog", { name: "Choose a model" });
    const rows = picker.getByRole("group", { name: "Models" }).getByRole("button", { includeHidden: true });
    assert.equal(await rows.count(), 4);
    assert.deepEqual(await rows.evaluateAll(buttons => buttons.map(button => (button as HTMLButtonElement).disabled)), [false, false, true, true]);
    assert.match(await picker.locator(".model-row").nth(2).innerText(), /^MiniMax M3[\s\S]*Temporarily unavailable/);
    assert.doesNotMatch(await picker.innerText(), /NEAR AI|Tinfoil/);
    assert.equal(await rows.nth(2).getAttribute("title"), "Temporarily unavailable");
    assert.match(await picker.locator('[aria-live="polite"]').innerText(), /^2 models, 2 temporarily unavailable$/);
    await page.evaluate(() => document.getAnimations().forEach(animation => animation.finish()));
    if (process.env.AXIOM_UNAVAILABLE_MODEL_SCREENSHOT) {
      await picker.screenshot({ path: process.env.AXIOM_UNAVAILABLE_MODEL_SCREENSHOT });
    }

    // An unavailable row cannot become the selection.
    await rows.nth(2).click({ force: true });
    assert.equal(await picker.isVisible(), true);
    await picker.getByRole("textbox", { name: "Search models" }).fill("qwen");
    assert.equal(await rows.count(), 1);
    assert.equal(await rows.first().isDisabled(), true);
    await rows.first().click({ force: true });
    await page.keyboard.press("Escape");
    await page.getByRole("button", { name: "DeepSeek V4.1 Flash", exact: true }).waitFor();
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("catalog refresh withdraws saved models and shows upload icons", async () => {
  const { page, errors } = await openApp();
  try {
    await page.evaluate(() => {
      (window as any).axiomDesktop.agent.listModels = async () => ({models: [{
        id: "tinfoil-new-vision", label: "New vision", shortLabel: "New vision",
        providerId: "tinfoil", providerLabel: "Tinfoil", upstreamModel: "new-vision",
        thinkingLevels: [], contextWindowTokens: 32768, autoCompactThresholdTokens: 27853,
        supportsImages: true, fileMimeTypes: ["text/plain", "application/pdf"],
        inputPriceMicrousdPerMillionTokens: 500000, outputPriceMicrousdPerMillionTokens: 2000000,
      }]});
      window.dispatchEvent(new Event("focus"));
    });
    const unavailable = page.getByRole("button", { name: "Model unavailable", exact: true });
    await unavailable.waitFor();
    await page.locator("textarea[data-chat-input]").fill("Keep this model choice explicit");
    assert.ok(await page.getByRole("button", { name: "Send", exact: true }).isDisabled());
    await unavailable.click();
    const picker = page.getByRole("dialog", {name: "Choose a model"});
    await picker.getByRole("button", { name: /New vision/ }).waitFor();
    assert.equal(await picker.getByRole("img", {name:"Image uploads"}).count(), 1);
    assert.equal(await picker.getByRole("img", {name:"File uploads"}).count(), 1);
    assert.equal(await picker.locator('img[title="Tinfoil"]').count(), 0, "rows do not name the provider");
    assert.doesNotMatch(await picker.innerText(), /: Images|File uploads/);
    await page.evaluate(() => document.getAnimations().forEach(animation => animation.finish()));
    await page.screenshot({path:"/tmp/axiom-provider-picker.png"});
    await picker.getByRole("button", {name:/New vision/}).click();
    assert.ok(await page.getByRole("button", { name: "Send", exact: true }).isEnabled());
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("dismissing reply errors preserves failed output and allows new notices", async () => {
  const { page, errors } = await openApp();
  try {
    await page.getByRole("button", { name: "Viewed Existing thread", exact: true }).click();
    const reply = { id: "partial", turnId: "failed-turn", kind: "assistant" as const, text: "Partial reply", status: "failed", terminalVerified: false };
    const transcript = page.getByRole("region", { name: "Chat messages" });
    await page.evaluate((reply) => (window as any).__deletionTest.setTimeline([reply], false), reply);
    const alert = transcript.getByRole("alert");
    await alert.getByText("The reply couldn’t finish. Try again.", { exact: true }).waitFor();
    await alert.getByRole("button", { name: "Dismiss notice", exact: true }).click();
    assert.equal(await alert.count(), 0);
    assert.equal(await transcript.getByText("Partial reply", { exact: true }).isVisible(), true);
    assert.equal(await transcript.getByRole("button", { name: "Copy", exact: true }).isDisabled(), true);
    const firstError = { id: "failure-1", turnId: "failed-turn", kind: "error" as const, text: "stream response identity changed" };
    for (const failure of [firstError, { ...firstError, text: "invalid authenticated SSE framing" }, { ...firstError, id: "failure-2" }]) {
      await page.evaluate(({ reply, failure }) => (window as any).__deletionTest.setTimeline([reply, failure], false), { reply, failure });
      await alert.getByText(failure.text, { exact: true }).waitFor();
      assert.equal(await alert.count(), 1);
      await alert.getByRole("button", { name: "Dismiss notice", exact: true }).click();
      assert.equal(await alert.count(), 0);
    }
    const stored = await page.evaluate(async () => {
      const state = await (window as any).axiomDesktop.agent.getState();
      return state.sessions["old-thread"].timeline;
    });
    assert.deepEqual(stored, [reply, { ...firstError, id: "failure-2" }]);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("Retry continues the latest failed turn without submitting a visible prompt or changing the draft", async () => {
  const { page, errors } = await openApp();
  try {
    await page.getByRole("button", { name: "Viewed Existing thread", exact: true }).click();
    const timeline = [
      { id: "original", turnId: "failed-turn", kind: "user", text: "Generate the original image", status: "completed" },
      { id: "partial", turnId: "failed-turn", kind: "assistant", text: "Partial reply", status: "failed", terminalVerified: false },
      { id: "failure", turnId: "failed-turn", kind: "error", text: "stream response identity changed" },
    ];
    await page.evaluate((timeline) => (window as any).__deletionTest.setTimeline(timeline), timeline);
    const draft = page.locator("textarea[data-chat-input]");
    await draft.fill("Keep my next question");
    const transcript = page.getByRole("region", { name: "Chat messages" });
    const alert = transcript.getByRole("alert");
    await alert.getByText("stream response identity changed", { exact: true }).waitFor();
    await alert.getByRole("button", { name: "Retry", exact: true }).click();
    await page.waitForFunction(() => (window as any).__deletionTest.calls.some((call: any) => call.method === "continue"));
    assert.equal((await calls(page)).filter(call => call.method === "continue").length, 1);
    assert.equal((await calls(page)).some(call => ["prompt", "attachments"].includes(call.method)), false);
    assert.equal(await draft.inputValue(), "Keep my next question");
    const stored = await page.evaluate(async () => (await (window as any).axiomDesktop.agent.getState()).sessions["old-thread"].timeline);
    assert.deepEqual(stored, timeline);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("top error banners dismiss without clearing native errors and show new failures", async () => {
  const { page, errors } = await openApp();
  try {
    await page.evaluate(() => (window as any).__deletionTest.setError("Connection lost"));
    const alert = page.getByRole("alert");
    await alert.getByText("Connection lost", { exact: true }).waitFor();
    assert.equal(await alert.evaluate((node) => getComputedStyle(node).position), "absolute");
    await alert.getByRole("button", { name: "Dismiss notice", exact: true }).click();
    assert.equal(await alert.count(), 0);
    assert.equal(await page.evaluate(async () => (await (window as any).axiomDesktop.agent.getState()).error), "Connection lost");
    await page.evaluate(() => (window as any).__deletionTest.setError("Connection lost"));
    assert.equal(await alert.count(), 0);
    await page.evaluate(() => (window as any).__deletionTest.setError("Connection failed again"));
    await alert.getByText("Connection failed again", { exact: true }).waitFor();
    await alert.getByRole("button", { name: "Dismiss notice", exact: true }).click();
    await page.evaluate(() => (window as any).__deletionTest.setError(null));
    await page.evaluate(() => (window as any).__deletionTest.setError("Connection failed again"));
    await alert.getByText("Connection failed again", { exact: true }).waitFor();
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

for (const existing of [false, true]) {
  test(`attachment cards and image previews remain visible through sending (${existing ? "existing" : "new"} thread)`, async () => {
    const { page, errors } = await openApp("linux", false, [], "medium", true, false);
    try {
      if (existing) await page.locator('[data-thread-id="old-thread"]').click();
      await page.evaluate((existing) => {
        const app = (window as any).__deletionTest;
        for (const stage of existing ? ["prompt"] : ["new", "settings", "prompt"]) app.holdSetup(stage);
        (window as any).__previewReads = 0;
        (window as any).axiomDesktop.agent.getAttachments = async () => {
          (window as any).__previewReads++;
          throw new Error("Newly sent attachments must use their local previews");
        };
      }, existing);
      await page.locator('.composer-shell input[type="file"]').setInputFiles([
        { name: "pixel.png", mimeType: "image/png", buffer: tinyPng },
        { name: "notes.txt", mimeType: "text/plain", buffer: Buffer.from("Original file bytes") },
      ]);
      await page.getByRole("button", { name: "Remove notes.txt" }).waitFor();
      await page.waitForFunction(() => document.querySelector<HTMLImageElement>('[data-attachment-card] img')?.naturalWidth === 32);
      await page.locator("textarea[data-chat-input]").fill("What is in these files?");
      await page.evaluate(() => {
        const state = { running: true, missing: 0, frames: 0 };
        (window as any).__previewContinuity = state;
        const observe = () => {
          if (!state.running) return;
          state.frames++;
          const image = document.querySelector<HTMLImageElement>('[data-attachment-card] img[alt="pixel.png"]');
          if (!image?.complete || !image.naturalWidth) state.missing++;
          requestAnimationFrame(observe);
        };
        requestAnimationFrame(observe);
      });
      await page.getByRole("button", { name: "Send", exact: true }).click();
      const cards = page.locator("[data-attachment-card]");
      if (!existing) {
        await page.getByRole("status", { name: "Sending message" }).waitFor();
        assert.equal(await cards.count(), 2);
        assert.equal(await page.getByRole("img", { name: "pixel.png" }).isVisible(), true);
        if (process.env.AXIOM_ATTACHMENT_CAPTURE) await page.screenshot({ path: `${process.env.AXIOM_ATTACHMENT_CAPTURE}/sending.png`, animations: "disabled" });
        await page.evaluate(() => (window as any).__deletionTest.releaseSetup("new"));
        await page.waitForFunction(() => (window as any).__deletionTest.settingsCalls.length > 0);
        assert.equal(await cards.count(), 2);
        await page.evaluate(() => (window as any).__deletionTest.releaseSetup("settings"));
      }
      await page.waitForFunction(() => (window as any).__deletionTest.calls.some((call: any) => call.method === "attachments"));
      assert.equal(await cards.count(), 2);
      assert.equal(await page.getByRole("img", { name: "pixel.png" }).isVisible(), true);
      await page.evaluate(() => (window as any).__deletionTest.releaseSetup("prompt"));
      const transcript = page.getByRole("region", { name: "Chat messages", exact: true });
      await transcript.getByRole("img", { name: "pixel.png" }).waitFor();
      await page.getByRole("button", { name: "Edit message", exact: true }).waitFor();
      await page.locator("textarea[data-chat-input]").fill("Next message");
      assert.equal(await cards.count(), 2);
      assert.equal(await transcript.getByText("notes.txt", { exact: true }).count(), 1);
      assert.equal(await page.evaluate(() => (window as any).__previewReads), 0);
      const continuity = await page.evaluate(() => {
        const state = (window as any).__previewContinuity;
        state.running = false;
        return state;
      });
      assert.ok(continuity.frames > 0);
      assert.equal(continuity.missing, 0, "no painted frame drops the image preview during handoff");
      const bounds = await transcript.locator("[data-attachment-card]").first().boundingBox();
      assert.ok(bounds && bounds.width < 200 && bounds.height > 140, "attachments use compact cards rather than full-width bars");
      if (!existing && process.env.AXIOM_ATTACHMENT_CAPTURE) {
        await page.emulateMedia({ colorScheme: "dark" });
        await page.waitForFunction(() => document.documentElement.dataset.theme === "dark");
        await page.screenshot({ path: `${process.env.AXIOM_ATTACHMENT_CAPTURE}/sent-dark.png`, animations: "disabled" });
      }
      assert.deepEqual(errors, []);
    } finally { await page.close(); }
  });
}

test("saved image cards load previews automatically and discard late results after an account switch", async () => {
  const { page, errors } = await openApp("linux", false, [], "medium", true);
  try {
    await page.locator('[data-thread-id="old-thread"]').click();
    await page.evaluate(() => {
      (window as any).__previewReads = 0;
      (window as any).axiomDesktop.agent.getAttachments = async () => {
        (window as any).__previewReads++;
        return new Promise((resolve) => { (window as any).__resolvePreview = resolve; });
      };
      (window as any).__deletionTest.setTimeline([{ id: "saved-image", kind: "user", text: "Saved picture", status: "completed",
        raw: { metadata: { attachments: [{ name: "saved.png", kind: "image" }] } } }]);
    });
    await page.waitForFunction(() => (window as any).__previewReads === 1);
    assert.equal(await page.locator("[data-attachment-card]").count(), 1);
    await page.evaluate(() => (window as any).__resolvePreview({ attachments: [] }));
    await page.getByRole("button", { name: "Retry preview" }).waitFor();
    assert.equal(await page.getByText("saved.png", { exact: true }).count(), 1, "failed previews keep their cards");
    await page.getByRole("button", { name: "Retry preview" }).click();
    await page.waitForFunction(() => (window as any).__previewReads === 2);
    const file = { kind: "image", name: "saved.png", image: { mimeType: "image/png", data: tinyPng.toString("base64") } };
    await page.evaluate((file) => (window as any).__resolvePreview({ attachments: [file] }), file);
    await page.getByRole("img", { name: "saved.png" }).waitFor();
    await page.getByRole("button", { name: "New thread", exact: true }).click();
    await page.locator('[data-thread-id="old-thread"]').click();
    await page.waitForFunction(() => (window as any).__previewReads === 3);
    await page.evaluate(() => {
      (window as any).__oldResolvePreview = (window as any).__resolvePreview;
      (window as any).__deletionTest.setAccount("different-account");
    });
    await page.waitForFunction(() => (window as any).__previewReads === 4);
    await page.evaluate(async (file) => {
      (window as any).__oldResolvePreview({ attachments: [file] });
      await new Promise(requestAnimationFrame);
    }, file);
    assert.equal(await page.getByRole("img", { name: "saved.png" }).count(), 0);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

for (const existing of [false, true]) {
  test(`files dropped across the ${existing ? "conversation" : "welcome"} panel attach once and nested drags keep feedback`, async () => {
    const { page, errors } = await openApp("linux", false, [], "medium", true);
    try {
      if (existing) await page.locator('[data-thread-id="old-thread"]').click();
      const zone = page.locator("[data-chat-drop-zone]");
      for (const [index, selector] of ["[data-chat-drop-zone]", "[data-chat-drop-zone] header", "textarea[data-chat-input]"].entries()) {
        await page.waitForFunction(() => (document.querySelector('button[aria-label="Add files or create media"]') as HTMLButtonElement | null)?.disabled === false);
        const transfer = await page.evaluateHandle((name) => {
          const data = new DataTransfer();
          data.items.add(new File(["Dropped original bytes"], name, { type: "text/plain" }));
          return data;
        }, `drop-${index}.txt`);
        await zone.dispatchEvent("dragenter", { dataTransfer: transfer });
        await page.locator("textarea[data-chat-input]").dispatchEvent("dragenter", { dataTransfer: transfer });
        await page.locator("textarea[data-chat-input]").dispatchEvent("dragleave", { dataTransfer: transfer });
        assert.equal(await page.locator("[data-file-drop-overlay]").isVisible(), true);
        if (!existing && index === 0 && process.env.AXIOM_ATTACHMENT_CAPTURE) await page.screenshot({ path: `${process.env.AXIOM_ATTACHMENT_CAPTURE}/drop-zone.png`, animations: "disabled" });
        await page.locator(selector).dispatchEvent("dragover", { dataTransfer: transfer });
        await page.locator(selector).dispatchEvent("drop", { dataTransfer: transfer });
        await page.getByRole("button", { name: `Remove drop-${index}.txt` }).waitFor();
        assert.equal(await page.locator("[data-attachment-card]").count(), index + 1);
        assert.equal(await page.locator("[data-file-drop-overlay]").count(), 0);
        await transfer.dispose();
      }
      const textDrag = await page.evaluateHandle(() => {
        const data = new DataTransfer(); data.setData("text/plain", "Selected text"); return data;
      });
      await zone.dispatchEvent("dragenter", { dataTransfer: textDrag });
      assert.equal(await page.locator("[data-file-drop-overlay]").count(), 0);
      await textDrag.dispose();
      const outside = await page.evaluateHandle(() => {
        const data = new DataTransfer(); data.items.add(new File(["Outside"], "outside.txt", { type: "text/plain" })); return data;
      });
      await page.getByPlaceholder("Search threads").dispatchEvent("drop", { dataTransfer: outside });
      assert.equal(await page.locator("[data-attachment-card]").count(), 3);
      await page.getByRole("button", { name: "Agent", exact: true }).click();
      const dialog = page.getByRole("dialog", { name: "Agent settings" });
      await dialog.dispatchEvent("dragenter", { dataTransfer: outside });
      await dialog.dispatchEvent("drop", { dataTransfer: outside });
      assert.equal(await page.locator("[data-file-drop-overlay]").count(), 0);
      await dialog.getByRole("button", { name: "Close Agent settings", exact: true }).click();
      assert.equal(await page.locator("[data-attachment-card]").count(), 3, "a dialog outside the panel does not attach files");
      await outside.dispose();
      assert.deepEqual(errors, []);
    } finally { await page.close(); }
  });
}

test("files dropped in Composer mode reach the reference picker instead of being swallowed by chat drop capture", async () => {
  const { page, errors } = await openApp("linux", false, [], "medium", true);
  try {
    await page.locator("[data-composer-mode-toggle]").click();
    const dropzone = page.locator(".cm-dropzone");
    await dropzone.waitFor();
    const refsCard = page.locator(".cm-references");

    // Drag a PNG onto the reference dropzone and move over a nested child without flickering.
    const pngState = await page.evaluate(async () => {
      const target = document.querySelector(".cm-dropzone")!;
      const child = document.querySelector(".cm-dropzone-title")!;
      const data = new DataTransfer();
      data.items.add(new File([new Uint8Array([137, 80, 78, 71])], "ref-one.png", { type: "image/png" }));
      const dropEffects: string[] = [];
      let currentDropEffect = "none";
      Object.defineProperty(data, "dropEffect", {
        get: () => currentDropEffect,
        set: (value: string) => { currentDropEffect = value; dropEffects.push(value); },
        configurable: true,
      });
      target.dispatchEvent(new DragEvent("dragenter", { bubbles: true, cancelable: true, dataTransfer: data }));
      child.dispatchEvent(new DragEvent("dragenter", { bubbles: true, cancelable: true, dataTransfer: data }));
      child.dispatchEvent(new DragEvent("dragleave", { bubbles: true, cancelable: true, dataTransfer: data }));
      const over = new DragEvent("dragover", { bubbles: true, cancelable: true, dataTransfer: data });
      target.dispatchEvent(over);
      await new Promise(requestAnimationFrame);
      await new Promise(requestAnimationFrame);
      const draggingBeforeDrop = document.querySelector(".cm-references")?.hasAttribute("data-dragging") ?? false;
      const chatOverlayVisible = document.querySelector("[data-file-drop-overlay]") !== null;
      const drop = new DragEvent("drop", { bubbles: true, cancelable: true, dataTransfer: data });
      target.dispatchEvent(drop);
      return {
        overDefaultPrevented: over.defaultPrevented,
        dropEffects,
        draggingBeforeDrop,
        chatOverlayVisible,
        dropDefaultPrevented: drop.defaultPrevented,
      };
    });
    assert.equal(pngState.overDefaultPrevented, true);
    assert.deepEqual(pngState.dropEffects, ["copy"]);
    assert.equal(pngState.draggingBeforeDrop, true);
    assert.equal(pngState.chatOverlayVisible, false);
    assert.equal(pngState.dropDefaultPrevented, true);
    await page.getByRole("img", { name: "Reference 1" }).waitFor();
    assert.equal(await refsCard.getAttribute("data-dragging"), null);

    // Dropping a .jpg with empty MIME type anywhere inside Composer still attaches it as a reference.
    await page.evaluate(() => {
      const history = document.querySelector(".cm-history")!;
      const data = new DataTransfer();
      data.items.add(new File([new Uint8Array([255, 216, 255])], "ref-two.jpg", { type: "" }));
      history.dispatchEvent(new DragEvent("dragover", { bubbles: true, cancelable: true, dataTransfer: data }));
      history.dispatchEvent(new DragEvent("drop", { bubbles: true, cancelable: true, dataTransfer: data }));
    });
    await page.getByRole("img", { name: "Reference 2" }).waitFor();

    // Unhandled drops outside Composer (like the stage header) are still prevented from navigating.
    const headerOver = await page.evaluate(() => {
      const header = document.querySelector("[data-chat-drop-zone] header")!;
      const data = new DataTransfer();
      data.items.add(new File([new Uint8Array([137, 80, 78, 71])], "outside.png", { type: "image/png" }));
      const dropEffects: string[] = [];
      let currentDropEffect = "copy";
      Object.defineProperty(data, "dropEffect", {
        get: () => currentDropEffect,
        set: (value: string) => { currentDropEffect = value; dropEffects.push(value); },
        configurable: true,
      });
      const over = new DragEvent("dragover", { bubbles: true, cancelable: true, dataTransfer: data });
      header.dispatchEvent(over);
      return { defaultPrevented: over.defaultPrevented, dropEffects };
    });
    assert.equal(headerOver.defaultPrevented, true);
    assert.deepEqual(headerOver.dropEffects, ["none"]);

    // Returning to chat shows no leaked attachments and chat drag-and-drop still works.
    await page.locator("[data-composer-mode-exit]").click();
    assert.equal(await page.locator("[data-attachment-card]").count(), 0);
    await page.waitForFunction(() => (document.querySelector('button[aria-label="Add files or create media"]') as HTMLButtonElement | null)?.disabled === false);
    const chatTransfer = await page.evaluateHandle(() => {
      const data = new DataTransfer();
      data.items.add(new File(["Back in chat"], "chat-drop.txt", { type: "text/plain" }));
      return data;
    });
    await page.locator("[data-chat-drop-zone]").dispatchEvent("dragover", { dataTransfer: chatTransfer });
    await page.locator("[data-chat-drop-zone]").dispatchEvent("drop", { dataTransfer: chatTransfer });
    await page.getByRole("button", { name: "Remove chat-drop.txt" }).waitFor();
    await chatTransfer.dispose();
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("the composer has no Images toggle and image uploads follow the selected model", async () => {
  for (const vision of [false, true]) {
    const { page, errors } = await openApp("linux", false, [], "medium", vision);
    try {
      assert.equal(await page.getByRole("button", { name: "Images", exact: true }).count(), 0);
      const accept = await page.locator('.composer-shell input[type="file"]').getAttribute("accept");
      if (vision) assert.match(accept!, /image\/png/);
      else assert.doesNotMatch(accept!, /image\//);
      assert.match(accept!, /application\/pdf/, "document capability remains separate from vision");
      await page.locator('[data-thread-id="old-thread"]').click();
      assert.equal(await page.getByRole("button", { name: "Images", exact: true }).count(), 0);
      assert.deepEqual(errors, []);
    } finally { await page.close(); }
  }
});

test("response actions stay hidden while the model prepares and runs a tool call", async () => {
  const { page, errors } = await openApp();
  try {
    await page.locator('[data-thread-id="old-thread"]').click();
    const user: ClientTimelineItem = { id: "question", turnId: "active-test-turn", kind: "user", text: "Check the result", status: "completed" };
    const intro: ClientTimelineItem = { id: "intro", turnId: "active-test-turn", kind: "assistant", text: "I will prepare the tool call.", status: "completed" };
    const tool: ClientTimelineItem = { id: "tool", turnId: "active-test-turn", kind: "tool", text: "", status: "in_progress", tool: {
      callId: "tool", title: "Inspect result", name: "inspect_result", kind: "other", status: "in_progress", input: {}, content: [], locations: [],
    } };
    const completedTool = { ...tool, status: "completed", tool: { ...tool.tool!, status: "completed" } };
    const final: ClientTimelineItem = { id: "answer", turnId: "active-test-turn", kind: "assistant", text: "The result is ready.", status: "completed" };
    const stages = [[user, { ...intro, status: "streaming" }], [user, intro], [user, intro, tool], [user, intro, completedTool], [user, intro, completedTool, final]];
    const transcript = page.getByRole("region", { name: "Chat messages" });
    for (const timeline of stages) {
      await page.evaluate(timeline => (window as any).__deletionTest.setTimeline(timeline, true), timeline);
      await page.getByRole("button", { name: "Stop generating", exact: true }).waitFor();
      assert.equal(await transcript.getByRole("button", { name: "Copy", exact: true }).count(), 0);
      assert.equal(await transcript.getByRole("button", { name: "Regenerate", exact: true }).count(), 0);
    }
    await page.evaluate(() => (window as any).__deletionTest.finishTurn());
    const copy = transcript.getByRole("button", { name: "Copy", exact: true });
    await copy.waitFor();
    assert.equal(await copy.count(), 1);
    assert.equal(await copy.isEnabled(), true);
    assert.equal(await transcript.getByRole("button", { name: "Regenerate", exact: true }).count(), 1);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("thinking opens while streaming and collapses at tool and answer handoffs", async () => {
  const { page, errors } = await openApp();
  try {
    await page.locator('[data-thread-id="old-thread"]').click();
    const transcript = page.getByRole("region", { name: "Chat messages" });
    await transcript.waitFor();
    const turnId = "active-test-turn";
    const question: ClientTimelineItem = { id: "prompt", turnId, kind: "user", text: "Generate an image of a whale drifting through a nebula.", status: "completed" };
    const first: ClientTimelineItem = { id: "first-thought", turnId, kind: "reasoning", text: "Use a wide composition with a bright focal point and a dark star field.", status: "streaming", reasoningDurationMs: 4200 };
    const next: ClientTimelineItem = { id: "next-thought", turnId, kind: "reasoning", text: "Check that the image matches the requested scene.", status: "in_progress", reasoningDurationMs: 1100 };
    const tool: ClientTimelineItem = { id: "image", turnId, kind: "tool", text: "", status: "completed", tool: {
      callId: "image", title: "Generate image", kind: "other", status: "completed", input: {}, content: [], locations: [],
    } };
    const answer: ClientTimelineItem = { id: "answer", turnId, kind: "assistant", text: "Here’s the image.", status: "streaming" };
    const setTimeline = (items: ClientTimelineItem[], running = true) => page.evaluate(({ items, running }) => {
      (window as any).__deletionTest.setTimeline(items, running);
    }, { items, running });
    const setToolDraft = (draftTurnId: string | null) => page.evaluate((draftTurnId) => {
      (window as any).__deletionTest.setToolCallDraft(draftTurnId);
    }, draftTurnId);
    const thinking = transcript.getByRole("button", { name: "Thinking", exact: true, expanded: true });
    const firstThought = transcript.getByRole("button", { name: "Thought for 4 seconds", exact: true });
    const nextThought = transcript.getByRole("button", { name: "Thought for 1 second", exact: true });

    await setTimeline([question, first]);
    await thinking.waitFor();
    await transcript.getByText(first.text, { exact: true }).waitFor();

    await setToolDraft(turnId);
    await transcript.getByText("Writing tool call…", { exact: true }).waitFor();
    await firstThought.waitFor();
    assert.equal(await firstThought.getAttribute("aria-expanded"), "false");
    await transcript.getByText(first.text, { exact: true }).waitFor({ state: "hidden" });

    await setTimeline([question, first, tool, next]);
    await setToolDraft(null);
    await thinking.waitFor();
    await transcript.getByText(next.text, { exact: true }).waitFor();
    assert.equal(await firstThought.getAttribute("aria-expanded"), "false");

    await setTimeline([question, first, tool, next, answer]);
    await transcript.getByText(answer.text, { exact: true }).waitFor();
    assert.equal(await nextThought.getAttribute("aria-expanded"), "false");
    await thinking.waitFor({ state: "hidden" });

    await setTimeline([question, { ...first, status: "completed" }, tool, { ...next, status: "completed" }, { ...answer, status: "completed" }], false);
    await nextThought.click();
    await transcript.getByText(next.text, { exact: true }).waitFor();
    assert.equal(await nextThought.getAttribute("aria-expanded"), "true");
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("expanded thinking and tool details support mouse selection and keyboard copy", async () => {
  const { page, errors } = await openApp();
  try {
    await page.locator('[data-thread-id="old-thread"]').click();
    await page.evaluate(() => {
      (window as any).__selectionCopies = [];
      document.addEventListener("copy", event => {
        const text = window.getSelection()?.toString() ?? "";
        (window as any).__selectionCopies.push(text);
        event.clipboardData?.setData("text/plain", text);
        event.preventDefault();
      });
      (window as any).__deletionTest.setTimeline([
        { id: "question", turnId: "turn", kind: "user", text: "Check the sample", status: "completed" },
        { id: "thought", turnId: "turn", kind: "reasoning", text: "Selectable thinking text", status: "completed" },
        { id: "intro", turnId: "turn", kind: "assistant", text: "I will check the sample.", status: "completed" },
        { id: "tool", turnId: "turn", kind: "tool", text: "", status: "completed", tool: {
          callId: "tool", title: "Inspect sample", name: "inspect_sample", kind: "other", status: "completed",
          input: { prompt: "Selectable tool input" }, content: [{ type: "text", text: "Selectable tool output" }], locations: [],
        } },
        { id: "answer", turnId: "turn", kind: "assistant", text: "The sample is ready.", status: "completed" },
      ]);
    });
    const thought = page.getByRole("button", { name: "Thought", exact: true });
    const tool = page.locator('[data-tool-call-id="tool"] > button');
    await thought.click();
    await tool.click();
    const contents = [
      { locator: page.getByText("Selectable thinking text", { exact: true }), phrase: "Selectable thinking text" },
      { locator: page.locator('[data-tool-call-id="tool"] pre'), phrase: "Selectable tool input" },
      { locator: page.locator('[data-tool-call-id="tool"] pre'), phrase: "Selectable tool output" },
    ];
    for (const { locator, phrase } of contents) {
      await locator.scrollIntoViewIfNeeded();
      const bounds = await locator.evaluate((element, phrase) => {
        const walker = document.createTreeWalker(element, NodeFilter.SHOW_TEXT);
        while (walker.nextNode()) {
          const node = walker.currentNode;
          const start = node.textContent?.indexOf(phrase) ?? -1;
          if (start < 0) continue;
          const range = document.createRange();
          range.setStart(node, start); range.setEnd(node, start + phrase.length);
          const rect = range.getBoundingClientRect();
          return { left: rect.left, right: rect.right, y: rect.top + rect.height / 2 };
        }
        throw new Error("Missing synthetic selection fixture");
      }, phrase);
      await page.mouse.move(bounds.left - 1, bounds.y);
      await page.mouse.down();
      await page.mouse.move(bounds.right + 1, bounds.y, { steps: 12 });
      await page.mouse.up();
      const selected = await page.evaluate(() => window.getSelection()?.toString() ?? "");
      assert.ok(selected.includes(phrase), `mouse selects ${phrase}`);
      await page.keyboard.press(process.platform === "darwin" ? "Meta+C" : "Control+C");
      await page.waitForFunction(selected => (window as any).__selectionCopies.at(-1) === selected, selected);
    }
    assert.equal(await thought.getAttribute("aria-expanded"), "true");
    assert.equal(await tool.getAttribute("aria-expanded"), "true");
    if (process.env.AXIOM_TOOL_SELECTION_CAPTURE) {
      await page.evaluate(() => window.getSelection()?.removeAllRanges());
      await page.screenshot({ path: process.env.AXIOM_TOOL_SELECTION_CAPTURE, animations: "disabled" });
    }
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("regenerating one image keeps the original and chat response and sends only the image identity", async()=>{
  const {page,errors}=await openApp("linux",false,[],"medium",true,false);
  try {
    await page.locator('[data-thread-id="old-thread"]').click();
    await page.evaluate(()=>{
      const canvas=document.createElement("canvas");canvas.width=1216;canvas.height=1824;
      const context=canvas.getContext("2d")!;context.fillStyle="#164e63";context.fillRect(0,0,1216,1824);
      const data=canvas.toDataURL("image/png").split(",")[1]!;
      const original={id:"original-image",turnId:"original-turn",kind:"tool",text:"",status:"completed",tool:{
        callId:"original-image",name:"generate",title:"generate",kind:"other",status:"completed",input:{prompt:"Synthetic saved recipe",aspect_ratio:"2:3"},locations:[],
        content:[{type:"image",mimeType:"image/png",data}],imageProgress:{stage:"finishing",percent:99},
      }};
      const baseline=[original,{id:"answer",turnId:"original-turn",kind:"assistant",text:"The original chat response stays intact.",status:"completed"}];
      (window as any).__regenerateCalls=[];
      (window as any).axiomDesktop.agent.regenerateImage=(threadId:string,callId:string)=>{
        (window as any).__regenerateCalls.push({threadId,callId});
        const tool={id:"new-image",turnId:"active-test-turn",kind:"tool",text:"",status:"in_progress",tool:{
          callId:"new-image",name:"generate",title:"generate",kind:"other",status:"in_progress",input:{},locations:[],content:[],imageProgress:{stage:"generating",percent:38},
        }};
        (window as any).__deletionTest.setTimeline([...baseline,tool],true);
        return new Promise(resolve=>{
          (window as any).__finishImageRegeneration=()=>{
            (window as any).__deletionTest.setTimeline([...baseline,{...tool,status:"completed",tool:{...tool.tool,status:"completed",content:[{type:"image",mimeType:"image/png",data}]}}],false);
            resolve({callId:"new-image"});
          };
        });
      };
      (window as any).__deletionTest.setTimeline(baseline,false);
    });
    const originalImage=page.getByRole("button",{name:"View generated image",exact:true}).first().locator("img");
    await originalImage.waitFor();
    const originalUrl=await originalImage.getAttribute("src");
    const regenerate=page.getByRole("button",{name:"Regenerate image",exact:true}).first();
    await regenerate.click();
    await page.getByText("Generating image (38%)",{exact:true}).waitFor();
    assert.equal(await regenerate.isDisabled(),true);
    assert.equal(await originalImage.getAttribute("src"),originalUrl);
    assert.equal(await page.getByText("The original chat response stays intact.",{exact:true}).count(),1);
    assert.deepEqual(await page.evaluate(()=>(window as any).__regenerateCalls),[{threadId:"old-thread",callId:"original-image"}]);
    assert.equal((await calls(page)).filter(call=>["prompt","revise"].includes(call.method)).length,0);
    await page.evaluate(()=>(window as any).__finishImageRegeneration());
    await page.getByRole("button",{name:"View generated image",exact:true}).nth(1).waitFor();
    assert.equal(await page.getByRole("progressbar").count(),0);
    assert.equal(await originalImage.getAttribute("src"),originalUrl);
    assert.equal(await page.getByRole("button",{name:"Regenerate image",exact:true}).count(),2);
    assert.deepEqual(errors,[]);
  } finally {await page.close();}
});

test("image sampling switches to indeterminate delivery before verified images and distinct random saves", async () => {
  const {page, errors} = await openApp("linux", false, [], "medium", true, false);
  try {
    await page.locator('[data-thread-id="old-thread"]').click();
    await page.evaluate(() => {
      (window as any).__deletionTest.setTimeline([{id: "progress", kind: "tool", text: "", status: "in_progress", tool: {
        callId: "progress", name: "generate_image", title: "generate_image", kind: "other", status: "in_progress",
        input: {prompt: "A synthetic test image"}, content: [], locations: [], imageProgress: {stage: "generating", percent: 38},
      }}]);
    });
    await page.getByText("Generating image (38%)", {exact: true}).waitFor();
    const bar = page.getByRole("progressbar", {name: "Image generation progress"});
    assert.equal(await bar.getAttribute("aria-valuenow"), "38");
    assert.equal(await page.getByRole("link", {name: "Save image", exact: true}).count(), 0);
    if (process.env.AXIOM_IMAGE_PROGRESS_CAPTURE) await page.screenshot({path: process.env.AXIOM_IMAGE_PROGRESS_CAPTURE, animations: "disabled"});
    await page.evaluate(() => {
      (window as any).__deletionTest.setTimeline([{id: "progress", kind: "tool", text: "", status: "in_progress", tool: {
        callId: "progress", name: "generate_image", title: "generate_image", kind: "other", status: "in_progress",
        input: {}, content: [], locations: [], imageProgress: {stage: "finishing", percent: 99},
      }}]);
    });
    await page.getByText("Receiving image…", {exact: true}).waitFor();
    assert.equal(await bar.getAttribute("aria-valuenow"), null);
    assert.equal(await bar.getAttribute("aria-valuetext"), "Receiving image");
    assert.equal(await page.getByText(/99%|100%/).count(), 0);
    assert.equal(await page.getByRole("link", {name: "Save image", exact: true}).count(), 0);
    await page.emulateMedia({reducedMotion: "reduce"});
    assert.equal(await bar.locator(".load-progress-sweep").evaluate(element => getComputedStyle(element).animationName), "none");
    if (process.env.AXIOM_IMAGE_RECEIVING_CAPTURE) await page.screenshot({path: process.env.AXIOM_IMAGE_RECEIVING_CAPTURE, animations: "disabled"});
    await page.evaluate(() => {
      const canvas = document.createElement("canvas"); canvas.width = canvas.height = 1024;
      const context = canvas.getContext("2d")!;
      context.fillStyle = "#164e63"; context.fillRect(0, 0, 1024, 1024);
      const data = canvas.toDataURL("image/png").split(",")[1]!;
      (window as any).__deletionTest.setTimeline(["one", "two"].map(id => ({id, kind: "tool", text: "", status: "completed", tool: {
        callId: id, name: "generate_image", title: "generate_image", kind: "other", status: "completed", input: {}, locations: [],
        content: [{type: "image", mimeType: "image/png", data}, {type: "text", text: id === "one"
          ? `Created one 1024×1024 image. Image ID: img_${"0a".repeat(12)}11111111. It is displayed in this conversation.`
          : JSON.stringify({image_id: `img_${"0a".repeat(12)}22222222`, source_image_ids: [`img_${"ff".repeat(16)}`]})}],
        imageProgress: {stage: "finishing", percent: 99},
      }})));
    });
    const links = page.getByRole("link", {name: "Save image", exact: true});
    await links.nth(1).waitFor();
    const names = await links.evaluateAll(elements => elements.map(element => element.getAttribute("download")));
    assert.deepEqual(names, ["astrea-image-11111111.png", "astrea-image-22222222.png"], "Desktop and web results are named by their image ID");
    assert.deepEqual(await page.getByRole("img", {name: "Generated image", exact: true}).evaluateAll(images =>
      images.map(image => (image as HTMLElement).dataset.saveName)), names, "the right-click menu offers the same names");
    assert.equal(await page.getByRole("progressbar").count(), 0);
    assert.equal(await page.getByText(/(?:Generated|Edited) image \(100%\)/).count(), 0);
    const downloaded = page.waitForEvent("download");
    await links.first().click();
    const firstName = (await downloaded).suggestedFilename();
    assert.equal(firstName, names[0]);
    const downloadedAgain = page.waitForEvent("download");
    await links.first().click();
    const secondName = (await downloadedAgain).suggestedFilename();
    assert.equal(secondName, firstName, "saving the same image again offers the same filename");
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("generated and edited images open the local viewer with keyboard and backdrop dismissal", async () => {
  const { page, errors } = await openApp("linux", false, [], "medium", true, false);
  try {
    await page.locator('[data-thread-id="old-thread"]').click();
    await page.evaluate(() => {
      const canvas = document.createElement("canvas"); canvas.width = 1024; canvas.height = 1024;
      const context = canvas.getContext("2d")!;
      const gradient = context.createLinearGradient(0, 0, 1024, 1024);
      gradient.addColorStop(0, "#164e63"); gradient.addColorStop(1, "#fb923c");
      context.fillStyle = gradient; context.fillRect(0, 0, 1024, 1024);
      context.fillStyle = "white"; context.font = "64px sans-serif"; context.fillText("Astrea image preview", 120, 510);
      const data = canvas.toDataURL("image/png").split(",")[1]!;
      (window as any).__deletionTest.setTimeline([{
        id: "generated", kind: "tool", text: "generate_image", status: "completed", tool: {
          callId: "generated", name: "generate_image", title: "generate_image", kind: "other", status: "completed",
          input: { prompt: "A colorful image", image_id: `img_${"a".repeat(32)}` }, locations: [],
          content: [{ type: "image", mimeType: "image/png", data }],
        },
      }]);
    });
    await page.getByText("Edited image", { exact: true }).waitFor();
    const trigger = page.getByRole("button", { name: "View generated image", exact: true });
    await trigger.waitFor();
    const caption = await trigger.locator("..").locator("figcaption").innerText();
    assert.match(caption, /AstreaAI/);
    assert.doesNotMatch(caption, /Axiom|Tinfoil|NEAR AI/, "image captions identify the AstreaAI image service independently of the chat model");
    assert.doesNotMatch(caption, /verified|E2EE/i);
    const thumbnail = await trigger.boundingBox();
    const source = await trigger.locator("img").getAttribute("src");
    assert.match(source!, /^blob:/);
    const dialog = page.getByRole("dialog", { name: "Image preview: Generated image", exact: true });
    await trigger.focus(); await page.keyboard.press("Enter"); await dialog.waitFor();
    const image = dialog.getByRole("img", { name: "Generated image", exact: true });
    await page.waitForFunction(() => document.querySelector<HTMLImageElement>("dialog img")?.naturalWidth === 1024);
    assert.equal(await image.getAttribute("src"), source);
    assert.equal(await dialog.getByRole("link", { name: "Save image", exact: true }).getAttribute("href"), source);
    const enlarged = await image.boundingBox();
    assert.ok(enlarged && thumbnail && enlarged.width > thumbnail.width && enlarged.height > thumbnail.height);
    await image.click(); assert.ok(await dialog.isVisible());
    await dialog.getByRole("button", {name:"Zoom out",exact:true}).waitFor();
    const zoomed=await image.boundingBox();
    const fittedSide=Math.min(enlarged!.width,enlarged!.height);
    assert.ok(zoomed && zoomed.width>=fittedSide*1.9 && zoomed.height>=fittedSide*1.9, `zoomed square ${JSON.stringify(zoomed)} must enlarge fitted content ${fittedSide}`);
    const viewport=image.locator("../..");
    assert.ok(await viewport.evaluate(element=>element.scrollWidth>element.clientWidth || element.scrollHeight>element.clientHeight));
    await image.click();
    await dialog.getByRole("button",{name:"Zoom in",exact:true}).waitFor();
    assert.ok(Math.abs((await image.boundingBox())!.width-enlarged!.width)<1);
    await page.keyboard.press("Escape"); await dialog.waitFor({ state: "detached" });
    assert.ok(await trigger.evaluate(el => el === document.activeElement));
    await trigger.click(); await dialog.waitFor();
    await dialog.getByRole("button", { name: "Close image preview" }).click(); await dialog.waitFor({ state: "detached" });
    await trigger.click(); await dialog.waitFor();
    await page.mouse.click(2, 2); await dialog.waitFor({ state: "detached" });
    assert.ok(await trigger.evaluate(el => el === document.activeElement));
    assert.equal(await page.getByRole("link", { name: "Save image", exact: true }).getAttribute("href"), source);
    await trigger.click(); await dialog.waitFor();
    if (process.env.AXIOM_GENERATED_VIEWER_CAPTURE) await page.screenshot({ path: process.env.AXIOM_GENERATED_VIEWER_CAPTURE, animations: "disabled" });
    await page.evaluate(() => (window as any).__deletionTest.setAccount("different-account"));
    await dialog.waitFor({ state: "detached" });
    // This fixture reloads the same synthetic timeline for either account.
    // Its new component must still discard the previous account's Blob URL.
    await page.waitForFunction(url => !Array.from(document.querySelectorAll("img")).some(image => image.src === url), source);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("image tool details show the viewed image, request cards above the result, and a writing row until the call arrives", async () => {
  const { page, errors } = await openApp("linux", false, [], "medium", true, false);
  const viewed = `img_${"3e".repeat(16)}`, first = `img_${"a1".repeat(16)}`, second = `img_${"b2".repeat(16)}`;
  try {
    await page.locator('[data-thread-id="old-thread"]').click();
    await page.evaluate(async ({ viewed, first, second }) => {
      const draw = async (color: string, label: string, width = 768, height = 512) => {
        const canvas = document.createElement("canvas"); canvas.width = width; canvas.height = height;
        const context = canvas.getContext("2d")!;
        context.fillStyle = color; context.fillRect(0, 0, width, height);
        context.fillStyle = "white"; context.font = "56px sans-serif"; context.fillText(label, 40, height / 2);
        return canvas;
      };
      const base64 = async (color: string, label: string) => (await draw(color, label)).toDataURL("image/png").split(",")[1]!;
      const images: Record<string, { origin: string; name: string; mimeType: string; data: string }> = {
        [viewed]: { origin: "uploaded", name: "cat.jpg", mimeType: "image/png", data: await base64("#0e7490", "Uploaded cat") },
        [first]: { origin: "uploaded", name: "cat.png", mimeType: "image/png", data: await base64("#7c3aed", "Reference one") },
        [second]: { origin: "generated", name: "Astrea image", mimeType: "image/png", data: await base64("#db2777", "Reference two") },
      };
      (window as any).__resolveCalls = [];
      (window as any).axiomDesktop.agent.resolveImage = async (threadId: string, imageId: string) => {
        (window as any).__resolveCalls.push([threadId, imageId]);
        const image = images[imageId];
        if (!image) throw new Error("missing image");
        return { imageId, ...image };
      };
      const result = await draw("#164e63", "Generated result", 2048, 1152);
      const blob = await new Promise<Blob>(resolve => result.toBlob(value => resolve(value!), "image/png"));
      (window as any).__timeline = [
        { id: "view", kind: "tool", text: "view_image", status: "completed", tool: {
          callId: "view", name: "view_image", title: "view_image", kind: "other", status: "completed",
          input: { image_id: viewed }, locations: [],
          content: [{ type: "text", text: `Viewed image ${viewed}. The image is supplied as visual input after the tool responses.` }],
        } },
        { id: "generated", kind: "tool", text: "generate", status: "completed", tool: {
          callId: "generated", name: "generate", title: "generate", kind: "other", status: "completed",
          input: { prompt: "Place <image1> on the sofa from <image2> at golden hour.", reference_image_ids: [first, second], aspect_ratio: "16:9" },
          locations: [], content: [{ type: "image", mimeType: "image/png", imageUrl: URL.createObjectURL(blob), width: 2048, height: 1152 }],
        } },
      ];
      (window as any).__deletionTest.setTimeline((window as any).__timeline);
    }, { viewed, first, second });

    await page.getByRole("button", { name: `Viewed image ${viewed}; show details`, exact: true }).click();
    const viewedFigure = page.locator(`[data-viewed-image="${viewed}"]`);
    const viewedImage = viewedFigure.getByRole("button", { name: `View image ${viewed}`, exact: true });
    await viewedImage.waitFor();
    await page.waitForFunction((id) => document.querySelector<HTMLImageElement>(`[data-viewed-image="${id}"] img`)?.naturalWidth === 768, viewed);
    assert.match(await viewedFigure.innerText(), new RegExp(`${viewed}[\\s\\S]*Uploaded image: cat\\.jpg`));
    assert.equal(await page.getByText("supplied as visual input").count(), 0, "raw tool output stays hidden");
    assert.equal(await page.getByText('"input"').count(), 0);
    await viewedImage.click();
    const dialog = page.getByRole("dialog", { name: "Image preview: cat.jpg", exact: true });
    await dialog.waitFor();
    assert.equal(await dialog.locator("img").getAttribute("data-save-name"), "cat.png", "uploads keep their name with the stored format");
    await page.keyboard.press("Escape"); await dialog.waitFor({ state: "detached" });

    await page.getByRole("button", { name: "Edited image; show details", exact: true }).click();
    const details = page.locator("[data-image-request-details]");
    await details.waitFor();
    const text = await details.innerText();
    assert.match(text, /Prompt\s+Place <image1> on the sofa from <image2> at golden hour\./);
    assert.match(text, /Aspect ratio\s+16:9/);
    assert.match(text, /Size\s+2048 × 1152/);
    const cards = details.locator("[data-reference-image]");
    assert.equal(await cards.count(), 2);
    assert.match(await cards.nth(0).innerText(), new RegExp(`<image1>\\s+${first}`));
    assert.match(await cards.nth(1).innerText(), new RegExp(`<image2>\\s+${second}`));
    await details.getByRole("button", { name: "View reference image 2", exact: true }).waitFor();
    assert.deepEqual(await cards.locator("img").evaluateAll(images => images.map(image => (image as HTMLElement).dataset.saveName)),
      ["cat.png", "astrea-image-b2b2b2b2.png"]);
    const result = page.getByRole("button", { name: "View generated image", exact: true });
    await result.waitFor();
    assert.ok(await details.evaluate((element, trigger) => Boolean(element.compareDocumentPosition(trigger!) & Node.DOCUMENT_POSITION_FOLLOWING),
      await result.elementHandle()), "request details appear above the generated image");
    assert.deepEqual(new Set(await page.evaluate(() => (window as any).__resolveCalls.map((call: string[]) => call.join(" ")))),
      new Set([viewed, first, second].map((id) => `old-thread ${id}`)));
    if (process.env.AXIOM_VIEWED_IMAGE_CAPTURE) await page.screenshot({ path: process.env.AXIOM_VIEWED_IMAGE_CAPTURE, animations: "disabled" });
    await page.getByRole("button", { name: `Viewed image ${viewed}; show details`, exact: true }).click();
    await viewedFigure.waitFor({ state: "detached" });
    if (process.env.AXIOM_IMAGE_TOOL_DETAILS_CAPTURE) {
      await result.scrollIntoViewIfNeeded();
      await page.screenshot({ path: process.env.AXIOM_IMAGE_TOOL_DETAILS_CAPTURE, animations: "disabled" });
    }

    await page.evaluate(() => {
      (window as any).__deletionTest.setTimeline([{ id: "answer", turnId: "active-test-turn", kind: "assistant", text: "I'll make that edit.", status: "completed" }], true);
      (window as any).__deletionTest.setToolCallDraft("active-test-turn");
    });
    const writing = page.getByText("Writing tool call…", { exact: true });
    await writing.waitFor();
    if (process.env.AXIOM_TOOL_DRAFT_CAPTURE) await page.screenshot({ path: process.env.AXIOM_TOOL_DRAFT_CAPTURE, animations: "disabled" });
    await page.evaluate(() => {
      (window as any).__deletionTest.setToolCallDraft(null);
      (window as any).__deletionTest.setTimeline([
        { id: "answer", turnId: "active-test-turn", kind: "assistant", text: "I'll make that edit.", status: "completed" },
        { id: "pending", turnId: "active-test-turn", kind: "tool", text: "generate", status: "in_progress", tool: {
          callId: "pending", name: "generate", title: "generate", kind: "other", status: "in_progress",
          input: { prompt: "Make it blue" }, locations: [], content: [],
        } },
      ], true);
    });
    await page.getByText("Generating image", { exact: true }).waitFor();
    assert.equal(await writing.count(), 0, "the validated call replaces the writing row");
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("1536-pixel local image resources survive streaming updates while the composer accepts input", async () => {
  const { page, errors } = await openApp("linux", false, [], "medium", true, false);
  try {
    await page.locator('[data-thread-id="old-thread"]').click();
    const url = await page.evaluate(async () => {
      const canvas = document.createElement("canvas"); canvas.width = 1536; canvas.height = 1536;
      const ctx = canvas.getContext("2d")!;
      ctx.fillStyle = "#164e63"; ctx.fillRect(0, 0, 1536, 1536);
      const blob = await new Promise<Blob>(resolve => canvas.toBlob(value => resolve(value!), "image/png"));
      const imageUrl = URL.createObjectURL(blob);
      (window as any).__imageAtobCalls = 0;
      const original = window.atob;
      window.atob = (text) => { (window as any).__imageAtobCalls++; return original(text); };
      const tool = { id: "generated", kind: "tool", text: "", status: "completed", tool: {
        callId: "generated", name: "generate_image", title: "generate_image", kind: "other", status: "completed",
        input: {}, locations: [], content: [{ type: "image", mimeType: "image/png", imageUrl, width: 1536, height: 1536 }],
      } };
      (window as any).__streamLocalImage = async () => {
        for (let n = 0; n < 50; n++) {
          (window as any).__deletionTest.setTimeline([tool, { id: "answer", kind: "assistant", text: "Streaming text ".repeat(n + 1), status: "in_progress" }]);
          await new Promise(resolve => setTimeout(resolve, 20));
        }
      };
      (window as any).__deletionTest.setTimeline([tool]);
      return imageUrl;
    });
    const trigger = page.getByRole("button", { name: "View generated image", exact: true });
    await trigger.waitFor();
    await page.waitForFunction(() => document.querySelector<HTMLImageElement>('[aria-label="View generated image"] img')?.naturalWidth === 1536);
    const streaming = page.evaluate(() => (window as any).__streamLocalImage());
    const composer = page.locator("textarea[data-chat-input]");
    await composer.pressSequentially("Typing while images stream", { delay: 15 });
    await streaming;
    assert.equal(await composer.inputValue(), "Typing while images stream");
    assert.equal(await trigger.locator("img").getAttribute("src"), url);
    assert.equal(await page.evaluate(() => (window as any).__imageAtobCalls), 0);
    await trigger.click();
    const dialog = page.getByRole("dialog", { name: "Image preview: Generated image", exact: true });
    await dialog.waitFor();
    await page.waitForFunction(() => document.querySelector<HTMLImageElement>("dialog img")?.naturalWidth === 1536);
    await page.keyboard.press("Escape");
    await dialog.waitFor({ state: "detached" });
    assert.equal(await page.getByRole("link", { name: "Save image", exact: true }).getAttribute("href"), url);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("lazy generated images fetch near the viewport, preserve layout, and retry a failed read", async () => {
  const { page, errors } = await openApp("linux", false, [], "medium", true, false);
  try {
    await page.locator('[data-thread-id="old-thread"]').click();
    await page.evaluate(() => {
      const reads: string[] = [], releases: string[] = [];
      const urls = new Map<string, string>();
      let failMiddle = true;
      Object.assign(window, { __lazyImageReads: reads, __lazyImageReleases: releases });
      (window as any).axiomDesktop.agent.loadGeneratedImage = async (id: string) => {
        if (urls.has(id)) return { imageUrl: urls.get(id), width: 1024, height: 1024 };
        reads.push(id);
        if (id === "asset-10" && failMiddle) { failMiddle = false; throw new Error("fixture read failed"); }
        const canvas = document.createElement("canvas"); canvas.width = 1024; canvas.height = 1024;
        const context = canvas.getContext("2d")!;
        context.fillStyle = "#164e63"; context.fillRect(0, 0, 1024, 1024);
        context.fillStyle = "white"; context.font = "64px sans-serif"; context.fillText(`Image ${id.slice(6)}`, 120, 510);
        const blob = await new Promise<Blob>(resolve => canvas.toBlob(value => resolve(value!), "image/png"));
        const imageUrl = URL.createObjectURL(blob); urls.set(id, imageUrl);
        return { imageUrl, width: 1024, height: 1024 };
      };
      (window as any).axiomDesktop.agent.releaseGeneratedImage = (id: string) => { releases.push(id); };
      (window as any).__deletionTest.setTimeline(Array.from({ length: 20 }, (_, index) => ({
        id: `generated-${index}`, kind: "tool", text: "", status: "completed", tool: {
          callId: `generated-${index}`, name: "generate", title: "generate", kind: "other", status: "completed",
          input: { prompt: `Image ${index}` }, locations: [],
          content: [{ type: "image", mimeType: "image/png", assetId: `asset-${index}`, width: 1024, height: 1024 }],
        },
      })));
    });
    const middle = page.locator('[data-tool-call-id="generated-10"]');
    await page.locator('[data-tool-call-id="generated-19"] img').waitFor();
    const before = await middle.locator("figure").boundingBox();
    const initial = await page.evaluate(() => (window as any).__lazyImageReads as string[]);
    assert.ok(initial.length <= 6, `only nearby images load on open: ${initial}`);
    assert.ok(!initial.includes("asset-10"), "opening the thread must leave distant originals unfetched");
    assert.equal(await middle.locator("img").count(), 0);
    await page.locator("[data-chat-scroll]").hover();
    await page.mouse.wheel(0, -300);
    await middle.scrollIntoViewIfNeeded();
    await middle.getByRole("button", { name: "Retry loading image", exact: true }).click();
    const trigger = middle.getByRole("button", { name: "View generated image", exact: true });
    await trigger.waitFor();
    const after = await middle.locator("figure").boundingBox();
    assert.ok(before && after && Math.abs(before.height - after.height) < 1, "reserved image dimensions prevent scroll jumps");
    const source = await trigger.locator("img").getAttribute("src");
    await trigger.click();
    const dialog = page.getByRole("dialog", { name: "Image preview: Generated image", exact: true });
    await dialog.waitFor();
    assert.equal(await dialog.locator("img").getAttribute("src"), source);
    await page.keyboard.press("Escape"); await dialog.waitFor({ state: "detached" });
    assert.equal(await middle.getByRole("link", { name: "Save image", exact: true }).getAttribute("href"), source);
    const final = await page.evaluate(() => ({ reads: (window as any).__lazyImageReads, releases: (window as any).__lazyImageReleases }));
    assert.equal(final.reads.filter((id: string) => id === "asset-10").length, 2, "one failed read and one explicit retry");
    assert.ok(final.reads.length < 20);
    assert.ok(final.releases.includes("asset-19"), "scrolled-out images release their displayed resource");
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("vision uploads accept ten normalized images and reject an eleventh", async () => {
  const { page, errors } = await openApp("linux", false, [], "medium", true, false);
  try {
    const files = Array.from({ length: 10 }, (_, index) => ({ name: `reference-${index}.png`, mimeType: "image/png", buffer: tinyPng }));
    await page.locator('.composer-shell input[type="file"]').setInputFiles(files);
    await page.waitForFunction(() => document.querySelectorAll("[data-attachment-card]").length === 10);
    await page.locator('.composer-shell input[type="file"]').setInputFiles({ name: "extra.png", mimeType: "image/png", buffer: tinyPng });
    await page.getByText("Attach at most 10 files per message.", { exact: true }).waitFor();
    assert.equal(await page.locator("[data-attachment-card]").count(), 10);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("image card viewer enlarges local images, fits the window, and restores keyboard focus", async () => {
  const { page, errors } = await openApp("linux", false, [], "medium", true, false);
  try {
    const data = await page.evaluate(() => {
      const canvas = document.createElement("canvas"); canvas.width = 1600; canvas.height = 900;
      const context = canvas.getContext("2d")!;
      const gradient = context.createLinearGradient(0, 0, 1600, 900);
      gradient.addColorStop(0, "#164e63"); gradient.addColorStop(1, "#fb923c");
      context.fillStyle = gradient; context.fillRect(0, 0, 1600, 900);
      context.fillStyle = "white"; context.font = "72px sans-serif"; context.fillText("Image preview", 120, 450);
      return canvas.toDataURL("image/png").split(",")[1]!;
    });
    await page.locator('.composer-shell input[type="file"]').setInputFiles({ name: "landscape.png", mimeType: "image/png", buffer: Buffer.from(data, "base64") });
    const trigger = page.getByRole("button", { name: "View image landscape.png", exact: true });
    await trigger.waitFor();
    const thumbnail = await page.locator("[data-attachment-card] img").boundingBox();
    await trigger.focus();
    await page.keyboard.press("Enter");
    const dialog = page.getByRole("dialog", { name: "Image preview: landscape.png", exact: true });
    await dialog.waitFor();
    const close = dialog.getByRole("button", { name: "Close image preview" });
    const image = dialog.getByRole("img", { name: "landscape.png" });
    assert.ok(await close.evaluate(element=>element===document.activeElement), "the viewer opens on Close, not Save");
    await page.waitForFunction(() => (document.querySelector<HTMLImageElement>("dialog img")?.naturalWidth ?? 0) > 1000);
    const normalized = await image.evaluate(element => ({ width: element.naturalWidth, height: element.naturalHeight, src: element.src }));
    assert.deepEqual([normalized.width, normalized.height], [1600, 900]);
    assert.ok(Math.abs(normalized.width / normalized.height - 16 / 9) < .01);
    assert.match(normalized.src, /^(?:blob:|data:image\/(?:png|jpeg);base64,)/);
    assert.notEqual(normalized.src, `data:image/png;base64,${data}`);
    const enlarged = await image.boundingBox();
    assert.ok(enlarged && thumbnail && enlarged.width > thumbnail.width * 3 && enlarged.height > thumbnail.height * 3);
    assert.equal(await image.evaluate((element) => getComputedStyle(element).objectFit), "contain");
    await page.keyboard.press("Tab");
    assert.ok(await dialog.getByRole("button",{name:"Zoom in",exact:true}).evaluate(element=>element===document.activeElement));
    await page.keyboard.press("Shift+Tab");
    assert.ok(await close.evaluate(element=>element===document.activeElement));
    const save = dialog.getByRole("link", { name: "Save image", exact: true });
    await page.keyboard.press("Shift+Tab");
    assert.ok(await save.evaluate(element=>element===document.activeElement));
    const savedUpload = page.waitForEvent("download");
    await page.keyboard.press("Enter");
    assert.equal((await savedUpload).suggestedFilename(), "landscape.png");
    assert.ok(await dialog.isVisible(), "saving keeps the viewer open");
    await page.keyboard.press("Shift+Tab");
    assert.ok(await dialog.getByRole("button",{name:"Zoom in",exact:true}).evaluate(element=>element===document.activeElement));
    await image.click();
    assert.ok(await dialog.isVisible(), "clicking the picture keeps it open");
    await dialog.getByRole("button",{name:"Zoom out",exact:true}).waitFor();
    await image.click();
    await dialog.getByRole("button",{name:"Zoom in",exact:true}).waitFor();
    if (process.env.AXIOM_IMAGE_VIEWER_CAPTURE) await page.screenshot({ path: `${process.env.AXIOM_IMAGE_VIEWER_CAPTURE}/large.png`, animations: "disabled" });
    await page.setViewportSize({ width: 640, height: 500 });
    const bounds = await dialog.boundingBox();
    assert.ok(bounds && bounds.x >= 0 && bounds.y >= 0 && bounds.x + bounds.width <= 640 && bounds.y + bounds.height <= 500);
    assert.ok(await image.evaluate((element) => {
      const rect = element.getBoundingClientRect();
      return rect.width > 0 && rect.height > 0 && rect.bottom <= innerHeight && rect.right <= innerWidth;
    }));
    if (process.env.AXIOM_IMAGE_VIEWER_CAPTURE) await page.screenshot({ path: `${process.env.AXIOM_IMAGE_VIEWER_CAPTURE}/narrow.png`, animations: "disabled" });
    await page.keyboard.press("Escape");
    await dialog.waitFor({ state: "detached" });
    assert.ok(await trigger.evaluate((element) => element === document.activeElement));
    await page.keyboard.press("Space");
    await dialog.waitFor();
    await close.click();
    await dialog.waitFor({ state: "detached" });
    assert.ok(await trigger.evaluate((element) => element === document.activeElement));
    await trigger.click();
    await dialog.waitFor();
    await page.mouse.click(2, 2);
    await dialog.waitFor({ state: "detached" });
    assert.ok(await trigger.evaluate((element) => element === document.activeElement));
    await page.getByRole("button", { name: "Remove landscape.png" }).click();
    assert.equal(await page.locator("[data-attachment-card], dialog").count(), 0, "removing an image does not open its viewer");
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("image card viewer opens during sending and after acknowledgement without reloading attachments", async () => {
  const { page, errors } = await openApp("linux", false, [], "medium", true, false);
  try {
    await page.evaluate(() => {
      (window as any).__deletionTest.holdSetup("prompt");
      (window as any).__previewReads = 0;
      (window as any).axiomDesktop.agent.getAttachments = async () => { (window as any).__previewReads++; throw new Error("Unexpected preview read"); };
    });
    await page.locator('.composer-shell input[type="file"]').setInputFiles({ name: "pixel.png", mimeType: "image/png", buffer: tinyPng });
    await page.getByRole("button", { name: "Send", exact: true }).click();
    await page.waitForFunction(() => (window as any).__deletionTest.calls.some((call: any) => call.method === "attachments"));
    const transcript = page.getByRole("region", { name: "Chat messages", exact: true });
    let normalizedSource: string | null = null;
    for (const acknowledged of [false, true]) {
      if (acknowledged) {
        await page.evaluate(() => (window as any).__deletionTest.releaseSetup("prompt"));
        await page.getByText("Sending…", { exact: true }).waitFor({ state: "hidden" });
      }
      await transcript.getByRole("button", { name: "View image pixel.png" }).click();
      const dialog = page.getByRole("dialog", { name: "Image preview: pixel.png" });
      await dialog.waitFor();
      const source = await dialog.getByRole("img").getAttribute("src");
      assert.ok(source?.startsWith("blob:") || source?.startsWith("data:image/png;base64,"));
      if (normalizedSource) assert.equal(source, normalizedSource);
      normalizedSource = source;
      await page.keyboard.press("Escape");
      await dialog.waitFor({ state: "detached" });
    }
    assert.equal(await page.evaluate(() => (window as any).__previewReads), 0);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("saved image card viewer closes when its account is replaced", async () => {
  const { page, errors } = await openApp("linux", false, [], "medium", true, false);
  try {
    await page.locator('[data-thread-id="old-thread"]').click();
    await page.evaluate((data) => {
      (window as any).axiomDesktop.agent.getAttachments = async () => ({ attachments: [{ kind: "image", name: "saved.png", image: { mimeType: "image/png", data } }] });
      (window as any).__deletionTest.setTimeline([{ id: "saved-image", kind: "user", text: "Saved picture", status: "completed",
        raw: { metadata: { attachments: [{ name: "saved.png", kind: "image" }] } } }]);
    }, tinyPng.toString("base64"));
    await page.getByRole("button", { name: "View image saved.png" }).click();
    const dialog = page.getByRole("dialog", { name: "Image preview: saved.png" });
    await dialog.waitFor();
    await page.evaluate(() => (window as any).__deletionTest.setAccount("different-account"));
    await dialog.waitFor({ state: "detached" });
    assert.equal(await page.locator("dialog:modal").count(), 0);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("attachment cards wrap within narrow windows and the draft tray scrolls without hiding Send", async () => {
  const { page, errors } = await openApp("linux", false, [], "medium", true);
  try {
    await page.setViewportSize({ width: 640, height: 800 });
    await page.locator('.composer-shell input[type="file"]').setInputFiles(Array.from({ length: 8 }, (_, index) => ({
      name: `long-attachment-name-${index}-with-extra-words.png`, mimeType: "image/png", buffer: tinyPng,
    })));
    await page.getByRole("button", { name: "Remove long-attachment-name-7-with-extra-words.png" }).waitFor();
    const send = page.getByRole("button", { name: "Send", exact: true });
    const bounds = await send.boundingBox();
    assert.ok(bounds && bounds.y >= 0 && bounds.y + bounds.height <= 800);
    await send.click();
    const transcript = page.getByRole("region", { name: "Chat messages", exact: true });
    await transcript.locator("[data-attachment-card]").nth(7).waitFor();
    assert.equal(await transcript.locator("[data-attachment-card]").count(), 8);
    const fits = await transcript.evaluate((element) => element.scrollWidth <= element.clientWidth);
    assert.equal(fits, true, "card rows do not overflow the chat viewport");
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
    if (process.env.AXIOM_ATTACHMENT_CAPTURE) await page.screenshot({ path: `${process.env.AXIOM_ATTACHMENT_CAPTURE}/narrow.png`, animations: "disabled" });
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("code highlighting follows both themes and preserves exact text through streamed updates", async () => {
  const { page, errors } = await openApp();
  try {
    await page.locator('[data-thread-id="old-thread"]').click();
    const source = '#!/usr/bin/env python3\n# extra precision\ndef pi(digits: int = 100):\n    return "3.14"\n';
    const show = async (text: string) => page.evaluate((text) => (window as any).__deletionTest.setTimeline([
      { id: "code", kind: "assistant", text, status: "streaming" },
    ]), text);
    await show(`\`\`\`python\n${source}\`\`\``);
    const block = page.locator(".markdown-prose pre code");
    await block.locator(".hljs-keyword").first().waitFor();
    assert.equal(await block.textContent(), source);
    const themeColours: string[][] = [];
    for (const theme of ["light", "dark"] as const) {
      await page.emulateMedia({ colorScheme: theme });
      await page.waitForFunction(value => document.documentElement.dataset.theme === value, theme);
      const colours = await block.evaluate(el => [el, ...["keyword", "string", "number", "comment"].map(kind => el.querySelector(`.hljs-${kind}`)!)].map(token => getComputedStyle(token).color));
      assert.equal(new Set(colours).size, 5, `${theme} code has distinct token colours`);
      themeColours.push(colours);
      assert.equal(await block.textContent(), source);
    }
    assert.notDeepEqual(themeColours[0], themeColours[1]);
    // Same transcript row, first incomplete and then complete, just as streaming supplies it.
    const partial = 'def pi():\n    return "3.';
    await show(`\`\`\`python\n${partial}`);
    await page.waitForFunction(expected => document.querySelector(".markdown-prose pre code")?.textContent === expected, `${partial}\n`);
    await show('```python\ndef pi():\n    return "3.14"\n```');
    await page.waitForFunction(() => document.querySelector(".markdown-prose pre code")?.textContent === 'def pi():\n    return "3.14"\n');
    assert.ok(await block.locator(".hljs-string").count() > 0);
    await show(`\`\`\`\n${source}\`\`\``);
    await block.locator(".hljs-keyword").first().waitFor();
    assert.equal(await block.textContent(), source);
    await show('```html\n<img src=x onerror=alert(1)>\n```');
    await page.waitForFunction(() => document.querySelector(".markdown-prose pre code")?.textContent === '<img src=x onerror=alert(1)>\n');
    assert.equal(await block.locator("img").count(), 0);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("usage period tabs update totals and charts, discard stale replies, and support keyboard retry", async () => {
  const { page, errors } = await openApp();
  try {
    await page.evaluate(() => {
      const win = window as any;
      win.__periodRequests = [];
      win.__weekCalls = 0;
      win.axiomDesktop.agent.usageSummary = async (accountId: string, request: { period: string; timezone: string }) => {
        win.__periodRequests.push({ accountId, ...request });
        const model = (costMicrousd: string, modelName: string) => ({ provider: "tinfoil", modelId: modelName, modelName, costMicrousd });
        if (request.period === "week") {
          win.__weekCalls++;
          if (win.__weekCalls === 1) return new Promise(resolve => { win.__lateWeek = resolve; });
          if (win.__weekCalls === 2) return { summary: { period: "all_time", totalCostMicrousd: "0", models: [] } };
          return { summary: { period: "week", totalCostMicrousd: "0", models: [] } };
        }
        if (request.period === "month") return { summary: { period: "month", totalCostMicrousd: "3000000", models: [model("1000000", "Month A"), model("2000000", "Month B")] } };
        return { summary: { period: "all_time", totalCostMicrousd: "9000000", models: [model("9000000", "All-time model")] } };
      };
    });
    await openAccountScreen(page, "Settings");
    await page.getByRole("tab", { name: "Usage", exact: true }).click();
    const total = page.locator("[data-usage-total]");
    await total.waitFor();
    assert.equal(await total.innerText(), "$9.00");
    const tabs = page.getByRole("tablist", { name: "Spending period" });
    await tabs.getByRole("tab", { name: "This week" }).click();
    await page.waitForFunction(() => !!(window as any).__lateWeek);
    assert.equal(await total.count(), 0);
    assert.equal(await tabs.isVisible(), true);
    await tabs.getByRole("tab", { name: "This month" }).click();
    await page.getByText("Spent this month", { exact: true }).waitFor();
    assert.equal(await total.innerText(), "$3.00");
    assert.equal(await page.getByRole("img", { name: /Spending by model/ }).locator("path").count(), 2);
    assert.equal(await page.getByRole("button", { name: /Month B.*66.7%/ }).count(), 1);
    await page.evaluate(async () => {
      (window as any).__lateWeek({ summary: { period: "week", totalCostMicrousd: "77000000", models: [{ provider: "near", modelId: "old", modelName: "Stale week", costMicrousd: "77000000" }] } });
      await new Promise(resolve => requestAnimationFrame(resolve));
    });
    assert.equal(await total.innerText(), "$3.00");
    assert.equal(await page.getByText("Stale week", { exact: true }).count(), 0);
    await tabs.getByRole("tab", { name: "This month" }).press("Home");
    await page.getByRole("alert").filter({ hasText: "Couldn’t load your usage." }).waitFor();
    assert.equal(await total.count(), 0);
    assert.equal(await tabs.getByRole("tab", { name: "This week" }).getAttribute("aria-selected"), "true");
    await page.getByRole("button", { name: "Try again" }).click();
    await page.getByRole("heading", { name: "No spending this week" }).waitFor();
    assert.equal(await total.innerText(), "$0.00");
    await tabs.getByRole("tab", { name: "This week" }).press("ArrowRight");
    await page.getByText("Spent this month", { exact: true }).waitFor();
    await tabs.getByRole("tab", { name: "This month" }).press("End");
    await page.getByText("Spent all time", { exact: true }).waitFor();
    assert.equal(await total.innerText(), "$9.00");
    const requests = await page.evaluate(() => (window as any).__periodRequests);
    assert.equal(requests[0]?.period, "all_time");
    // StrictMode can issue the initial request twice; switching must send each selected period.
    assert.deepEqual(requests.slice(-6).map((r: { period: string }) => r.period), ["week", "month", "week", "week", "month", "all_time"]);
    assert.ok(requests.every((r: { accountId: string; timezone: string }) => r.accountId === "test-account" && typeof r.timezone === "string" && r.timezone.length > 0));
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

for (const platform of ["darwin", "win32"]) {
  test(`profile menu stays open through real streaming autoscroll (${platform})`, async () => {
    const { page, errors } = await openApp(platform);
    try {
      await page.getByRole("button", { name: "Viewed Existing thread", exact: true }).click();
      const feed = (count: number) => page.evaluate((count) => {
        (window as any).__deletionTest.setTimeline([{
          id: "menu-stream", kind: "assistant", turnId: "menu-turn", status: "streaming",
          text: Array.from({ length: count }, (_, index) => `Paragraph ${index}: streamed content.`).join("\n\n"),
        }], true);
      }, count);
      await feed(25);
      await page.getByRole("button", { name: "Account menu", exact: true }).click();
      const menu = page.getByRole("menu", { name: "Account actions", exact: true });
      for (const count of [30, 40, 50]) {
        await feed(count);
        await page.waitForFunction(() => {
          const el = document.querySelector<HTMLElement>("[data-chat-scroll]")!;
          return el.scrollHeight - el.clientHeight - el.scrollTop <= 2;
        });
        assert.equal(await menu.isVisible(), true);
      }
      await menu.getByRole("menuitem", { name: "Settings", exact: true }).click();
      await page.getByRole("region", { name: "Settings", exact: true }).waitFor();
      assert.deepEqual(errors, []);
    } finally { await page.close(); }
  });
}

test("the signed-in composer prewarms its selected model before typing or opening a thread", async () => {
  const { page, errors } = await openApp("darwin");
  try {
    const warmups = () => page.evaluate(() => (window as any).__deletionTest.calls.filter((call: any) => call.method === "prewarm"));
    await page.waitForFunction(() => (window as any).__deletionTest.calls.some((call: any) => call.method === "prewarm"));
    assert.deepEqual(await warmups(), [{ method: "prewarm", id: "test-model" }]);
    await page.locator("textarea").fill("This draft must stay on this device");
    assert.equal((await warmups()).length, 1);
    assert.equal((await calls(page)).filter((call) => call.method === "new" || call.method === "prompt").length, 0);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("Agent autosave can undo an acknowledged MCP selection after the access-level save fails", async () => {
  const { page, errors } = await openApp();
  try {
    await page.evaluate(() => (window as any).__deletionTest.enableMcp());
    await page.getByRole("button", { name: "Viewed Existing thread", exact: true }).click();
    await page.getByRole("button", { name: "Agent", exact: true }).click();
    const dialog = page.getByRole("dialog", { name: "Agent settings", exact: true });
    const fixtureServer = dialog.getByRole("checkbox", { name: "Use fixture in this conversation", exact: true });
    await fixtureServer.check();
    await dialog.getByText("Full access", { exact: true }).click();
    await page.evaluate(() => (window as any).__deletionTest.failAgent(true));
    await dialog.getByRole("button", { name: "Close Agent settings", exact: true }).click();
    await dialog.getByRole("alert").filter({ hasText: "MCP tools were saved" }).waitFor();
    const selectedTools = () => page.evaluate(async () => (await (window as any).axiomDesktop.agent.desktopMcp({ threadId: "old-thread", action: { kind: "list" } })).selectedTools);
    assert.equal((await selectedTools()).length, 1);
    await fixtureServer.uncheck();
    await dialog.getByText("Off", { exact: true }).click();
    await dialog.getByRole("button", { name: "Close Agent settings", exact: true }).click();
    await dialog.waitFor({ state: "hidden" });
    assert.deepEqual(await selectedTools(), [], "returning to the original choices must undo the MCP selection already saved by this dialog");
    assert.equal(await page.getByRole("button", { name: "Agent", exact: true }).getAttribute("aria-pressed"), "false");
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("Agent close waits for acknowledgement and repeated dismissals never duplicate an autosave", async () => {
  const { page, errors } = await openApp();
  try {
    await page.getByRole("button", { name: "Viewed Existing thread", exact: true }).click();
    await page.getByRole("button", { name: "Agent", exact: true }).click();
    const dialog = page.getByRole("dialog", { name: "Agent settings", exact: true });
    await dialog.getByText("Full access", { exact: true }).click();
    assert.equal((await calls(page)).filter(call => call.method === "configureAgent").length, 0, "selecting a level waits until close to save");
    await page.evaluate(() => (window as any).__deletionTest.holdSetup("agent"));
    const close = dialog.getByRole("button", { name: "Close Agent settings", exact: true });
    await close.click();
    await dialog.getByRole("status").filter({ hasText: "Saving changes…" }).waitFor();
    assert.equal(await close.isDisabled(), true);
    assert.equal(await dialog.getByRole("radio", { name: "Full access", exact: true }).isDisabled(), true);
    assert.equal(await page.getByRole("button", { name: "Agent", exact: true }).getAttribute("aria-pressed"), "false");
    await page.keyboard.press("Escape");
    await page.mouse.click(12, 12);
    assert.equal(await dialog.count(), 1);
    assert.equal((await calls(page)).filter(call => call.method === "configureAgent").length, 1);
    await page.evaluate(() => (window as any).__deletionTest.releaseSetup("agent"));
    await dialog.waitFor({ state: "hidden" });
    await page.waitForFunction(() => document.querySelector('[data-agent-toggle]')?.getAttribute("aria-pressed") === "true");
    assert.equal(await page.getByRole("button", { name: "Agent", exact: true }).getAttribute("aria-pressed"), "true");
    await page.getByRole("button", { name: "Agent", exact: true }).click();
    assert.equal(await dialog.getByRole("radio", { name: "Full access", exact: true }).isChecked(), true);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

for (const change of ["account", "runtime"]) test(`Agent choices are not autosaved into a changed ${change} context`, async () => {
  const { page, errors } = await openApp();
  try {
    await page.getByRole("button", { name: "Viewed Existing thread", exact: true }).click();
    await page.getByRole("button", { name: "Agent", exact: true }).click();
    const dialog = page.getByRole("dialog", { name: "Agent settings", exact: true });
    await dialog.getByText("Full access", { exact: true }).click();
    await page.evaluate(kind => {
      const fixture = (window as any).__deletionTest;
      if (kind === "account") fixture.setAccount("replacement-account");
      else fixture.setRuntime("replacement-runtime", false);
    }, change);
    await dialog.waitFor({ state: "hidden" });
    assert.equal((await calls(page)).filter(call => call.method === "configureAgent").length, 0);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("composer has no separate Tools control, including with configured MCP connections", async () => {
  const { page, errors } = await openApp();
  try {
    const tools = page.getByRole("button", { name: "Tools", exact: true });
    assert.equal(await tools.count(), 0);
    assert.equal(await page.getByRole("button", { name: "Web", exact: true }).count(), 1);
    assert.equal(await page.getByRole("button", { name: "Agent", exact: true }).count(), 1);
    await page.evaluate(() => (window as any).__deletionTest.enableMcp());
    assert.equal(await tools.count(), 0);
    if (process.env.AXIOM_COMPOSER_SCREENSHOT) await page.locator(".composer-shell").screenshot({ path: process.env.AXIOM_COMPOSER_SCREENSHOT, animations: "disabled" });
    await page.getByRole("button", { name: "Agent", exact: true }).click();
    const dialog = page.getByRole("dialog", { name: "Agent settings", exact: true });
    await dialog.waitFor();
    await dialog.getByRole("region", { name: "MCP connections", exact: true }).getByRole("checkbox", { name: "Use fixture in this conversation", exact: true }).waitFor();
    await dialog.getByRole("button", { name: "Close Agent settings", exact: true }).click();
    await page.evaluate(() => (window as any).axiomDesktop.agent.desktopMcp({ expectedRevision: 1, action: { kind: "delete", name: "fixture" } }));
    assert.equal(await tools.count(), 0);
    assert.equal(await page.getByRole("dialog", { name: "Tools for this conversation", exact: true }).count(), 0);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("MCP selection under Agent applies only to that thread with Agent off", async () => {
  const { page, errors } = await openApp();
  try {
    await page.evaluate(() => (window as any).__deletionTest.enableMcp());
    await page.getByRole("button", { name: "Viewed Existing thread", exact: true }).click();
    await page.getByRole("button", { name: "Agent", exact: true }).click();
    const dialog = page.getByRole("dialog", { name: "Agent settings" });
    await dialog.getByRole("checkbox", { name: "Use fixture in this conversation", exact: true }).check();
    assert.equal(await page.getByRole("button", { name: "Agent", exact: true }).getAttribute("aria-pressed"), "false");
    await dialog.getByRole("button", { name: "Close Agent settings", exact: true }).click();
    await dialog.waitFor({ state: "hidden" });
    await page.getByRole("button", { name: "Agent", exact: true }).click();
    assert.equal(await dialog.getByRole("checkbox", { name: "Use fixture in this conversation", exact: true }).isChecked(), true);
    await dialog.getByRole("button", { name: "Close Agent settings", exact: true }).click();
    await page.getByRole("button", { name: "New thread", exact: true }).click();
    await page.getByRole("button", { name: "Agent", exact: true }).click();
    assert.equal(await dialog.getByRole("checkbox", { name: "Use fixture in this conversation", exact: true }).isChecked(), false);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("MCP settings shortcut saves the thread selection and returns focus to Agent", async () => {
  const { page, errors } = await openApp();
  try {
    await page.evaluate(() => (window as any).__deletionTest.enableMcp());
    await page.getByRole("button", { name: "Viewed Existing thread", exact: true }).click();
    const agent = page.getByRole("button", { name: "Agent", exact: true });
    await agent.click();
    const dialog = page.getByRole("dialog", { name: "Agent settings" });
    await dialog.getByRole("checkbox", { name: "Use fixture in this conversation", exact: true }).check();
    await dialog.getByRole("button", { name: "Manage connections" }).click();
    await dialog.waitFor({ state: "hidden" });
    const settings = page.getByRole("region", { name: "Settings", exact: true });
    await settings.getByRole("button", { name: "Add connection" }).waitFor();
    assert.deepEqual(await page.evaluate(async () =>
      (await (window as any).axiomDesktop.agent.desktopMcp({ threadId: "old-thread", action: { kind: "list" } })).selectedTools,
    ), ["mcp__fixture__echo"]);
    await page.keyboard.press("Escape");
    await settings.waitFor({ state: "detached" });
    await page.waitForFunction(() => document.activeElement?.hasAttribute("data-agent-toggle"));
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("MCP settings add and test a local server without displaying saved secrets", async () => {
  const { page, errors } = await openApp();
  try {
    await page.evaluate(() => (window as any).__deletionTest.enableMcp());
    await openAccountScreen(page, "Settings");
    await page.getByRole("tab", { name: "MCP connections", exact: true }).click();
    await page.getByRole("button", { name: "Add connection" }).click();
    await page.getByRole("radio", { name: "Local process", exact: true }).check();
    await page.getByRole("textbox", { name: /^Name/ }).fill("new_local");
    await page.getByRole("textbox", { name: "Command", exact: true }).fill("npx");
    await page.getByRole("textbox", { name: "Arguments (JSON array)" }).fill('["-y","example-server"]');
    await page.getByRole("button", { name: "Add variable", exact: true }).click();
    await page.getByRole("textbox", { name: "Variable 1 name" }).fill("API_KEY");
    await page.getByLabel("Variable 1 value").fill("browser-fixture-secret-value");
    await page.getByRole("button", { name: "Save connection" }).click();
    const server = page.getByRole("region", { name: "new_local connection" });
    await server.getByRole("button", { name: "Test connection" }).click();
    await server.getByText(/Ready with 1 tool/).waitFor();
    await server.getByText("Inspect tools").click();
    await server.getByText("mcp__new_local__echo", { exact: true }).waitFor();
    await server.getByRole("button", { name: "Edit", exact: true }).click();
    assert.equal(await page.getByLabel("Variable 1 value").count(), 0);
    assert.doesNotMatch(await page.locator("body").innerText(), /browser-fixture-secret-value/);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("composer edit visually rewinds without unmounting images, preserves draft/scroll on cancel, and edits attachments", async () => {
  const { page, errors } = await openApp("linux", false, [], "medium", true);
  try {
    await page.getByRole("button", { name: "Viewed Existing thread", exact: true }).click();
    // Generate a realistic >64 KiB PNG so StoredAttachments exercises the blob: URL cache path.
    await page.evaluate(() => {
      const canvas = document.createElement("canvas");
      canvas.width = 256;
      canvas.height = 256;
      const ctx = canvas.getContext("2d")!;
      const imgData = ctx.createImageData(256, 256);
      let seed = 1337;
      for (let i = 0; i < imgData.data.length; i += 4) {
        seed = (seed * 1664525 + 1013904223) >>> 0;
        imgData.data[i] = seed & 255;
        imgData.data[i + 1] = (seed >>> 8) & 255;
        imgData.data[i + 2] = (seed >>> 16) & 255;
        imgData.data[i + 3] = 255;
      }
      ctx.putImageData(imgData, 0, 0);
      const image = canvas.toDataURL("image/png").split(",")[1]!;
      const savedImage = { kind: "image", name: "photo.png", image: { mimeType: "image/png", data: image } };
      (window as any).axiomDesktop.agent.getAttachments = async (_threadId: string, itemId: string) =>
        ({ attachments: itemId === "u2" ? [savedImage] : [] });
      (window as any).__deletionTest.setTimeline([
        { id: "u1", turnId: "t1", kind: "user", text: "Turn one question", status: "completed" },
        { id: "a1", turnId: "t1", kind: "assistant", text: "Turn one answer\n\n" + "Spacer paragraph.\n\n".repeat(12), status: "completed" },
        { id: "u2", turnId: "t2", kind: "user", text: "Inspect this photo", status: "completed", raw: { metadata: { attachments: [{ name: "photo.png", kind: "image" }] } } },
        { id: "a2", turnId: "t2", kind: "assistant", text: "Turn two answer\n\n" + "More text.\n\n".repeat(12), status: "completed" },
        { id: "u3", turnId: "t3", kind: "user", text: "Turn three follow-up", status: "completed" },
        { id: "a3", turnId: "t3", kind: "assistant", text: "Turn three answer", status: "completed" },
      ]);
    });

    // Wait for the multi-turn transcript to overflow before pausing auto-scroll with a real
    // wheel gesture upward, then scroll turn 2 into view so StoredAttachments' IntersectionObserver
    // loads it and we verify blob: URL usage.
    const scroller = page.locator("[data-chat-scroll]");
    await page.waitForFunction(() => {
      const el = document.querySelector("[data-chat-scroll]") as HTMLElement | null;
      return Boolean(el && el.scrollHeight > el.clientHeight + 200 && el.scrollTop > 0);
    });
    await scroller.hover();
    await page.mouse.wheel(0, -120);
    const turnTwoRow = page.locator('[data-timeline-kind="user"]').nth(1);
    const turnTwoEditBtn = turnTwoRow.getByRole("button", { name: "Edit message", exact: true });
    await turnTwoRow.scrollIntoViewIfNeeded();
    const storedImg = turnTwoRow.locator("img");
    await storedImg.waitFor();
    await page.waitForFunction(() => {
      const img = document.querySelectorAll('[data-timeline-kind="user"]')[1]?.querySelector("img");
      return Boolean(img && img.src.startsWith("blob:") && img.complete && img.naturalWidth > 0);
    });
    await turnTwoEditBtn.scrollIntoViewIfNeeded();

    // Save an unsent normal draft and record the scrolled non-bottom position.
    const composer = page.locator("textarea[data-chat-input]");
    await composer.fill("Unsent normal draft to keep");
    const savedBefore = await page.evaluate(() => {
      const scroller = document.querySelector("[data-chat-scroll]") as HTMLElement;
      const img = document.querySelectorAll('[data-timeline-kind="user"]')[1]?.querySelector("img") as HTMLImageElement;
      (window as any).__savedEditImg = img;
      return { scrollTop: scroller.scrollTop, src: img.src };
    });
    assert.ok(savedBefore.scrollTop > 0);

    // Entering Regenerate on turn 2 and then clicking Edit on that same user message switches cleanly into Edit mode.
    await turnTwoRow.getByRole("button", { name: "Regenerate message", exact: true }).click();
    await page.locator('[data-revision-banner="regenerate"]').waitFor();
    await turnTwoEditBtn.click();
    const editBanner = page.locator('[data-revision-banner="edit"]');
    await editBanner.waitFor();
    assert.equal(await composer.inputValue(), "Inspect this photo");
    await page.locator('.composer-shell [data-attachment-card]').getByText("photo.png", { exact: true }).waitFor();
    assert.equal(await page.locator('[data-timeline-kind="user"]').nth(0).isVisible(), true);
    assert.equal(await page.locator('[data-timeline-kind="user"]').nth(1).isVisible(), false);
    assert.equal(await page.locator('[data-timeline-kind="user"]').nth(2).isVisible(), false);

    // Cancel via Escape: hidden rows reappear with the EXACT same DOM <img> element, original scrollTop, and untouched normal draft.
    await composer.press("Escape");
    await editBanner.waitFor({ state: "hidden" });
    assert.equal(await composer.inputValue(), "Unsent normal draft to keep");
    assert.equal(await page.locator('[data-timeline-kind="user"]').nth(1).isVisible(), true);
    assert.equal(await page.locator('[data-timeline-kind="user"]').nth(2).isVisible(), true);
    const afterCancel = await page.evaluate(() => {
      const scroller = document.querySelector("[data-chat-scroll]") as HTMLElement;
      const img = document.querySelectorAll('[data-timeline-kind="user"]')[1]?.querySelector("img") as HTMLImageElement;
      return {
        sameNode: img === (window as any).__savedEditImg,
        src: img.src,
        scrollTop: scroller.scrollTop,
      };
    });
    assert.equal(afterCancel.sameNode, true, "cancelling edit must not unmount or remount timeline images");
    assert.equal(afterCancel.src, savedBefore.src);
    assert.ok(Math.abs(afterCancel.scrollTop - savedBefore.scrollTop) <= 2, `scrollTop mismatch: ${afterCancel.scrollTop} vs ${savedBefore.scrollTop}`);

    // Re-enter edit, remove photo.png, add replacement.txt, and send.
    await page.locator('[data-timeline-kind="user"]').nth(1).getByRole("button", { name: "Edit message", exact: true }).click();
    await editBanner.waitFor();
    await page.locator('.composer-shell').getByRole("button", { name: "Remove photo.png", exact: true }).click();
    await page.locator('.composer-shell input[type="file"]').setInputFiles({
      name: "replacement.txt",
      mimeType: "text/plain",
      buffer: Buffer.from("updated notes"),
    });
    await page.locator('.composer-shell [data-attachment-card]').getByText("replacement.txt", { exact: true }).waitFor();
    await composer.fill("Inspect this replacement file");
    await page.getByRole("button", { name: "Save and send", exact: true }).click();
    await editBanner.waitFor({ state: "hidden" });
    assert.equal(await composer.inputValue(), "Unsent normal draft to keep");

    // Re-enter edit and remove ALL attachments, sending text-only (attachments: []).
    await page.locator('[data-timeline-kind="user"]').nth(1).getByRole("button", { name: "Edit message", exact: true }).click();
    await editBanner.waitFor();
    await page.locator('.composer-shell').getByRole("button", { name: "Remove photo.png", exact: true }).click();
    await composer.fill("Text only now");
    await page.getByRole("button", { name: "Save and send", exact: true }).click();
    await editBanner.waitFor({ state: "hidden" });

    const reviseCalls = await page.evaluate(() => (window as any).__deletionTest.calls.filter((call: any) => call.method === "revise"));
    assert.equal(reviseCalls.length, 2);
    assert.equal(reviseCalls[0].userItemId, "u2");
    assert.equal(reviseCalls[0].text, "Inspect this replacement file");
    assert.equal(reviseCalls[0].attachments?.length, 1);
    assert.equal(reviseCalls[0].attachments[0].name, "replacement.txt");
    assert.equal(reviseCalls[1].userItemId, "u2");
    assert.equal(reviseCalls[1].text, "Text only now");
    assert.deepEqual(reviseCalls[1].attachments, []);
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});

test("mobile viewport edit and regenerate exit revision immediately when streaming begins", async () => {
  const { page, errors } = await openApp("linux", false, [], "medium", true);
  try {
    await page.getByRole("button", { name: "Viewed Existing thread", exact: true }).click();
    await page.getByRole("button", { name: "Collapse sidebar", exact: true }).click();
    await page.setViewportSize({ width: 390, height: 844 });
    await page.evaluate(() => {
      (window as any).__deletionTest.setTimeline([
        { id: "u1", turnId: "t1", kind: "user", text: "Mobile question", status: "completed" },
        { id: "a1", turnId: "t1", kind: "assistant", text: "Mobile answer", status: "completed" },
      ]);
      // Hold revisePrompt pending like a real Desktop streaming turn.
      (window as any).__deletionTest.holdSetup("revise");
    });

    await page.getByRole("button", { name: "Edit message", exact: true }).click();
    const editBanner = page.locator('[data-revision-banner="edit"]');
    await editBanner.waitFor();
    const composer = page.locator("textarea[data-chat-input]");
    await composer.fill("Edited mobile question");
    await page.getByRole("button", { name: "Save and send", exact: true }).click();
    await page.waitForFunction(() => (window as any).__deletionTest.calls.some((call: any) => call.method === "revise"));

    // Simulate sidecar accepting revision and starting the streaming turn BEFORE revisePrompt resolves.
    await page.evaluate(() => {
      (window as any).__deletionTest.setTimeline([
        { id: "u1-new", turnId: "t2", kind: "user", text: "Edited mobile question", status: "completed" },
        { id: "a1-new", turnId: "t2", kind: "assistant", text: "Streaming reply…", status: "streaming" },
      ], true);
    });

    // Edit banner must disappear immediately and the Stop button must be active while revisePrompt is still pending.
    await editBanner.waitFor({ state: "hidden" });
    const stopButton = page.getByRole("button", { name: "Stop generating", exact: true });
    await stopButton.waitFor();
    assert.equal(await stopButton.isEnabled(), true);
    await page.evaluate(() => (window as any).__deletionTest.releaseSetup("revise"));
    assert.deepEqual(errors, []);
  } finally { await page.close(); }
});
});
