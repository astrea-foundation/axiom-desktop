import { DraftJournal } from "./draft-recovery";
import { agentFailure } from "./agent-errors";
import { localPayloadRequest, requireLocalPayloadAccount } from "./local-payload";
import { createSignalShutdown, ignoreBrokenStdio, installSignalShutdown, sendToWindow } from "./process-shutdown";
import {prepareUpdateRestart, prepareLocalState, releaseLocalState} from './update-lifecycle';
import {LocalStateLifecycle} from './local-state-lifecycle';
import { validatePrompt } from "@axiom/axiom-acp-client";
import { existsSync } from "node:fs";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import { dirname, isAbsolute, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { spawn } from "node:child_process";
import { app, safeStorage, BrowserWindow, clipboard, dialog, ipcMain, Menu, nativeImage, nativeTheme, shell, type IpcMainInvokeEvent } from "electron";
import { createChildEnvironment, DESKTOP_SIDECAR_INHERITED_ENV } from "@axiom/axiom-acp-client";
import type { ElicitationOutcome, FeedbackCategory, FeedbackDiagnostics, FeedbackSubmitRequest, ListThreadsRequest, LoginMethod, PermissionOutcome, ThreadSettingsRequest } from "@axiom/axiom-acp-client";
import { AgentSidecar, resolveSidecar } from "./agent-sidecar";
import { ProxySupervisor } from "./proxy-supervisor";
import { desktopMcpRequest } from "./desktop-mcp-settings";
import { agentRevision, desktopAgentRequest } from "./desktop-agent-settings";
import { requirePaymentAccount, resolveServiceOrigins, sidecarOrigins, STAGING_API_ORIGIN } from "./service-origins";
import { platformWindowChrome } from "./window-chrome";
import { InterfaceSizeController } from "./interface-size";
import { installMacCli } from "./install-cli";
import { APP_ID, APP_NAME, setLinuxDesktopIdentity } from "../../scripts/desktop-identity.mjs";
import { UpdateService } from "./update-service";
import { readAutoUpdate, writeAutoUpdate } from "./update-settings";
import { updateIdentity } from "./update-identity";
import { nativeUpdates } from "./native-updates";
import { claimFirstLaunchUpdate } from "./first-launch-update";
import { claimAstreaBanner } from "./astrea-banner";
import { localProfile, shouldPinSystemUserData } from "./local-profile";
import { installPageContextMenu } from "./page-context-menu";
import { FactoryResetController, checkFactoryResetSupport, factoryResetError, factoryResetRelaunch } from "./factory-reset";

const __dirname = dirname(fileURLToPath(import.meta.url));
ignoreBrokenStdio(process.stdout);
ignoreBrokenStdio(process.stderr);

const WINDOW_WIDTH = 1320;
const WINDOW_HEIGHT = 860;
const BACKGROUND = "#f2f2f4";
const BACKGROUND_DARK = "#141416";
const IS_STAGING_PROFILE = !app.isPackaged && process.env.AXIOM_DESKTOP_STAGING_PROFILE === "1";
const LOCAL_PROFILE = localProfile({ packaged: app.isPackaged, environment: process.env, home: app.getPath("home") });
// TODO(brand): confirm the legal line before release.
const COPYRIGHT = "© 2026 Astrea Foundation";
const proxy = new ProxySupervisor(async (port, accountId, token) => {
  const command = await resolveSidecar();
  const origins = resolveServiceOrigins({ packaged: app.isPackaged, authUrl: process.env.AXIOM_AUTH_URL, apiUrl: process.env.AXIOM_BASE_URL });
  return spawn(command, ["desktop-proxy", "--account-id", accountId, "--bind", `127.0.0.1:${port}`, "--axiom-base-url", origins.api], {
    cwd: app.getPath("home"), windowsHide: true, stdio: "pipe",
    env: createChildEnvironment(process.env, {
      ...sidecarOrigins(origins, !app.isPackaged && process.env.AXIOM_BASE_URL !== undefined),
      AXIOM_PROXY_TOKEN: token,
      ...LOCAL_PROFILE.sidecarEnv,
    }, ["AXIOM_API_KEY"], DESKTOP_SIDECAR_INHERITED_ENV),
  });
}, (state) => {
  for (const window of BrowserWindow.getAllWindows()) sendToWindow(window, "proxy:state-changed", state);
});
const knownDraftOwners = new Set<string>();
const sidecar = new AgentSidecar((state) => {
  if (state.connected && state.account?.state === "valid" && state.account.account?.id) knownDraftOwners.add(state.account.account.id);
  proxy.setAccount(state.connected && state.account?.state === "valid" ? state.account.account?.id ?? null : null, state.runtimeInstanceId);
});
let shutdownStarted = false;
let updates: UpdateService | undefined;
const allowedCloses = new WeakSet<BrowserWindow>();
const localLifecycle = new LocalStateLifecycle<BrowserWindow>({
  flush: prepareLocalState,
  release: releaseLocalState,
  close: window => {
    if (!window.isDestroyed()) { allowedCloses.add(window); window.close(); }
  },
  stop: async () => { await Promise.allSettled([proxy.dispose(), sidecar.stop(), updates?.dispose()]); },
  quit: () => { shutdownStarted = true; app.quit(); },
  failed: error => {
    const message = error instanceof Error ? error.message : "Local data could not be saved. Keep AstreaAI open and retry.";
    const window = BrowserWindow.getAllWindows().find(window => !window.isDestroyed());
    if (window) {
      window.show(); window.focus();
      void dialog.showMessageBox(window, { type: "error", title: "AstreaAI stayed open", message: "Your drafts could not be saved.", detail: message, buttons: ["Keep AstreaAI open"] });
    }
  },
});
const factoryReset = new FactoryResetController({
  isInstalling: () => updates?.snapshot().status === "installing" || shutdownStarted,
  isSavingLocalState: () => localLifecycle.busy,
  prepare: async () => {
    const executable = await resolveSidecar();
    await checkFactoryResetSupport(executable);
    const relaunch = factoryResetRelaunch({
      sidecar: executable, executable: process.env.APPIMAGE || app.getPath("exe"),
      argv: process.argv, userData: app.getPath("userData"),
      development: Boolean(developmentRendererUrl()), developmentRestart: process.env.AXIOM_DESKTOP_DEV_RESTART,
      profile: IS_STAGING_PROFILE ? "staging" : LOCAL_PROFILE.userDataName ? "local" : "system",
      profileName: IS_STAGING_PROFILE ? process.env.AXIOM_DESKTOP_STAGING_PROFILE_NAME
        : LOCAL_PROFILE.userDataName ? process.env.AXIOM_DESKTOP_LOCAL_PROFILE_NAME : undefined,
    });
    return () => app.relaunch(relaunch);
  },
  stop: async () => {
    await localLifecycle.cancelPending();
    await Promise.all([updates?.dispose(), proxy.dispose(), sidecar.stop()]);
  },
  quit: () => { shutdownStarted = true; app.quit(); },
});
// Dev-only: preview another platform's chrome (AXIOM_DESKTOP_PLATFORM_PREVIEW=win32).
const PLATFORM_PREVIEW = app.isPackaged ? undefined : process.env.AXIOM_DESKTOP_PLATFORM_PREVIEW;

// Separate Electron storage and the single-instance lock before either is used.
// Packaged releases cannot opt in to development staging via environment variables.
if (IS_STAGING_PROFILE) {
  const origins = resolveServiceOrigins({ packaged: false,
    authUrl: process.env.AXIOM_AUTH_URL, apiUrl: process.env.AXIOM_BASE_URL });
  if (origins.api !== STAGING_API_ORIGIN) throw new Error("Staging profile requires staging service origins");
  app.setPath("userData", join(app.getPath("appData"), "Axiom Staging"));
}
if (LOCAL_PROFILE.userDataName) {
  app.setPath("userData", join(app.getPath("appData"), LOCAL_PROFILE.userDataName));
}
if (!IS_STAGING_PROFILE && !LOCAL_PROFILE.userDataName) {
  if (shouldPinSystemUserData({
    appData: app.getPath("appData"),
    userData: app.getPath("userData"),
    appName: app.getName(),
    hasUserDataDirSwitch: app.commandLine.hasSwitch("user-data-dir"),
    platform: process.platform,
  })) {
    app.setPath("userData", join(app.getPath("appData"), "Axiom"));
  }
}
// Electron 37 derives X11 WM_CLASS from this name, not --class. Keep it stable
// across profiles; staging already has isolated userData above.
app.setName(APP_NAME);
app.setAppUserModelId(APP_ID);
// Electron 37 reads CHROME_DESKTOP for its Wayland app_id; setDesktopName is
// unavailable. Also cover packaged launches outside our development script.
setLinuxDesktopIdentity(process.env, process.platform);
const primaryInstance = app.requestSingleInstanceLock();
if (!primaryInstance) app.quit();

function developmentRendererUrl(): string | undefined {
  return app.isPackaged ? undefined : process.env.ELECTRON_RENDERER_URL;
}

function boundedString(value: unknown, label: string, max = 4096): string {
  if (typeof value !== "string" || !value || value.length > max) {
    throw new Error(`${label} is invalid`);
  }
  return value;
}

function threadIds(value: unknown): string[] {
  if (!Array.isArray(value) || value.length === 0 || value.length > 1_000) {
    throw new Error("session selection is invalid");
  }
  const ids = value.map((id) => boundedString(id, "session ID", 128));
  if (new Set(ids).size !== ids.length) throw new Error("session selection contains duplicates");
  return ids;
}

const LOGIN_METHODS = new Set<LoginMethod>(["passkey", "google", "password", "ethereum_wallet"]);
const FEEDBACK_CATEGORIES: readonly FeedbackCategory[] = ["bug", "broken_feature", "performance", "ui_ux", "other"];

function feedbackFields(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function optionalBoundedString(value: unknown, label: string, max: number): string | undefined {
  if (value === undefined || value === null) return undefined;
  return boundedString(value, label, max);
}

function feedbackDiagnostics(value: unknown): FeedbackDiagnostics {
  if (!feedbackFields(value)) {
    throw new Error("feedback diagnostics are invalid");
  }
  const fields = value;
  const allowed = new Set(["appVersion", "os", "arch", "locale", "modelId", "errorCode"]);
  if (Object.keys(fields).some((key) => !allowed.has(key))) {
    throw new Error("feedback diagnostics contain unsupported fields");
  }
  return {
    locale: optionalBoundedString(fields.locale, "feedback locale", 20),
    modelId: optionalBoundedString(fields.modelId, "feedback model ID", 120),
    errorCode: optionalBoundedString(fields.errorCode, "feedback error code", 80),
    appVersion: optionalBoundedString(fields.appVersion, "feedback version", 40),
    os: optionalBoundedString(fields.os, "feedback platform", 40),
    arch: optionalBoundedString(fields.arch, "feedback architecture", 40),
  };
}

function feedbackSubmitRequest(value: unknown): FeedbackSubmitRequest {
  if (!feedbackFields(value)) {
    throw new Error("feedback request is invalid");
  }
  const fields = value;
  const allowed = new Set(["category", "title", "description", "includeDiagnostics", "diagnostics"]);
  if (Object.keys(fields).some((key) => !allowed.has(key))) {
    throw new Error("feedback request contains unsupported fields");
  }
  const category = FEEDBACK_CATEGORIES.find(item => item === fields.category);
  if (!category) {
    throw new Error("feedback category is invalid");
  }
  const includeDiagnostics = fields.includeDiagnostics === true;
  if (fields.includeDiagnostics !== undefined && typeof fields.includeDiagnostics !== "boolean") {
    throw new Error("feedback includeDiagnostics is invalid");
  }
  const description = boundedString(fields.description, "feedback description", 4000);
  const title = optionalBoundedString(fields.title, "feedback title", 120);
  if (!includeDiagnostics && fields.diagnostics !== undefined && fields.diagnostics !== null) {
    throw new Error("feedback diagnostics require includeDiagnostics");
  }
  return {
    category,
    ...(title !== undefined ? { title } : {}),
    description,
    includeDiagnostics,
    ...(includeDiagnostics && fields.diagnostics !== undefined && fields.diagnostics !== null
      ? { diagnostics: feedbackDiagnostics(fields.diagnostics) }
      : {}),
  };
}

function loginMethod(value: unknown): LoginMethod | undefined {
  if (value === undefined) return undefined;
  if (typeof value !== "string" || !LOGIN_METHODS.has(value as LoginMethod)) {
    throw new Error("login method is invalid");
  }
  return value as LoginMethod;
}

type AgentHandler = (event: IpcMainInvokeEvent, ...args: unknown[]) => unknown;

function agentHandle(channel: string, handler: AgentHandler): void {
  ipcMain.handle(channel, (event, ...args) => {
    if (event.senderFrame !== event.sender.mainFrame) throw new Error("agent IPC requires the main renderer frame");
    const actual = new URL(event.senderFrame.url);
    const development = developmentRendererUrl();
    const trusted = development
      ? actual.origin === new URL(development).origin
      : actual.href === pathToFileURL(join(__dirname, "../renderer/index.html")).href;
    if (!trusted || !BrowserWindow.fromWebContents(event.sender)) {
      throw new Error("agent IPC rejected an untrusted renderer");
    }
    if (factoryReset.isPending()) throw new Error("AstreaAI is resetting. Wait for it to reopen.");
    if (localLifecycle.busy && (channel.startsWith("agent:prompt") || channel === "proxy:start")) {
      throw new Error("AstreaAI is saving local data before closing or changing accounts. Retry when it finishes.");
    }
    if (updates?.snapshot().status === 'installing' && (channel.startsWith('agent:prompt') || channel === 'proxy:start')) {
      throw new Error('AstreaAI is installing an update. Wait for it to restart.');
    }
    if (["agent:api-key-create", "agent:credit-billing", "agent:create-crypto-payment", "agent:crypto-invoice-action"].includes(channel)) {
      return Promise.resolve().then(() => handler(event, ...args)).catch(agentFailure);
    }
    return handler(event, ...args);
  });
}

function installAgentIpc(): void {
  const drafts = new DraftJournal(join(app.getPath("userData"), "pending-drafts"), safeStorage);
  agentHandle("agent:draft-preserve", (_event, owner, key, draft) => {
    const account = boundedString(owner, "account", 512);
    if (!localLifecycle.busy && updates?.snapshot().status !== "installing") {
      requireLocalPayloadAccount(account, sidecar.state());
    } else if (!knownDraftOwners.has(account)) {
      throw new Error("Inactive drafts can only be preserved during shutdown.");
    }
    return drafts.preserve(account, boundedString(key, "draft", 2048), draft);
  });
  agentHandle("agent:draft-recovery", async (_event, owner, key, remove) => {
    const account = boundedString(owner, "account", 512);
    const id = boundedString(key, "draft", 2048);
    requireLocalPayloadAccount(account, sidecar.state());
    if (remove === true) { await drafts.remove(account, id); return null; }
    const draft = await drafts.read(account, id);
    requireLocalPayloadAccount(account, sidecar.state());
    return draft;
  });
  agentHandle("astrea-banner:claim", () => claimAstreaBanner(app.getPath("userData")));
  agentHandle("app:factory-reset", (_event, confirmation: unknown) => factoryReset.reset(confirmation));
  agentHandle("proxy:state", () => proxy.snapshot());
  agentHandle("proxy:start", (_event, port: unknown, accountId: unknown, runtimeId: unknown) => {
    if (!Number.isInteger(port) || (port as number) < 1 || (port as number) > 65535) throw new Error("Port must be between 1 and 65535");
    return proxy.start(port as number, boundedString(accountId, "account ID", 128), boundedString(runtimeId, "runtime ID", 128));
  });
  agentHandle("proxy:stop", () => proxy.stop());
  agentHandle("proxy:copy-token", (_event, accountId: unknown, runtimeId: unknown) => {
    clipboard.writeText(proxy.copyToken(boundedString(accountId, "account ID", 128), boundedString(runtimeId, "runtime ID", 128)));
  });
  agentHandle("agent:state", (event) => sidecar.rendererState(event.sender));
  agentHandle("agent:image-read", (event, context: unknown, id: unknown) =>
    sidecar.rendererImage(event.sender, boundedString(context, "image context", 128), boundedString(id, "image resource", 128)));
  agentHandle("agent:video-read", (event, context: unknown, id: unknown) =>
    sidecar.rendererVideo(event.sender, boundedString(context, "video context", 128), boundedString(id, "video resource", 128)));
  agentHandle("agent:composer-capabilities", () => sidecar.composerCapabilities());
  agentHandle("agent:composer-history", (_event, value?: unknown) => {
    if (value === undefined) return sidecar.listComposerHistory();
    if (!value || typeof value !== "object") throw new Error("Invalid composer history request");
    const raw = value as Record<string, unknown>;
    const options: { limit?: number; cursor?: string } = {};
    if (raw.limit !== undefined) {
      if (typeof raw.limit !== "number" || !Number.isInteger(raw.limit) || raw.limit < 1 || raw.limit > 100) {
        throw new Error("Invalid composer history limit");
      }
      options.limit = raw.limit;
    }
    if (raw.cursor !== undefined) {
      options.cursor = boundedString(raw.cursor, "composer history cursor", 256);
    }
    return sidecar.listComposerHistory(options);
  });
  agentHandle("agent:composer-read-asset", (_event, itemId: unknown, sha256: unknown, variant?: unknown) => {
    const id = boundedString(itemId, "composer item ID", 128);
    const digest = boundedString(sha256, "composer asset digest", 64);
    if (!/^[a-f0-9]{64}$/.test(digest)) throw new Error("Invalid composer asset digest");
    if (variant !== undefined && variant !== "full" && variant !== "thumbnail") {
      throw new Error("Invalid composer asset variant");
    }
    return sidecar.readComposerAsset(id, digest, variant);
  });
  agentHandle("agent:composer-delete", (_event, itemId: unknown) =>
    sidecar.deleteComposerItem(boundedString(itemId, "composer item ID", 128)));
  const parseComposerReferences = (raw: unknown) => {
    if (!Array.isArray(raw) || raw.length > 5) throw new Error("Invalid reference images");
    return raw.map((entry) => {
      if (!entry || typeof entry !== "object") throw new Error("Invalid reference image");
      const ref = entry as Record<string, unknown>;
      const mimeType = boundedString(ref.mimeType, "reference MIME type", 32);
      if (mimeType !== "image/png" && mimeType !== "image/jpeg") throw new Error("Use PNG or JPEG images.");
      return {
        name: boundedString(ref.name, "reference name", 256),
        mimeType,
        data: boundedString(ref.data, "reference bytes", 28_000_000),
      };
    });
  };
  agentHandle("agent:composer-rewrite", (event, value: unknown) => {
    if (!value || typeof value !== "object") throw new Error("Invalid composer rewrite request");
    const request = value as Record<string, unknown>;
    if (request.kind !== "image" && request.kind !== "video") throw new Error("Invalid composer media kind");
    if (typeof request.referenceCount !== "number" || !Number.isInteger(request.referenceCount) || request.referenceCount < 0 || request.referenceCount > 5) {
      throw new Error("Invalid reference count");
    }
    const references = request.references === undefined ? [] : parseComposerReferences(request.references);
    return sidecar.rewriteComposerPrompt(event.sender, {
      requestId: boundedString(request.requestId, "request ID", 128),
      kind: request.kind,
      prompt: boundedString(request.prompt, "prompt", 8192),
      modelId: boundedString(request.modelId, "model ID", 256),
      aspectRatio: boundedString(request.aspectRatio, "aspect ratio", 16),
      referenceCount: request.referenceCount,
      ...(references.length ? { references } : {}),
    });
  });
  agentHandle("agent:composer-generate", (event, value: unknown) => {
    if (!value || typeof value !== "object") throw new Error("Invalid composer generation request");
    const request = value as Record<string, unknown>;
    if (request.kind !== "image" && request.kind !== "video") throw new Error("Invalid composer media kind");
    const references = parseComposerReferences(request.references);
    const imageQuality = request.imageQuality === undefined ? undefined
      : request.imageQuality === "fast" || request.imageQuality === "quality" || request.imageQuality === "ultra"
        ? request.imageQuality
        : (() => { throw new Error("Invalid image quality"); })();
    const videoDurationSeconds = request.videoDurationSeconds === undefined ? undefined
      : typeof request.videoDurationSeconds === "number"
        && Number.isInteger(request.videoDurationSeconds)
        && [3, 5, 8, 10].includes(request.videoDurationSeconds)
        ? request.videoDurationSeconds
        : (() => { throw new Error("Invalid video duration"); })();
    return sidecar.generateComposerMedia(event.sender, {
      requestId: boundedString(request.requestId, "request ID", 128),
      kind: request.kind,
      prompt: boundedString(request.prompt, "prompt", 8192),
      aspectRatio: boundedString(request.aspectRatio, "aspect ratio", 16),
      references,
      ...(request.modelId !== undefined ? { modelId: boundedString(request.modelId, "model ID", 256) } : {}),
      ...(imageQuality !== undefined ? { imageQuality } : {}),
      ...(videoDurationSeconds !== undefined ? { videoDurationSeconds } : {}),
    });
  });
  agentHandle("agent:composer-cancel", (_event, requestId: unknown) =>
    sidecar.cancelComposerRequest(boundedString(requestId, "request ID", 128)));
  agentHandle("agent:usage-summary", async (_event, accountId: unknown, period: unknown = "all_time", timezone: unknown = "UTC") => {
    const id = boundedString(accountId, "account ID", 128);
    if (period !== "week" && period !== "month" && period !== "all_time") throw new Error("Invalid usage period");
    const zone = boundedString(timezone, "timezone", 128);
    requirePaymentAccount(id, sidecar.state());
    const result = await sidecar.usageSummary({ period, timezone: zone });
    requirePaymentAccount(id, sidecar.state());
    return result;
  });
  agentHandle("agent:local-payload", async (_event, value: unknown) => {
    const request = localPayloadRequest(value);
    requireLocalPayloadAccount(request.accountId, sidecar.state());
    const result = await sidecar.localPayload(request);
    requireLocalPayloadAccount(request.accountId, sidecar.state());
    return result;
  });
  agentHandle("agent:desktop-bootstrap", () => sidecar.desktopBootstrap());
  agentHandle("agent:chat-new", () => sidecar.newChat());
  agentHandle("agent:chat-new-temporary", () => sidecar.newTemporaryChat());
  agentHandle("agent:chat-load", (_event, sessionId: unknown) =>
    sidecar.loadChat(boundedString(sessionId, "session ID", 128)),
  );
  // Do not alias the legacy channel: mismatched renderer/preload/main builds
  // must fail before a prompt can reach a runtime without Web consent support.
  agentHandle("agent:prompt-with-agent-context", (_event, sessionId: unknown, prompt: unknown, clientItemId: unknown, webEnabled: unknown, revision: unknown, mcpRevision: unknown) => {
    if (typeof webEnabled !== "boolean") throw new Error("webEnabled must be a boolean");
    return sidecar.prompt(
      boundedString(sessionId, "thread ID", 128),
      boundedString(prompt, "prompt", 4 * 1024 * 1024),
      boundedString(clientItemId, "client item ID", 512),
      webEnabled,
      agentRevision(revision), undefined, [], mcpRevision === undefined ? undefined : agentRevision(mcpRevision),
    );
  });
  for (const channel of ["agent:prompt-with-attachments", "agent:prompt-excluding-previous-attachments"]) {
    agentHandle(channel, (_event, sessionId: unknown, text: unknown, clientItemId: unknown, webEnabled: unknown, revision: unknown, attachments: unknown, mcpRevision: unknown) => {
      if (typeof webEnabled !== "boolean" || typeof text !== "string") throw new Error("Invalid prompt input");
      validatePrompt(text, attachments);
      return sidecar.prompt(boundedString(sessionId, "thread ID", 128), text, boundedString(clientItemId, "client item ID", 512), webEnabled, agentRevision(revision), undefined, attachments, mcpRevision === undefined ? undefined : agentRevision(mcpRevision), channel === "agent:prompt-excluding-previous-attachments");
    });
  }
  agentHandle("agent:session-continue", (_event, sessionId: unknown, webEnabled: unknown, revision: unknown, mcpRevision: unknown) => {
    if (typeof webEnabled !== "boolean") throw new Error("webEnabled must be a boolean");
    return sidecar.continueSession(boundedString(sessionId, "thread ID", 128), webEnabled,
      agentRevision(revision), mcpRevision === undefined ? undefined : agentRevision(mcpRevision));
  });
  agentHandle("agent:attachments", (_event, threadId: unknown, userItemId: unknown) =>
    sidecar.getAttachments(boundedString(threadId, "thread ID", 128), boundedString(userItemId, "user message ID", 512)));
  agentHandle("agent:image-regenerate", (_event, threadId: unknown, callId: unknown) =>
    sidecar.regenerateImage(boundedString(threadId, "thread ID", 128), boundedString(callId, "image call ID", 512)));
  agentHandle("agent:image-resolve", (_event, threadId: unknown, imageId: unknown) => {
    const id = boundedString(imageId, "image ID", 36);
    if (!/^img_[0-9a-f]{32}$/.test(id)) throw new Error("Invalid image ID");
    return sidecar.resolveImage(boundedString(threadId, "thread ID", 128), id);
  });
  agentHandle("agent:prompt-revise", (_event, sessionId: unknown, text: unknown, userItemId: unknown, expectedRevision: unknown, webEnabled: unknown, revision: unknown, mcpRevision: unknown, attachments?: unknown) => {
    if (typeof webEnabled !== "boolean") throw new Error("webEnabled must be a boolean");
    if (typeof text !== "string") throw new Error("Invalid prompt input");
    const replaceAttachments = attachments !== undefined;
    if (replaceAttachments) {
      validatePrompt(text, attachments, false);
    } else {
      validatePrompt(text, [], true);
    }
    return sidecar.prompt(boundedString(sessionId, "thread ID", 128), text,
      crypto.randomUUID(), webEnabled, agentRevision(revision), {
        userItemId: boundedString(userItemId, "user message ID", 512),
        expectedRevision: agentRevision(expectedRevision),
        ...(replaceAttachments ? { replaceAttachments: true } : {}),
      }, replaceAttachments ? attachments : [], mcpRevision === undefined ? undefined : agentRevision(mcpRevision));
  });
  agentHandle("agent:cancel", (_event, sessionId: unknown) =>
    sidecar.cancel(boundedString(sessionId, "session ID", 128)),
  );
  agentHandle("agent:steer", (_event, value: unknown) => {
    if (!value || typeof value !== "object") throw new Error("Invalid steering request");
    const request = value as Record<string, unknown>;
    if (typeof request.webEnabled !== "boolean") throw new Error("webEnabled must be a boolean");
    return sidecar.steer({
      threadId: boundedString(request.threadId, "thread ID", 128),
      expectedTurnId: boundedString(request.expectedTurnId, "turn ID", 128),
      clientItemId: boundedString(request.clientItemId, "client item ID", 128),
      text: boundedString(request.text, "steering input", 64 * 1024),
      webEnabled: request.webEnabled,
      agentRevision: agentRevision(request.agentRevision ?? 0),
    });
  });
  agentHandle("agent:desktop-mcp", (_event, value: unknown) => sidecar.desktopMcp(desktopMcpRequest(value)));
  agentHandle("agent:desktop-agent-configure", (_event, value: unknown) => sidecar.configureDesktopAgent(desktopAgentRequest(value)));
  agentHandle("agent:working-directory-choose", async (event, current: unknown) => {
    const state = sidecar.state();
    if (!state.connected || state.account?.state !== "valid") throw new Error("Sign in before choosing a working directory");
    const owner = BrowserWindow.fromWebContents(event.sender);
    if (!owner) throw new Error("Desktop window is unavailable");
    const defaultPath = current == null ? undefined : boundedString(current, "working directory", 32_768);
    if (defaultPath !== undefined && (!isAbsolute(defaultPath) || defaultPath.includes("\0"))) throw new Error("Working directory must be an absolute path");
    const selected = await dialog.showOpenDialog(owner, { title: "Choose Agent working directory", properties: ["openDirectory", "createDirectory"], defaultPath });
    const latest = sidecar.state();
    if (latest.runtimeInstanceId !== state.runtimeInstanceId || latest.account?.state !== "valid"
      || latest.account.account?.id !== state.account.account?.id) throw new Error("The account changed while choosing a directory");
    return selected.canceled ? null : selected.filePaths[0] ?? null;
  });
  agentHandle("agent:set-config", (_event, sessionId: unknown, configId: unknown, value: unknown) =>
    sidecar.setConfig(
      boundedString(sessionId, "session ID", 128),
      boundedString(configId, "config ID", 64),
      boundedString(value, "configuration value", 512),
    ),
  );
  agentHandle("agent:threads-list", (_event, value: unknown) => {
    if (value !== undefined && (!value || typeof value !== "object")) throw new Error("thread query is invalid");
    const raw = (value ?? {}) as Record<string, unknown>;
    const request: ListThreadsRequest = {};
    if (raw.query !== undefined) request.query = boundedString(raw.query, "query", 512);
    if (raw.cursor !== undefined) request.cursor = boundedString(raw.cursor, "cursor", 64);
    if (raw.includeArchived !== undefined) {
      if (typeof raw.includeArchived !== "boolean") throw new Error("includeArchived is invalid");
      request.includeArchived = raw.includeArchived;
    }
    if (raw.limit !== undefined) {
      if (!Number.isInteger(raw.limit) || (raw.limit as number) < 1 || (raw.limit as number) > 500) throw new Error("session limit is invalid");
      request.limit = raw.limit as number;
    }
    return sidecar.listThreads(request);
  });
  agentHandle("agent:models-list", () => sidecar.listModels());
  agentHandle("agent:thread-rename", (_event, threadId: unknown, title: unknown) =>
    sidecar.renameThread(boundedString(threadId, "thread ID", 128), boundedString(title, "thread title", 512)),
  );
  agentHandle("agent:set-settings", (_event, value: unknown) => {
    if (!value || typeof value !== "object") throw new Error("settings are invalid");
    const raw = value as Record<string, unknown>;
    const settings: ThreadSettingsRequest = {
      threadId: boundedString(raw.threadId, "thread ID", 128),
    };
    if (raw.model !== undefined) settings.model = boundedString(raw.model, "model", 512);
    if (raw.thinkingLevel !== undefined) settings.thinkingLevel = boundedString(raw.thinkingLevel, "thinking level", 32);
    if (raw.permissionProfile !== undefined) {
      throw new Error("desktop chat permission profile cannot be changed");
    }
    return sidecar.setSettings(settings);
  });
  agentHandle("agent:set-new-chat-model", (_event, owner: unknown, model: unknown, thinking: unknown) => {
    requireLocalPayloadAccount(boundedString(owner, "account", 512), sidecar.state());
    return sidecar.setProfilePreferences({
      model: boundedString(model, "model", 512),
      thinkingLevel: boundedString(thinking, "thinking level", 32),
    });
  });
  agentHandle("agent:set-custom-instructions", (_event, value: unknown) => {
    if (typeof value !== "string" || value.includes("\0") || value.length > 32 * 1024) {
      throw new Error("custom instructions are invalid");
    }
    return sidecar.setProfilePreferences({ customInstructions: value });
  });
  agentHandle("agent:account-status", () => sidecar.accountStatus());
  agentHandle("agent:api-keys", async (_event, accountId: unknown) => {
    const id = boundedString(accountId, "account ID", 128);
    requirePaymentAccount(id, sidecar.state());
    const result = await sidecar.apiKeys();
    requirePaymentAccount(id, sidecar.state());
    return result;
  });
  agentHandle("agent:api-key-create", async (_event, name: unknown, accountId: unknown) => {
    const id = boundedString(accountId, "account ID", 128);
    requirePaymentAccount(id, sidecar.state());
    const result = await sidecar.createApiKey(boundedString(name, "API key name", 480));
    requirePaymentAccount(id, sidecar.state());
    return result;
  });
  agentHandle("agent:api-key-revoke", async (_event, keyId: unknown, accountId: unknown) => {
    const id = boundedString(accountId, "account ID", 128);
    requirePaymentAccount(id, sidecar.state());
    const result = await sidecar.revokeApiKey(boundedString(keyId, "API key ID", 128));
    requirePaymentAccount(id, sidecar.state());
    return result;
  });
  agentHandle("agent:billing-status", () => sidecar.billingStatus());
  agentHandle("agent:credit-billing", async (_event, request: unknown, accountId: unknown) => {
    const id = boundedString(accountId, "account ID", 128);
    requirePaymentAccount(id, sidecar.state());
    const { validateCreditAction, allowedBillingUrl } = await import("@axiom/axiom-acp-client");
    const action = validateCreditAction(request);
    const response = await sidecar.creditBilling(action);
    requirePaymentAccount(id, sidecar.state());
    if (["checkout", "portal", "setup_card", "create_card_payment", "operation"].includes(action.kind)) {
      const result = response.result;
      const url = result.kind === "portal" ? result.value.url : result.kind === "operation" ? result.value.url
        : result.kind === "card_payment" ? result.value.checkout_url : null;
      if (url) {
        if (!allowedBillingUrl(url)) throw new Error("Invalid billing destination.");
        await shell.openExternal(url);
      }
    }
    return response;
  });
  agentHandle("agent:crypto-options", async (_event, accountId: unknown) => {
    const id = boundedString(accountId, "account ID", 128);
    requirePaymentAccount(id, sidecar.state());
    const result = await sidecar.cryptoOptions();
    requirePaymentAccount(id, sidecar.state());
    return result;
  });
  agentHandle("agent:crypto-payments", async (_event, accountId: unknown) => {
    const id = boundedString(accountId, "account ID", 128);
    requirePaymentAccount(id, sidecar.state());
    const result = await sidecar.cryptoPayments();
    requirePaymentAccount(id, sidecar.state());
    return result;
  });
  agentHandle("agent:crypto-invoice-action", async (_event, request: unknown, accountId: unknown) => {
    const id = boundedString(accountId,"account ID",128);
    requirePaymentAccount(id,sidecar.state());
    if (!request || typeof request !== "object" || Array.isArray(request)) throw new Error("Invalid invoice action.");
    const fields=request as Record<string,unknown>;
    if (Object.keys(fields).some(key => !["invoiceId","action","id","previousQuoteId"].includes(key))
      || !["cancel","check","refresh"].includes(String(fields.action))) throw new Error("Invalid invoice action.");
    const result=await sidecar.cryptoInvoiceAction({invoiceId:boundedString(fields.invoiceId,"invoice ID",36),
      action:fields.action as "cancel" | "check" | "refresh",
      ...(fields.id === undefined ? {} : {id:boundedString(fields.id,"quote ID",36)}),
      ...(fields.previousQuoteId === undefined ? {} : {previousQuoteId:boundedString(fields.previousQuoteId,"previous quote ID",36)})});
    requirePaymentAccount(id,sidecar.state());
    return result;
  });
  agentHandle("agent:create-crypto-payment", async (_event, request: unknown, accountId: unknown) => {
    const id = boundedString(accountId, "account ID", 128);
    requirePaymentAccount(id, sidecar.state());
    if (!request || typeof request !== "object" || Array.isArray(request)) throw new Error("Invalid payment request.");
    const fields = request as Record<string, unknown>;
    if (Object.keys(fields).some((key) => !["id", "amountMicrousd", "payCurrency"].includes(key))
      || typeof fields.amountMicrousd !== "number" || !Number.isSafeInteger(fields.amountMicrousd)) throw new Error("Invalid payment request.");
    const result = await sidecar.createCryptoPayment({id: boundedString(fields.id, "payment ID", 36),
      amountMicrousd: fields.amountMicrousd, payCurrency: boundedString(fields.payCurrency, "crypto", 32)});
    requirePaymentAccount(id, sidecar.state());
    return result;
  });
  agentHandle("agent:redeem-gift-code", async (_event, code: unknown, accountId: unknown) => {
    const id = boundedString(accountId, "account ID", 128);
    requirePaymentAccount(id, sidecar.state());
    const result = await sidecar.redeemGiftCode(boundedString(code, "gift code", 64));
    requirePaymentAccount(id, sidecar.state());
    return result;
  });
  agentHandle("agent:submit-feedback", async (_event, request: unknown, accountId: unknown) => {
    const validated = feedbackSubmitRequest(request);
    const state = sidecar.state();
    if (!state.connected || state.account?.state !== "valid" ||
        typeof accountId !== "string" || !accountId || state.account.account?.id !== accountId) {
      return { ok: false, code: "unauthenticated", message: "Please sign in to send a problem report." };
    }
    return sidecar.submitFeedback(validated);
  });
  agentHandle("agent:native-login-start", (_event, methodHint: unknown) =>
    sidecar.nativeLoginStart(loginMethod(methodHint)),
  );
  agentHandle("agent:native-login-complete", (_event, loginId: unknown) => {
    const id = boundedString(loginId, "login ID", 128);
    let cancelled = false;
    return localLifecycle.trackCancellable(async () => {
      await proxy.stop();
      if (cancelled) throw new Error("Account change cancelled while closing AstreaAI.");
      return sidecar.nativeLoginComplete(id);
    }, () => { cancelled = true; return sidecar.nativeLoginCancel(id); });
  });
  agentHandle("agent:native-login-cancel", (_event, loginId: unknown) =>
    sidecar.nativeLoginCancel(boundedString(loginId, "login ID", 128)),
  );
  agentHandle("agent:account-open", (_event, section: unknown) =>
    sidecar.openAccountPortal(section === "subscriptions" || section === "plans" ? section : undefined),
  );
  agentHandle("agent:announcements", () => sidecar.fetchAnnouncements());
  agentHandle("agent:logout", () => localLifecycle.account(async () => { await proxy.stop(); return sidecar.logout(); }));
  agentHandle("agent:security-prewarm", (_event, modelId: unknown, refresh?: unknown) =>
    sidecar.prewarmSecurity(boundedString(modelId, "model ID", 512), refresh === true),
  );
  agentHandle("agent:security-ensure", (_event, sessionId: unknown) =>
    sidecar.ensureSecurity(boundedString(sessionId, "session ID", 128)),
  );
  agentHandle("agent:security-verify", (_event, sessionId: unknown, acceptOutdatedTee: unknown, modelId: unknown) =>
    sidecar.verifySecurity(boundedString(sessionId, "session ID", 128), acceptOutdatedTee === true,
      acceptOutdatedTee === true ? boundedString(modelId, "model ID", 512) : undefined),
  );
  agentHandle("agent:compact", (_event, sessionId: unknown, focus: unknown) =>
    sidecar.compact(
      boundedString(sessionId, "session ID", 128),
      focus === undefined ? undefined : boundedString(focus, "compaction focus", 4096),
    ),
  );
  agentHandle("agent:delete-preview", (_event, ids: unknown) => sidecar.deletePreview(threadIds(ids)));
  agentHandle("agent:delete-confirm", async (_event, token: unknown, ids: unknown) => {
    const account = sidecar.state().account?.account?.id;
    const threads = threadIds(ids);
    const result = await sidecar.deleteConfirm(boundedString(token, "confirmation token", 128), threads);
    if (account && result.deleted === threads.length) await Promise.all(threads.flatMap(id => [
      drafts.remove(account, "axiom.draft.v1:" + encodeURIComponent(account) + ":" + encodeURIComponent(id)),
      drafts.remove(account, "draft-attachments:" + id),
    ]));
    return result;
  });
  agentHandle("agent:permission-resolve", (_event, interactionId: unknown, outcome: unknown) => {
    if (!outcome || typeof outcome !== "object") throw new Error("permission outcome is invalid");
    const permission = outcome as PermissionOutcome;
    if (permission.outcome !== "selected" && permission.outcome !== "cancelled") throw new Error("permission outcome is invalid");
    sidecar.resolvePermission(boundedString(interactionId, "interaction ID", 128), permission);
  });
  agentHandle("agent:elicitation-resolve", (_event, interactionId: unknown, outcome: unknown) => {
    if (!outcome || typeof outcome !== "object") throw new Error("elicitation outcome is invalid");
    const elicitation = outcome as ElicitationOutcome;
    if (!["accept", "decline", "cancel"].includes(elicitation.action)) throw new Error("elicitation outcome is invalid");
    sidecar.resolveElicitation(boundedString(interactionId, "interaction ID", 128), elicitation);
  });
  agentHandle("agent:collections-list", () => sidecar.listCollections());
  agentHandle("agent:collection-create", (_event, name: unknown) =>
    sidecar.createCollection(boundedString(name, "collection name", 256)),
  );
  agentHandle("agent:collection-rename", (_event, collectionId: unknown, name: unknown) =>
    sidecar.renameCollection(
      boundedString(collectionId, "collection ID", 128),
      boundedString(name, "collection name", 256),
    ),
  );
  agentHandle("agent:collection-collapsed", (_event, collectionId: unknown, collapsed: unknown) => {
    if (typeof collapsed !== "boolean") throw new Error("collection collapsed state is invalid");
    return sidecar.setCollectionCollapsed(
      boundedString(collectionId, "collection ID", 128),
      collapsed,
    );
  });
  agentHandle("agent:collection-move", (_event, collectionId: unknown, position: unknown) => {
    if (!Number.isSafeInteger(position)) throw new Error("collection position is invalid");
    return sidecar.moveCollection(
      boundedString(collectionId, "collection ID", 128),
      position as number,
    );
  });
  agentHandle("agent:collection-delete", (_event, collectionId: unknown) =>
    sidecar.deleteCollection(boundedString(collectionId, "collection ID", 128)),
  );
  agentHandle("agent:collection-assign", (_event, threadId: unknown, collectionId: unknown) =>
    sidecar.assignThreadCollection(
      boundedString(threadId, "thread ID", 128),
      collectionId === null ? null : boundedString(collectionId, "collection ID", 128),
    ),
  );
}

function captureDirFromArgv(argv: string[]): string | null {
  const flag = argv.find((arg) => arg === "--capture" || arg.startsWith("--capture="));
  if (!flag) return null;
  if (flag === "--capture") {
    return join(app.getPath("home"), "axiom-desktop-captures");
  }
  return flag.slice("--capture=".length) || join(app.getPath("home"), "axiom-desktop-captures");
}

function delay(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

/**
 * macOS gets a minimal application menu: it is where "About AstreaAI" lives, and
 * without an Edit menu the system text-editing shortcuts don't reach the
 * renderer. Windows/Linux keep no menu — the window hides its menu bar anyway.
 */
function installApplicationMenu(): void {
  if (process.platform !== "darwin") {
    Menu.setApplicationMenu(null);
    return;
  }
  app.setAboutPanelOptions({
    applicationName: APP_NAME,
    applicationVersion: app.getVersion(),
    version: "",
    copyright: COPYRIGHT,
    iconPath: join(__dirname, "../../resources/icon-mac.png"),
  });
  Menu.setApplicationMenu(Menu.buildFromTemplate([
    {
      label: APP_NAME,
      submenu: [
        { role: "about", label: `About ${APP_NAME}` },
        { label: "Install Command-Line Tool…", enabled: app.isPackaged, click: () => { void installMacCli(); } },
        { type: "separator" },
        { role: "hide", label: `Hide ${APP_NAME}` },
        { role: "hideOthers" },
        { role: "unhide" },
        { type: "separator" },
        { role: "quit", label: `Quit ${APP_NAME}` },
      ],
    },
    { role: "editMenu" },
    { role: "windowMenu" },
  ]));
}

let interfaceSizeController: InterfaceSizeController | undefined;
/** Created on first use, after the profile's userData path is final. */
function interfaceSize(): InterfaceSizeController {
  return interfaceSizeController ??= new InterfaceSizeController(app.getPath("userData"), PLATFORM_PREVIEW ?? process.platform);
}

function createWindow(): BrowserWindow {
  const iconPath = join(__dirname, "../../resources/icon.png");
  const icon = nativeImage.createFromPath(iconPath);
  if (!app.isPackaged && process.platform === "darwin") {
    // Packaged builds carry icon.icns; in dev the Dock would show Electron's.
    const dockIcon = nativeImage.createFromPath(join(__dirname, "../../resources/icon-mac.png"));
    if (!dockIcon.isEmpty()) app.dock?.setIcon(dockIcon);
  }

  const window = new BrowserWindow({
    width: WINDOW_WIDTH,
    height: WINDOW_HEIGHT,
    minWidth: interfaceSize().minimumSize.width,
    minHeight: interfaceSize().minimumSize.height,
    backgroundColor: nativeTheme.shouldUseDarkColors ? BACKGROUND_DARK : BACKGROUND,
    ...platformWindowChrome(process.platform),
    autoHideMenuBar: true,
    title: APP_NAME,
    show: false,
    icon: icon.isEmpty() ? undefined : icon,
    webPreferences: {
      preload: join(__dirname, "../preload/index.cjs"),
      contextIsolation: true,
      nodeIntegration: false,
      sandbox: true,
      // Sizes the first paint; the controller keeps later documents in step.
      zoomFactor: interfaceSize().zoomFactor,
      additionalArguments: [
        `--axiom-system-languages=${app.getPreferredSystemLanguages().join(",")}`,
        ...(PLATFORM_PREVIEW ? [`--axiom-platform-preview=${PLATFORM_PREVIEW}`] : []),
      ],
    },
  });

  window.setMenuBarVisibility(false);
  interfaceSize().attach(window);
  window.on("close", event => {
    if (shutdownStarted || allowedCloses.has(window)) { allowedCloses.delete(window); return; }
    event.preventDefault();
    if (factoryReset.isPending()) return;
    if (process.platform !== "darwin" && BrowserWindow.getAllWindows().length === 1) void localLifecycle.quit();
    else void localLifecycle.close(window);
  });
  installApplicationMenu();
  installPageContextMenu(window, app.getPath("downloads"), (items) => Menu.buildFromTemplate(items));
  if (PLATFORM_PREVIEW && process.platform === "darwin") window.setWindowButtonVisibility(false);

  window.on("ready-to-show", () => {
    if (!captureDirFromArgv(process.argv)) {
      window.show();
    }
  });

  window.webContents.setWindowOpenHandler((details) => {
    const target = new URL(details.url);
    if (target.protocol === "https:" || target.protocol === "http:") {
      void shell.openExternal(target.toString());
    }
    return { action: "deny" };
  });
  window.webContents.on("will-navigate", (event, url) => {
    if (url !== window.webContents.getURL()) event.preventDefault();
  });

  const emitMaximized = () => {
    sendToWindow(window, "window:maximized-changed", window.isMaximized());
  };
  window.on("maximize", emitMaximized);
  window.on("unmaximize", emitMaximized);

  const emitFullScreen = () => {
    sendToWindow(window, "window:fullscreen-changed", window.isFullScreen());
  };
  window.on("enter-full-screen", emitFullScreen);
  window.on("leave-full-screen", emitFullScreen);

  const emitActive = () => {
    sendToWindow(window, "window:active-changed", window.isFocused());
  };
  window.on("focus", emitActive);
  window.on("blur", emitActive);



  const development = developmentRendererUrl();
  if (development) {
    void window.loadURL(development);
  } else {
    void window.loadFile(join(__dirname, "../renderer/index.html"));
  }

  return window;
}

async function captureStates(window: BrowserWindow, outputDir: string): Promise<void> {
  await mkdir(outputDir, { recursive: true });
  window.setSize(WINDOW_WIDTH, WINDOW_HEIGHT);
  window.show();
  await window.webContents.executeJavaScript(
    `document.fonts?.ready ?? Promise.resolve()`,
  );
  // capturePage never includes OS-drawn window controls, so render the
  // fullscreen layout: no reserved insets, no dead notch in the shots. Sent
  // after fonts settle so the renderer's listener is guaranteed registered.
  window.webContents.send("window:fullscreen-changed", true);
  await delay(1800);

  const shots: Array<{ name: string; script?: string; wait: number; chrome?: boolean }> = [
    { name: "conversation", wait: 400 },
    { name: "welcome", script: `window.__axiomDemo?.showWelcome()`, wait: 1600 },
    { name: "models", script: `window.__axiomDemo?.openModelPicker()`, wait: 400 },
    { name: "signin", script: `window.__axiomDemo?.showSignIn()`, wait: 400 },
    { name: "proxy", script: `window.__axiomDemo?.showProxy()`, wait: 900 },
    { name: "folder", script: `window.__axiomDemo?.showFolder()`, wait: 700 },
    { name: "markdown", script: `window.__axiomDemo?.showThread("thread-markdown")`, wait: 900 },
    {
      name: "markdown-top",
      script: `[...document.querySelectorAll("div")].find((el) => getComputedStyle(el).overflowY === "auto" && el.scrollHeight > el.clientHeight)?.scrollTo(0, 0)`,
      wait: 500,
    },
    {
      name: "markdown-open",
      script: `document.querySelectorAll('.title-fade button[aria-expanded="false"]').forEach((el) => el.click())`,
      wait: 500,
    },
    { name: "errors", script: `window.__axiomDemo?.showThread("thread-states")`, wait: 900 },
    { name: "settings", script: `window.__axiomDemo?.showSettings(true)`, wait: 700 },
    // Windowed, inactive, sidebar collapsed: the traffic-light notch with its ghosts.
    { name: "collapsed", script: `window.__axiomDemo?.showSettings(false); window.__axiomDemo?.setSidebar(false)`, wait: 700, chrome: true },
  ];

  for (const theme of ["light", "dark"] as const) {
    await window.webContents.executeJavaScript(`window.__axiomDemo?.setTheme(${JSON.stringify(theme)})`);
    window.webContents.send("window:fullscreen-changed", true);
    window.webContents.send("window:active-changed", true);
    await window.webContents.executeJavaScript(`window.__axiomDemo?.showSettings(false); window.__axiomDemo?.setSidebar(true)`);
    await window.webContents.executeJavaScript(`window.__axiomDemo?.showThread()`);
    await delay(600);
    for (const shot of shots) {
      await window.webContents.executeJavaScript(`window.__axiomDemo?.showSignIn(false)`);
      if (shot.chrome) {
        window.webContents.send("window:fullscreen-changed", false);
        window.webContents.send("window:active-changed", false);
      }
      if (shot.script) {
        await window.webContents.executeJavaScript(shot.script);
      }
      await delay(shot.wait);
      const image = await window.capturePage();
      await writeFile(join(outputDir, `${theme}-${shot.name}.png`), image.toPNG());
    }
  }
}

if (primaryInstance) app.on("second-instance", () => {
  const window = BrowserWindow.getAllWindows()[0];
  if (!window) return;
  if (window.isMinimized()) window.restore();
  window.show();
  window.focus();
});

if (primaryInstance) void app.whenReady().then(async () => {
  // Install POSIX termination handlers after Chromium's BrowserMainLoop has
  // registered its own sigaction handlers; top-level registration gets
  // overwritten by Chromium and turns SIGTERM/SIGINT/SIGHUP into before-quit,
  // which would block waiting on a renderer killed by the same signal.
  installSignalShutdown(process, createSignalShutdown({
    onStart: () => { shutdownStarted = true; },
    stop: async () => {
      await localLifecycle.cancelPending();
      await Promise.allSettled([proxy.dispose(), sidecar.stop(), updates?.dispose()]);
    },
    exit: (code) => { app.exit(code); },
  }));
  const resetError = factoryResetError(process.argv);
  if (resetError !== null) {
    dialog.showErrorBox("Factory reset did not finish", `${resetError}\n\nSome data or saved credentials may remain. Resolve the problem and try again from Settings → Chats.`);
  }
  const metadata = app.isPackaged
    ? JSON.parse(await readFile(join(app.getAppPath(), "package.json"), "utf8")) as { axiomUpdateFormat?: unknown; axiomUpdateChannel?: string }
    : {};
  const firstLaunch = await claimFirstLaunchUpdate({
    enabled: app.isPackaged && process.platform === 'win32' && metadata.axiomUpdateChannel === 'stable',
    resources: process.resourcesPath, userData: app.getPath('userData'), executable: app.getPath('exe'),
  });
  const autoUpdate = readAutoUpdate(app.getPath('userData'));
  updates = new UpdateService(updateIdentity({ version: app.getVersion(), platform: process.platform,
    arch: process.arch, packaged: app.isPackaged && metadata.axiomUpdateChannel === 'stable', packageFormat: metadata.axiomUpdateFormat, appImage: process.env.APPIMAGE }), {
    run: nativeUpdates(resolveSidecar),
    parentPid: process.pid,
    jobExists: existsSync,
    saveAutoUpdate: (enabled) => writeAutoUpdate(app.getPath('userData'), enabled),
    prepareRestart: prepareUpdateRestart,
    canRestart: () => !localLifecycle.busy && !factoryReset.isPending() && !Object.values(sidecar.state().sessions).some(session => session.running)
      && !['running', 'starting', 'stopping'].includes(proxy.snapshot().status),
    restart: async () => {
      await Promise.all([proxy.dispose(), sidecar.stop()]);
      // The updater already received renderer ACKs before stopping native.
      shutdownStarted = true;
      app.quit();
    },
    emit: (state) => {
      for (const window of BrowserWindow.getAllWindows()) sendToWindow(window, "updates:state-changed", state);
    },
  }, firstLaunch, autoUpdate);
  agentHandle("updates:state", () => updates!.snapshot());
  agentHandle("updates:ready", () => updates!.ready());
  agentHandle("updates:continue", () => updates!.continue());
  agentHandle("updates:check", () => updates!.check());
  agentHandle("updates:install", () => updates!.install());
  agentHandle("updates:cancel", () => updates!.cancel());
  agentHandle("updates:set-auto-update", (_event, enabled: unknown) => updates!.setAutoUpdate(enabled));
  installAgentIpc();
  ipcMain.on("window:minimize", (event) => {
    BrowserWindow.fromWebContents(event.sender)?.minimize();
  });
  ipcMain.on("window:maximize", (event) => {
    const window = BrowserWindow.fromWebContents(event.sender);
    if (!window) return;
    if (window.isMaximized()) window.unmaximize();
    else window.maximize();
  });
  ipcMain.on("window:close", (event) => {
    BrowserWindow.fromWebContents(event.sender)?.close();
  });
  ipcMain.handle("window:isMaximized", (event) => {
    return BrowserWindow.fromWebContents(event.sender)?.isMaximized() ?? false;
  });
  ipcMain.handle("window:isFullScreen", (event) => {
    return BrowserWindow.fromWebContents(event.sender)?.isFullScreen() ?? false;
  });
  ipcMain.handle("window:isFocused", (event) => {
    return BrowserWindow.fromWebContents(event.sender)?.isFocused() ?? true;
  });
  ipcMain.handle("interface-size:get", () => interfaceSize().state);
  ipcMain.handle("interface-size:set", (_event, size: unknown) => interfaceSize().set(size));
  ipcMain.on("window:set-theme", (event, preference: unknown, resolved: unknown) => {
    if (preference === "light" || preference === "dark" || preference === "system") {
      nativeTheme.themeSource = preference;
    }
    const window = BrowserWindow.fromWebContents(event.sender);
    if (window && (resolved === "light" || resolved === "dark")) {
      window.setBackgroundColor(resolved === "dark" ? BACKGROUND_DARK : BACKGROUND);
    }
  });

  const window = createWindow();
  updates.start();
  void sidecar.start().catch((error: unknown) => {
    console.error("Could not start AstreaAI CLI sidecar", error);
  });
  const captureDir = captureDirFromArgv(process.argv);

  if (captureDir) {
    window.webContents.once("did-finish-load", () => {
      void captureStates(window, captureDir)
        .then(() => {
          console.log(`Wrote captures to ${captureDir}`);
          app.quit();
        })
        .catch((error: unknown) => {
          console.error(error);
          app.exit(1);
        });
    });
  }

  app.on("activate", () => {
    if (BrowserWindow.getAllWindows().length === 0) createWindow();
  });
});

app.on("window-all-closed", () => {
  if (process.platform !== "darwin") app.quit();
});

app.on("before-quit", (event) => {
  if (shutdownStarted) return;
  event.preventDefault();
  if (factoryReset.isPending()) return;
  void localLifecycle.quit();
});
