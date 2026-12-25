import type { PromptAttachment } from "@axiom/axiom-acp-client";
import { access, stat } from "node:fs/promises";
import { constants } from "node:fs";
import { resolve } from "node:path";
import { app, BrowserWindow, shell, type WebContents } from "electron";
import type {
  ComposerAssetVariant,
  ComposerGenerateRequest,
  ComposerRewriteRequest,
  DesktopMcpRequest,
  LocalPayloadRequest,
} from "@axiom/axiom-acp-client";
import {
  AxiomAcpClient,
  AcpError,
  DESKTOP_SIDECAR_INHERITED_ENV,
  type ClientState,
  type StateChange,
  type DesktopBootstrapResponse,
  type ConfigureDesktopAgentRequest,
  type ElicitationOutcome,
  type FeedbackSubmitRequest,
  type FeedbackSubmitResponse,
  type ListThreadsRequest,
  type LoginMethod,
  type PendingInteraction,
  type PermissionOutcome,
  type SetProfilePreferencesRequest,
  type ThreadSettingsRequest,
  type SteerTurnRequest,
  type UsageSummaryRequest,
} from "@axiom/axiom-acp-client";
import { RestartPolicy } from "./restart-policy";
import { actionableAcpError } from "./agent-errors";
import { resolveServiceOrigins, sidecarOrigins, trustedNativeAuthorizationUrl } from "./service-origins";
import { localProfile } from "./local-profile";
import { canSendToWindow } from "./process-shutdown";
import { AgentStateTransport } from "./agent-state-transport";
import type { AgentComposerAssetPacket } from "../shared/agent-state";
import type { FeedbackSubmitResult } from "../shared/feedback";

export type { FeedbackSubmitResult };

export const AGENT_STATE_CHANNEL = "agent:state-changed";
export const AGENT_INTERACTION_CHANNEL = "agent:interaction";

const rendererTransports = new WeakMap<WebContents, AgentStateTransport>();
function rendererTransport(contents: WebContents): AgentStateTransport {
  let transport = rendererTransports.get(contents);
  if (!transport) { transport = new AgentStateTransport(); rendererTransports.set(contents, transport); }
  return transport;
}

function broadcast(channel: string, value: unknown, change?: StateChange): void {
  for (const window of BrowserWindow.getAllWindows()) {
    if (!canSendToWindow(window)) continue;
    if (channel !== AGENT_STATE_CHANNEL) { window.webContents.send(channel, value); continue; }
    // Each window receives only what differs from the state it already holds.
    const packet = rendererTransport(window.webContents).encode(value as ClientState, change);
    if (packet.state || packet.patch) window.webContents.send(channel, packet);
  }
}

async function executable(path: string): Promise<boolean> {
  try {
    const metadata = await stat(path);
    if (!metadata.isFile()) return false;
    if (process.platform === "win32") return true;
    await access(path, constants.X_OK);
    return true;
  } catch {
    return false;
  }
}

export async function resolveSidecar(): Promise<string> {
  const binDir = resolve(process.resourcesPath, "bin");
  if (app.isPackaged) {
    const preferred = resolve(binDir, process.platform === "win32" ? "astrea.exe" : "astrea");
    if (await executable(preferred)) return preferred;
    const legacy = resolve(binDir, process.platform === "win32" ? "axiomcli.exe" : "axiomcli");
    if (await executable(legacy)) return legacy;
    throw new Error(`Packaged AstreaAI CLI sidecar is missing: ${preferred}`);
  }
  const override = process.env.AXIOMCLI_SIDECAR;
  const debugDir = resolve(app.getAppPath(), "../../target/debug");
  const preferredDev = resolve(debugDir, process.platform === "win32" ? "astrea.exe" : "astrea");
  const legacyDev = resolve(debugDir, process.platform === "win32" ? "axiomcli.exe" : "axiomcli");
  const development = override
    ? resolve(override)
    : (await executable(preferredDev)) ? preferredDev : legacyDev;
  if (!(await executable(development))) {
    throw new Error(`Build AstreaAI CLI before starting desktop: cargo build -p axiomcli (${development})`);
  }
  return development;
}

export class AgentSidecar {
  rendererState(contents: WebContents) {
    return rendererTransport(contents).snapshot(this.state());
  }
  rendererImage(contents: WebContents, context: string, id: string) {
    const client = this.requireClient();
    return rendererTransport(contents).readImage(context, id, request => client.readImage(request.threadId, request.callId, request.sha256));
  }
  rendererVideo(contents: WebContents, context: string, id: string) {
    const client = this.requireClient();
    return rendererTransport(contents).readVideo(context, id, request => client.readVideo(request.threadId, request.callId, request.sha256));
  }
  constructor(private readonly stateChanged: (state: ClientState) => void = () => {}) {}
  private client: AxiomAcpClient | null = null;
  private initializingClient: AxiomAcpClient | null = null;
  private lastState: ClientState = {
    connected: false,
    runtimeInstanceId: null,
    lastSequence: 0,
    sessions: {},
    catalog: [],
    collections: { revision: 0, collections: [] },
    preferences: null,
    account: null,
    billing: null,
    diagnostic: "",
    error: null,
  };
  private starting: Promise<void> | null = null;
  private shuttingDown = false;
  private bootstrap: DesktopBootstrapResponse | null = null;
  private readonly restartPolicy = new RestartPolicy();
  private readonly loginControllers = new Map<string, AbortController>();
  private readonly origins = resolveServiceOrigins({
    packaged: app.isPackaged,
    authUrl: process.env.AXIOM_AUTH_URL,
    apiUrl: process.env.AXIOM_BASE_URL,
  });

  start(): Promise<void> {
    if (this.shuttingDown) return Promise.reject(new Error("AstreaAI Desktop sidecar is shutting down"));
    if (this.starting) return this.starting;
    if (this.client && this.bootstrap) return Promise.resolve();

    const pending = this.startOnce();
    const tracked = pending.finally(() => {
      if (this.starting === tracked) this.starting = null;
    });
    this.starting = tracked;
    return tracked;
  }

  private async startOnce(): Promise<void> {
    let client: AxiomAcpClient | null = null;
    try {
      const command = await resolveSidecar();
      client = new AxiomAcpClient({
        command,
        args: ["acp", "--frontend", "desktop-chat"],
        cwd: app.getPath("home"),
        env: {
          ...sidecarOrigins(this.origins, !app.isPackaged && process.env.AXIOM_BASE_URL !== undefined),
          ...localProfile({ packaged: app.isPackaged, environment: process.env, home: app.getPath("home") }).sidecarEnv,
          AXIOM_STRICT_IMAGE_ROUTING: "1",
          ...(!app.isPackaged && process.platform === "darwin" ? { AXIOMCLI_USE_INSTALLED_IMAGE_RUNTIME: "1" } : {}),
        },
        inheritEnv: DESKTOP_SIDECAR_INHERITED_ENV,
        // API-key automation belongs to the standalone CLI, never the
        // sandboxed Desktop account surface.
        unsetEnv: ["AXIOM_API_KEY"],
      });
      this.initializingClient = client;
      client.on("state", (state: ClientState, change?: StateChange) => {
        const visibleState = this.client === client
          ? state
          : { ...state, connected: false };
        this.lastState = visibleState;
        this.stateChanged(visibleState);
        broadcast(AGENT_STATE_CHANNEL, visibleState, change);
      });
      client.on("listenerFailure", () => {
        console.warn("A Desktop notification listener failed. No event data was logged.");
      });
      client.on("interaction", (interaction: PendingInteraction) => {
        broadcast(AGENT_INTERACTION_CHANNEL, interaction);
      });
      client.process.once("exit", () => {
        const owned = this.client === client || this.initializingClient === client;
        if (this.client === client) {
          this.client = null;
          this.bootstrap = null;
        }
        if (this.initializingClient === client) this.initializingClient = null;
        if (owned) this.scheduleRestart();
      });
      await client.initialize(app.getVersion());
      const bootstrap = await client.bootstrapDesktop();
      await client.initializeDesktopState();
      if (this.shuttingDown || this.initializingClient !== client) {
        throw new Error("AstreaAI CLI exited before Desktop initialization completed");
      }
      this.initializingClient = null;
      this.client = client;
      this.bootstrap = bootstrap;
      const readyState = client.getState();
      this.lastState = readyState;
      this.stateChanged(readyState);
      broadcast(AGENT_STATE_CHANNEL, readyState);
      this.restartPolicy.markReady(() => !this.shuttingDown && this.client === client);
      this.refreshAccountInBackground(client);
    } catch (error) {
      const owned = client !== null && (this.client === client || this.initializingClient === client);
      if (client && this.client === client) this.client = null;
      if (client && this.initializingClient === client) this.initializingClient = null;
      this.bootstrap = null;
      if (client && owned) await client.close().catch(() => undefined);
      this.lastState = {
        ...this.lastState,
        connected: false,
        error: error instanceof Error ? error.message : String(error),
      };
      this.stateChanged(this.lastState);
      broadcast(AGENT_STATE_CHANNEL, this.lastState);
      this.scheduleRestart();
      throw error;
    }
  }

  private scheduleRestart(): void {
    if (this.shuttingDown) return;
    this.restartPolicy.scheduleRestart(() => {
      const pending = this.starting?.catch(() => undefined) ?? Promise.resolve();
      void pending
        .then(() => this.start())
        .catch(() => undefined);
    });
  }

  private refreshAccountInBackground(client: AxiomAcpClient): void {
    void client.accountStatus().catch((error: unknown) => {
      if (this.shuttingDown || this.client !== client) return;
      const detail = error instanceof Error ? error.message : String(error);
      client.state.setAccountUnavailable(`Could not refresh the AstreaAI account: ${detail}`);
    });
  }

  async stop(): Promise<void> {
    this.shuttingDown = true;
    this.restartPolicy.cancelAll();
    for (const controller of this.loginControllers.values()) controller.abort();
    this.loginControllers.clear();
    const clients = new Set(
      [this.client, this.initializingClient].filter((client): client is AxiomAcpClient => client !== null),
    );
    this.client = null;
    this.initializingClient = null;
    this.bootstrap = null;
    await Promise.all([...clients].map((client) => client.close().catch(() => undefined)));
    await this.starting?.catch(() => undefined);
  }

  state(): ClientState {
    return this.client?.getState() ?? structuredClone(this.lastState);
  }

  async desktopBootstrap(): Promise<DesktopBootstrapResponse> {
    await this.start();
    if (!this.client || !this.bootstrap) throw new Error("AstreaAI Desktop sidecar did not finish bootstrapping");
    // The initial bootstrap predates model changes and may belong to a
    // different account by the time a window reloads.
    return this.client.bootstrapDesktop();
  }

  newChat() {
    return this.requireClient().newChat();
  }

  newTemporaryChat() {
    return this.requireClient().newTemporaryChat();
  }

  loadChat(sessionId: string) {
    return this.requireClient().loadChat(sessionId);
  }

  localPayload(request: LocalPayloadRequest) { return this.requireClient().localPayload(request); }
  desktopMcp(request: DesktopMcpRequest) { return this.requireClient().desktopMcp(request); }
  configureDesktopAgent(request: ConfigureDesktopAgentRequest) { return this.requireClient().configureDesktopAgent(request); }

  getAttachments(threadId: string, userItemId: string) { return this.requireClient().getAttachments(threadId, userItemId); }
  regenerateImage(threadId: string, callId: string) { return this.requireClient().regenerateImage(threadId, callId); }
  continueSession(threadId: string, webEnabled: boolean, agentRevision: number, mcpRevision?: number) {
    return this.requireClient().continueSession(threadId, webEnabled, agentRevision, mcpRevision);
  }
  resolveImage(threadId: string, imageId: string) { return this.requireClient().resolveImage(threadId, imageId); }

  prompt(sessionId: string, text: string, clientItemId: string, webEnabled = false, agentRevision = 0, revision?: { userItemId: string; expectedRevision: number; replaceAttachments?: boolean }, attachments: PromptAttachment[] = [], mcpRevision?: number, excludePreviousAttachments = false) {
    return this.requireClient().prompt(sessionId, text, clientItemId, webEnabled, agentRevision, revision, attachments, mcpRevision, excludePreviousAttachments);
  }

  steer(request: SteerTurnRequest) { return this.requireClient().steer(request); }

  cancel(sessionId: string) {
    return this.requireClient().cancel(sessionId);
  }

  setConfig(sessionId: string, configId: string, value: string) {
    return this.requireClient().setConfig(sessionId, configId, value);
  }

  listThreads(request: ListThreadsRequest = {}) {
    return this.requireClient().listThreads(request);
  }

  async renameThread(threadId: string, title: string) {
    try {
      return await this.requireClient().renameThread(threadId, title);
    } catch (error) {
      throw actionableAcpError(error);
    }
  }

  async listModels() {
    try {
      return await this.requireClient().listModels();
    } catch (error) {
      throw actionableAcpError(error);
    }
  }

  setSettings(settings: ThreadSettingsRequest) {
    return this.requireClient().setSettings(settings);
  }

  setProfilePreferences(request: SetProfilePreferencesRequest) {
    return this.requireClient().setProfilePreferences(request).catch((error: unknown) => {
      throw actionableAcpError(error);
    });
  }

  accountStatus() {
    return this.requireClient().accountStatus();
  }

  billingStatus() {
    return this.requireClient().billingStatus().catch((error: unknown) => {
      throw actionableAcpError(error);
    });
  }

  cryptoOptions() {
    return this.requireClient().cryptoOptions().catch((error: unknown) => { throw actionableAcpError(error); });
  }

  creditBilling(action: import("@axiom/axiom-acp-client").CreditBillingAction) {
    return this.requireClient().creditBilling(action).catch((error: unknown) => { throw actionableAcpError(error); });
  }

  cryptoPayments() {
    return this.requireClient().cryptoPayments().catch((error: unknown) => { throw actionableAcpError(error); });
  }

  cryptoInvoiceAction(request: import("@axiom/axiom-acp-client").CryptoInvoiceActionRequest) {
    return this.requireClient().cryptoInvoiceAction(request).catch((error: unknown) => { throw actionableAcpError(error); });
  }

  createCryptoPayment(request: import("@axiom/axiom-acp-client").CreateCryptoPaymentRequest) {
    return this.requireClient().createCryptoPayment(request).catch((error: unknown) => { throw actionableAcpError(error); });
  }

  redeemGiftCode(code: string) {
    return this.requireClient().redeemGiftCode(code).catch((error: unknown) => {
      throw actionableAcpError(error);
    });
  }

  async submitFeedback(request: FeedbackSubmitRequest): Promise<FeedbackSubmitResult> {
    try {
      const response: FeedbackSubmitResponse = await this.requireClient().submitFeedback(request);
      return { ok: true, id: response.id, status: response.status };
    } catch (error: unknown) {
      if (error instanceof AcpError) {
        const data = error.data && typeof error.data === "object" ? error.data as Record<string, unknown> : null;
        const rawCode = typeof data?.code === "string" ? data.code : undefined;
        const retryAfterSeconds = typeof data?.retryAfterSeconds === "number" && Number.isFinite(data.retryAfterSeconds)
          ? Math.max(1, Math.ceil(data.retryAfterSeconds))
          : undefined;
        if (rawCode === "rate_limited") {
          return { ok: false, code: "rate_limited", message: error.message, retryAfterSeconds };
        }
        if (rawCode === "unauthenticated") {
          return { ok: false, code: "unauthenticated", message: error.message };
        }
        if (rawCode === "validation") {
          return { ok: false, code: "validation", message: error.message };
        }
        return { ok: false, code: "unavailable", message: error.message };
      }
      return {
        ok: false,
        code: "unavailable",
        message: error instanceof Error && error.message ? error.message : "Feedback service is temporarily unavailable.",
      };
    }
  }

  apiKeys() {
    return this.requireClient().apiKeys().catch((error: unknown) => { throw actionableAcpError(error); });
  }

  createApiKey(name: string) {
    return this.requireClient().createApiKey(name).catch((error: unknown) => { throw actionableAcpError(error); });
  }

  revokeApiKey(id: string) {
    return this.requireClient().revokeApiKey(id).catch((error: unknown) => { throw actionableAcpError(error); });
  }

  usageSummary(request: UsageSummaryRequest = {}) {
    return this.requireClient().usageSummary(request).catch((error: unknown) => {
      throw actionableAcpError(error);
    });
  }

  async nativeLoginStart(methodHint?: LoginMethod) {
    const result = await this.requireClient().nativeLoginStart(methodHint).catch((error: unknown) => {
      throw actionableAcpError(error);
    });
    const authorizationUrl = trustedNativeAuthorizationUrl(
      result.login.authorizationUrl,
      this.origins.auth,
    );
    if (!result.login.browserOpened) await shell.openExternal(authorizationUrl);
    return { ...result, login: { ...result.login, browserOpened: true } };
  }

  async nativeLoginComplete(loginId: string) {
    const controller = new AbortController();
    this.loginControllers.set(loginId, controller);
    try {
      return await this.requireClient().nativeLoginComplete(loginId, controller.signal);
    } catch (error) {
      throw actionableAcpError(error);
    } finally {
      this.loginControllers.delete(loginId);
    }
  }

  nativeLoginCancel(loginId: string) {
    this.loginControllers.get(loginId)?.abort();
    return this.requireClient().nativeLoginCancel(loginId);
  }

  async openAccountPortal(section?: "subscriptions" | "plans"): Promise<void> {
    if (section === "plans") {
      const plans = new URL("/plans", this.origins.auth);
      plans.searchParams.set("from", "desktop");
      await shell.openExternal(plans.toString());
      return;
    }
    const account = new URL("/account", this.origins.auth);
    if (section) account.searchParams.set("section", section);
    await shell.openExternal(account.toString());
  }

  async fetchAnnouncements(): Promise<unknown> {
    try {
      const url = new URL("/api/v1/announcements", this.origins.api);
      const response = await fetch(url, {
        cache: "no-store",
        redirect: "error",
        referrerPolicy: "no-referrer",
        signal: AbortSignal.timeout(5_000),
      });
      if (!response.ok) return null;
      const body = await response.text();
      if (body.length > 64 * 1024) return null;
      return JSON.parse(body) as unknown;
    } catch {
      return null;
    }
  }

  logout() {
    return this.requireClient().logout();
  }

  prewarmSecurity(modelId: string, refresh = false) {
    return this.requireClient().prewarmSecurity(modelId, refresh ? { refresh: true } : undefined);
  }

  ensureSecurity(sessionId: string) {
    return this.requireClient().ensureSecurity(sessionId);
  }

  verifySecurity(sessionId: string, acceptOutdatedTee = false, modelId?: string) {
    return this.requireClient().verifySecurity(sessionId, acceptOutdatedTee, modelId);
  }

  compact(sessionId: string, focus?: string) {
    return this.requireClient().compact(sessionId, focus);
  }

  async deletePreview(sessionIds: string[]) {
    try {
      return await this.requireClient().deletePreview(sessionIds, { cancelActiveWork: true });
    } catch (error) {
      throw actionableAcpError(error);
    }
  }

  async deleteConfirm(confirmationToken: string, sessionIds: string[]) {
    try {
      return await this.requireClient().deleteConfirm(confirmationToken, sessionIds);
    } catch (error) {
      throw actionableAcpError(error);
    }
  }

  listCollections() {
    return this.requireClient().listCollections();
  }

  createCollection(name: string) {
    return this.requireClient().createCollection(name);
  }

  async renameCollection(collectionId: string, name: string) {
    try {
      return await this.requireClient().renameCollection(collectionId, name);
    } catch (error) {
      throw actionableAcpError(error);
    }
  }

  setCollectionCollapsed(collectionId: string, collapsed: boolean) {
    return this.requireClient().setCollectionCollapsed(collectionId, collapsed);
  }

  moveCollection(collectionId: string, position: number) {
    return this.requireClient().moveCollection(collectionId, position);
  }

  deleteCollection(collectionId: string) {
    return this.requireClient().deleteCollection(collectionId);
  }

  assignThreadCollection(threadId: string, collectionId: string | null) {
    return this.requireClient().assignThreadCollection(threadId, collectionId);
  }

  resolvePermission(interactionId: string, outcome: PermissionOutcome): void {
    this.requireClient().resolvePermission(interactionId, outcome);
  }

  resolveElicitation(interactionId: string, outcome: ElicitationOutcome): void {
    this.requireClient().resolveElicitation(interactionId, outcome);
  }

  composerCapabilities() {
    return this.requireClient().composerCapabilities();
  }

  listComposerHistory(options?: { limit?: number; cursor?: string }) {
    return this.requireClient().listComposerHistory(options);
  }

  async readComposerAsset(
    itemId: string,
    sha256: string,
    variant?: ComposerAssetVariant,
  ): Promise<AgentComposerAssetPacket> {
    const result = await this.requireClient().readComposerAsset(itemId, sha256, variant);
    const decoded = Buffer.from(result.data, "base64");
    return {
      bytes: Uint8Array.from(decoded).buffer,
      mimeType: result.mimeType,
      width: result.width,
      height: result.height,
      frames: result.frames ?? null,
      fps: result.fps ?? null,
      sha256: result.sha256,
      variant: result.variant ?? null,
    };
  }

  deleteComposerItem(itemId: string) {
    return this.requireClient().deleteComposerItem(itemId);
  }

  async rewriteComposerPrompt(contents: WebContents, request: ComposerRewriteRequest) {
    try {
      return await this.requireClient().rewriteComposerPrompt(request, (text) => {
        if (!contents.isDestroyed()) {
          contents.send("agent:composer-rewrite-delta", { requestId: request.requestId, text });
        }
      });
    } catch (error) {
      throw actionableAcpError(error);
    }
  }

  async generateComposerMedia(contents: WebContents, request: ComposerGenerateRequest) {
    try {
      return await this.requireClient().generateComposerMedia(request, (progress) => {
        if (!contents.isDestroyed()) {
          contents.send("agent:composer-generate-progress", progress);
        }
      });
    } catch (error) {
      throw actionableAcpError(error);
    }
  }

  cancelComposerRequest(requestId: string) {
    return this.requireClient().cancelComposerRequest(requestId);
  }

  private requireClient(): AxiomAcpClient {
    if (!this.client || !this.bootstrap) throw new Error("AstreaAI CLI sidecar is not ready");
    return this.client;
  }
}
