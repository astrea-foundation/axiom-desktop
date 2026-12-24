import { isTemporaryThread } from "@axiom/chat-core/temporaryChat";
import { NotificationEmitter } from "./notifications.js";
import { validateCreditBalances } from "@axiom/chat-core/creditBalances";
import type {
  AccountStatusResponse,
  LocalPayloadRequest,
  LocalPayloadResponse,
  PromptAttachment,
  GetAttachmentsResponse,
  AssignThreadCollectionResponse,
  BillingStatusResponse,
  CryptoOptionsResponse,
  CryptoPaymentResponse,
  CryptoPaymentsResponse,
  CreateCryptoPaymentRequest,
  CryptoInvoiceActionRequest,
  GiftCodeRedeemResponse,
  UsageSummaryResponse,
  UsageSummaryRequest,
  ApiKeyListResponse,
  ApiKeyCreatedResponse,
  ApiKeyRevokeResponse,
  CollectionStateResponse,
  CompactResponse,
  ComposerAssetVariant,
  ComposerCancelResponse,
  ComposerCapabilitiesResponse,
  ComposerGenerateProgressNotification,
  ComposerGenerateRequest,
  ComposerGenerateResponse,
  ComposerRewriteDeltaNotification,
  ComposerRewriteRequest,
  ComposerRewriteResponse,
  DeleteComposerItemResponse,
  DeleteConfirmResponse,
  DeletePreviewResponse,
  DesktopBootstrapResponse,
  ConfigureDesktopAgentRequest,
  DesktopMcpRequest,
  DesktopMcpResponse,
  ConfigureDesktopAgentResponse,
  EventNotification,
  FeedbackSubmitRequest,
  FeedbackSubmitResponse,
  GetThreadTimelineResponse,
  ListComposerHistoryResponse,
  ReadComposerAssetResponse,
  ReadImageResponse,
  ReadVideoResponse,
  ResolveImageResponse,
  ListModelsResponse,
  ListThreadsRequest,
  ListThreadsResponse,
  LoginMethod,
  NativeLoginStartResponse,
  ProfilePreferencesResponse,
  RenameThreadResponse,
  SetProfilePreferencesRequest,
  SteerTurnRequest,
  SteerTurnResponse,
  VerifySecurityResponse,
} from "./generated/protocol.js";
import { validatePrompt } from "./attachments.js";
import { AcpError, ProtocolError } from "./errors.js";
import { AcpProcess, type IncomingRequest, type SidecarProcessOptions } from "./process.js";
import { AxiomStateStore, type ClientState, type StateChange } from "./state.js";
import { publicSecurityEvidence } from "./security-evidence.js";
import type {
  ElicitationOutcome,
  InitializeResult,
  PendingInteraction,
  PermissionOutcome,
  PromptResult,
  RpcNotification,
  SessionConfigOption,
  SessionStartResult,
} from "./types.js";

const EXTENSION_CAPABILITIES = {
  protocolVersion: "0.2",
  features: {
    threadCatalog: 1,
    timeline: 2,
    modelCatalog: 1,
    profilePreferences: 1,
    collections: 1,
    desktopChat: 2,
    desktopAgent: 1,
    desktopMcp: 3,
    localPayload: 2,
    account: 2,
    billing: 9,
    usage: 1,
    securityEvidence: 4,
    webConsent: 1,
    imageGeneration: 4,
    imageResources: 2,
    videoResources: 1,
    steering: 1,
    messageRevision: 2,
    attachments: 2,
    excludePreviousAttachments: 1,
    compaction: 1,
    activity: 2,
    commandInvocation: 1,
    sessionContinuation: 1,
    composer: 1,
    feedback: 1,
  },
} as const;

export const AXIOM_ACP_CLIENT_VERSION = "0.2.0";

type ExtensionFeature = keyof typeof EXTENSION_CAPABILITIES.features;

// Adding a new optional extension feature must not make a newer Desktop
// unable to talk to an otherwise usable older sidecar. Keep this list limited
// to features required for the core desktop and its security indicator.
const REQUIRED_DESKTOP_FEATURES: readonly ExtensionFeature[] = [
  "desktopChat",
  "threadCatalog",
  "timeline",
  "modelCatalog",
  "profilePreferences",
  "collections",
  "account",
  "billing",
  "securityEvidence",
  // Older sidecars exposed web tools unconditionally and cannot honor off.
  "webConsent",
];

function compatibleExtensionFamily(version: string | undefined): boolean {
  return version?.split(".", 1)[0] === EXTENSION_CAPABILITIES.protocolVersion.split(".", 1)[0];
}

export function validateDesktopExtension(meta: {
  protocolVersion?: string;
  features?: Record<string, number>;
} | undefined): void {
  if (!compatibleExtensionFamily(meta?.protocolVersion)) {
    throw new ProtocolError("AstreaAI CLI does not support the required AstreaAI Desktop extension");
  }
  for (const feature of REQUIRED_DESKTOP_FEATURES) {
    const requiredVersion = feature === "billing" ? 4 : feature === "desktopChat" ? 1 : EXTENSION_CAPABILITIES.features[feature];
    if ((meta?.features?.[feature] ?? 0) < requiredVersion) {
      throw new ProtocolError(`AstreaAI CLI does not support required desktop feature ${feature}@${requiredVersion}`);
    }
  }
}

const TIMELINE_PAGE_SIZE = 250;
const TIMELINE_RESTART_LIMIT = 3;
const DELETE_DRAIN_TIMEOUT_MS = 10_000;
const UNKNOWN_SESSION = -32014;

export interface ThreadSettingsRequest {
  threadId: string;
  model?: string;
  thinkingLevel?: string;
}

export interface ThreadSettingsResult extends ProfilePreferencesResponse {
  threadId: string;
  settings: {
    model: string;
    thinkingLevel: string;
    permissionProfile: string;
  };
  configOptions: SessionConfigOption[];
}

type InteractionResolver = {
  interaction: PendingInteraction;
  respond: (result: unknown) => void;
  reject: (code: number, message: string) => void;
};

export class AxiomAcpClient extends NotificationEmitter {
  readonly process: AcpProcess;
  readonly state = new AxiomStateStore();
  private readonly interactions = new Map<string, InteractionResolver>();
  private readonly background = new Set<Promise<void>>();
  private readonly refreshingThreads = new Map<string, Promise<GetThreadTimelineResponse>>();
  private billingRefresh: { context: number; promise: Promise<BillingStatusResponse> } | null = null;
  private readonly securityWarmups = new Map<string, {
    context: number; promise: Promise<VerifySecurityResponse>; pending: boolean; validUntil: number; retryAt: number; failures: number;
  }>();
  private readonly securityVerifications = new Map<string, { context: object; promise: Promise<VerifySecurityResponse> }>();
  private readonly pendingPrompts = new Set<{ threadId: string; cancelled: boolean; cancelWait?: () => void }>();
  private readonly pendingImageRequests = new Map<string, AbortController>();
  private fullResync: Promise<void> | null = null;
  private fullResyncRequired = false;
  private initialized = false;
  private supportsMessageRevision = false;
  private supportsRevisionAttachments = false;
  private supportsTemporaryChat = false;
  private supportsCommandInvocation = false;
  private supportsSessionContinuation = false;
  private supportsMcp = false;
  private supportsLocalPayload = false;
  private supportsLegacyPayloadImport = false;
  private supportsImageGeneration = false;
  private supportsImageRegeneration = false;
  private supportsImageResources = false;
  private supportsImageResolution = false;
  private supportsVideoResources = false;
  private supportsComposer = false;
  private supportsFeedback = false;
  private readonly composerRewriteListeners = new Map<string, (text: string) => void>();
  private readonly composerProgressListeners = new Map<string, (progress: ComposerGenerateProgressNotification) => void>();
  private supportsCryptoInvoices = false;
  private supportsCreditBilling = false;
  private supportsBillingReportOptions = false;
  private supportsBalancePlans = false;
  private supportsAttachments = false;
  private supportsExclusion = false;
  private desktopBootstrap: DesktopBootstrapResponse | null = null;
  private closing = false;
  private accountingTimer: ReturnType<typeof setTimeout> | null = null;
  private readonly accountingRecoveryAttempts = new Map<string, number>();

  constructor(options: SidecarProcessOptions) {
    super();
    this.process = new AcpProcess(options);
    this.process.on("listenerFailure", (failure: ProtocolError) => this.publish("listenerFailure", failure));
    this.process.on("notification", (notification: RpcNotification) => this.onNotification(notification));
    this.process.on("request", (request: IncomingRequest) => this.onRequest(request));
    this.process.on("diagnostic", (diagnostic: string) => this.state.setDiagnostic(diagnostic));
    this.process.on("exit", (error: Error) => this.state.setConnected(false, error.message));
    // `state` is a shared immutable view; `change` names the sessions that may
    // differ from the previous emission so transports can skip the rest.
    this.state.on("change", (state: ClientState, change: StateChange) => { if (!state.connected) this.securityWarmups.clear(); this.publish("state", state, change); this.scheduleAccountingRecovery(state); });
  }

  private scheduleAccountingRecovery(state: ClientState): void {
    if (this.closing || this.accountingTimer || !state.connected) return;
    const context = this.state.accountContextToken();
    const requestKey = (id: string) => context + ":" + id;
    const unresolved = new Set(Object.values(state.sessions).flatMap((session) =>
      session.requestUsage?.filter((request) => !request.settled).map((request) => requestKey(request.requestId)) ?? []));
    for (const key of this.accountingRecoveryAttempts.keys()) {
      if (!unresolved.has(key)) this.accountingRecoveryAttempts.delete(key);
    }
    const pending = Object.values(state.sessions).map((session) => ({
      threadId: session.sessionId,
      requests: session.requestUsage?.filter((request) => !request.settled && request.state !== "running"
        && (this.accountingRecoveryAttempts.get(requestKey(request.requestId)) ?? 0) < 80) ?? [],
    })).filter((session) => session.requests.length);
    if (!pending.length) return;
    this.accountingTimer = setTimeout(() => {
      this.accountingTimer = null;
      if (this.closing) return;
      if (this.state.accountContextToken() !== context) { this.scheduleAccountingRecovery(this.state.snapshot()); return; }
      for (const session of pending) {
        for (const request of session.requests) {
          const key = requestKey(request.requestId);
          this.accountingRecoveryAttempts.set(key, (this.accountingRecoveryAttempts.get(key) ?? 0) + 1);
        }
        // Metadata-only reconciliation. Never retry the inference POST, steal
        // focus, show a modal or promote a lost receipt to verified.
        this.runBackground(this.refreshThread(session.threadId).catch(() => undefined)
          .finally(() => this.scheduleAccountingRecovery(this.state.snapshot())));
      }
    }, 15_000);
    this.accountingTimer.unref();
  }

  async initialize(expectedProductVersion?: string): Promise<InitializeResult> {
    const result = await this.process.request<InitializeResult>("initialize", {
      protocolVersion: 1,
      clientCapabilities: {
        elicitation: { form: {} },
        _meta: { axiom: EXTENSION_CAPABILITIES },
      },
      clientInfo: {
        name: "axiom-desktop",
        version: AXIOM_ACP_CLIENT_VERSION,
        title: "AstreaAI Desktop",
      },
    }, 0);
    if (expectedProductVersion !== undefined && result.agentInfo?.version !== expectedProductVersion) {
      throw new ProtocolError(`AstreaAI Desktop ${expectedProductVersion} requires AstreaAI CLI ${expectedProductVersion}; received ${result.agentInfo?.version ?? 'no version'}. Quit AstreaAI and all AstreaAI CLI sessions, then reinstall the matching release (or rebuild the development sidecar).`);
    }
    if (result.protocolVersion !== 1) throw new ProtocolError("AstreaAI CLI selected an unsupported ACP version");
    const meta = result.agentCapabilities._meta?.axiom as {
      protocolVersion?: string;
      features?: Record<string, number>;
      runtimeInstanceId?: unknown;
    } | undefined;
    validateDesktopExtension(meta);
    // The first account/billing/preferences event can arrive only after the
    // user starts a chat. Publish the handshake identity first so that event
    // cannot masquerade as a restart and invalidate an in-flight submission.
    this.state.initializeRuntime(meta?.runtimeInstanceId);
    this.supportsTemporaryChat = (meta?.features?.desktopChat ?? 0) >= 2;
    this.supportsCommandInvocation = (meta?.features?.commandInvocation ?? 0) >= 1;
    this.supportsSessionContinuation = (meta?.features?.sessionContinuation ?? 0) >= 1;
    this.supportsMessageRevision = (meta?.features?.messageRevision ?? 0) >= 1;
    this.supportsRevisionAttachments = (meta?.features?.messageRevision ?? 0) >= 2;
    this.supportsMcp = (meta?.features?.desktopMcp ?? 0) >= 1;
    this.supportsLocalPayload = (meta?.features?.localPayload ?? 0) >= 1;
    this.supportsLegacyPayloadImport = (meta?.features?.localPayload ?? 0) >= 2;
    this.supportsImageGeneration = (meta?.features?.imageGeneration ?? 0) >= 3;
    this.supportsImageRegeneration = (meta?.features?.imageGeneration ?? 0) >= 4;
    this.supportsImageResources = (meta?.features?.imageResources ?? 0) >= 1;
    this.supportsImageResolution = (meta?.features?.imageResources ?? 0) >= 2;
    this.supportsVideoResources = (meta?.features?.videoResources ?? 0) >= 1;
    this.supportsComposer = (meta?.features?.composer ?? 0) >= 1;
    this.supportsFeedback = (meta?.features?.feedback ?? 0) >= 1;
    this.state.setImageGenerationAvailable(this.supportsImageGeneration);
    this.supportsCryptoInvoices = (meta?.features?.billing ?? 0) >= 5;
    this.supportsCreditBilling = (meta?.features?.billing ?? 0) >= 7;
    this.supportsBillingReportOptions = (meta?.features?.billing ?? 0) >= 8;
    this.supportsBalancePlans = (meta?.features?.billing ?? 0) >= 9;
    this.supportsExclusion = (meta?.features?.excludePreviousAttachments ?? 0) >= 1;
    this.supportsAttachments = (meta?.features?.attachments ?? 0) >= 2;
    this.initialized = true;
    this.state.setConnected(true);
    return result;
  }

  getState(): ClientState {
    return this.state.snapshot();
  }

  async bootstrapDesktop(): Promise<DesktopBootstrapResponse> {
    this.assertInitialized();
    const accountContext = this.state.accountContextToken();
    const result = await this.process.request<DesktopBootstrapResponse>("_axiom/desktop/bootstrap", {});
    this.assertAccountContext(accountContext);
    if (
      result.frontend !== "desktop-chat"
      || result.permissionProfile !== "web"
      || (result.chatCwd != null && (typeof result.chatCwd !== "string" || result.chatCwd.length === 0))
      || !result.newThreadSettings
      || !["provider_default", "enabled", "disabled", "minimal", "low", "medium", "high", "xhigh"].includes(result.newThreadSettings.thinkingLevel)
    ) {
      throw new ProtocolError("AstreaAI CLI returned an invalid desktop chat bootstrap contract");
    }
    this.desktopBootstrap = result;
    this.state.setPreferences(result.newThreadSettings);
    return result;
  }

  async initializeDesktopState(): Promise<void> {
    if (!this.desktopBootstrap?.chatCwd) return;
    const initialization: Promise<unknown>[] = [
      this.listThreads(),
      this.listCollections(),
      this.getProfilePreferences(),
    ];
    if (this.state.snapshot().account?.state === "valid") {
      // Billing is remote, optional presentation state. An outage must not
      // turn a successfully stored native session into a failed sign-in or
      // prevent account-scoped local history from opening. Explicit billing
      // requests still reject and the balance remains unknown until loaded.
      this.runBackground(this.billingStatus());
    }
    await Promise.all(initialization);
  }

  async newChat(): Promise<SessionStartResult> {
    return this.newSession(this.requireDesktopChatCwd());
  }

  async newTemporaryChat(): Promise<SessionStartResult> {
    if (!this.supportsTemporaryChat) throw new ProtocolError("Update the native app to use temporary chats.");
    const cwd = this.requireDesktopChatCwd();
    const accountContext = this.state.accountContextToken();
    const result = await this.process.request<SessionStartResult>("session/new", {
      cwd, mcpServers: [], _meta: { axiom: { temporary: true } },
    });
    if (!isTemporaryThread(result.sessionId)) throw new ProtocolError("The native app could not confirm temporary storage.");
    return this.finishSessionStart(result.sessionId, cwd, result, accountContext);
  }

  async loadChat(threadId: string): Promise<SessionStartResult> {
    this.requireDesktopChatCwd();
    const accountContext = this.state.accountContextToken();
    // The native load handler accepts only the thread's saved directory, so the
    // catalog entry is a safe first choice: a stale one is rejected before any
    // session exists, and the saved workspace is then read once and retried.
    const listed = this.state.snapshot().catalog.find((thread) => thread.threadId === threadId)?.cwd;
    if (!listed) return this.loadSession(threadId, await this.savedWorkspace(threadId, accountContext));
    let loaded: SessionStartResult;
    try {
      loaded = await this.requestSessionLoad(threadId, listed);
    } catch (error) {
      if (!(error instanceof AcpError)) throw error;
      this.assertAccountContext(accountContext);
      const saved = await this.savedWorkspace(threadId, accountContext);
      if (saved === listed) throw error;
      return this.loadSession(threadId, saved);
    }
    return this.finishSessionStart(threadId, listed, loaded, accountContext);
  }

  /** Read the persisted workspace without presenting an unloaded thread as ready. */
  private async savedWorkspace(threadId: string, accountContext: number): Promise<string> {
    const page = await this.process.request<GetThreadTimelineResponse>("_axiom/thread/timeline", { threadId, limit: 1 });
    this.assertAccountContext(accountContext);
    return page.thread.cwd;
  }

  async localPayload(request: LocalPayloadRequest): Promise<LocalPayloadResponse> {
    this.assertInitialized();
    if (!this.supportsLocalPayload) throw new ProtocolError("Restart AstreaAI with the updated native app to save encrypted drafts.");
    if (request.action.kind === "import_legacy" && !this.supportsLegacyPayloadImport) throw new ProtocolError("Restart AstreaAI with the updated native app to import legacy drafts safely. Your original local data was kept.");
    const state = this.state.snapshot();
    if (!state.connected || state.account?.state !== "valid" || state.account.account?.id !== request.accountId) {
      throw new ProtocolError("The account changed. Local data was not accessed.");
    }
    const context = this.state.accountContextToken();
    const result = await this.process.request<LocalPayloadResponse>("_axiom/desktop/local-payload", request);
    this.assertAccountContext(context);
    return result;
  }

  async desktopMcp(request: DesktopMcpRequest): Promise<DesktopMcpResponse> {
    this.assertInitialized();
    if (!this.supportsMcp) throw new ProtocolError("Restart AstreaAI with the updated native app to use MCP connections.");
    const accountContext = this.state.accountContextToken();
    const timeoutMs = request.action.kind === "connect" ? 0 : undefined;
    const result = await this.process.request<DesktopMcpResponse>("_axiom/desktop/mcp", request, timeoutMs);
    this.assertAccountContext(accountContext);
    if (request.action.kind === "list_tools" || request.action.kind === "get_prompt") {
      return result;
    }
    this.state.setDesktopMcp(result, request.threadId);
    if (request.action.kind !== "list") {
      await Promise.all(Object.keys(this.state.snapshot().sessions).filter((id) => id !== request.threadId && !isTemporaryThread(id)).map(async (threadId) => {
        const fresh = await this.process.request<DesktopMcpResponse>("_axiom/desktop/mcp", { threadId, action: { kind: "list" } });
        this.assertAccountContext(accountContext);
        this.state.setDesktopMcp(fresh, threadId);
      }));
    }
    return result;
  }

  async configureDesktopAgent(request: ConfigureDesktopAgentRequest): Promise<ConfigureDesktopAgentResponse> {
    const accountContext = this.state.accountContextToken();
    await this.waitForSecurityPreflight(request.threadId);
    this.assertAccountContext(accountContext);
    const result = await this.process.request<ConfigureDesktopAgentResponse>("_axiom/desktop/agent/configure", request);
    this.assertAccountContext(accountContext);
    this.state.setDesktopAgent(result);
    await this.refreshThread(request.threadId);
    return result;
  }

  async newSession(cwd: string): Promise<SessionStartResult> {
    this.assertInitialized();
    const accountContext = this.state.accountContextToken();
    const result = await this.process.request<SessionStartResult>("session/new", { cwd, mcpServers: [] });
    await this.finishSessionStart(result.sessionId, cwd, result, accountContext);
    return result;
  }

  async loadSession(threadId: string, cwd: string): Promise<SessionStartResult> {
    const accountContext = this.state.accountContextToken();
    return this.finishSessionStart(threadId, cwd, await this.requestSessionLoad(threadId, cwd), accountContext);
  }

  private requestSessionLoad(threadId: string, cwd: string): Promise<SessionStartResult> {
    this.assertInitialized();
    return this.process.request<SessionStartResult>("session/load", {
      sessionId: threadId, cwd, mcpServers: [],
      // Desktop atomically restores the authoritative timeline below. Replaying
      // every saved event first transfers all generated images a second time
      // and publishes a growing state snapshot for each historical event.
      ...(this.desktopBootstrap ? { _meta: { axiom: { skipHistoryReplay: true } } } : {}),
    });
  }

  /** Expose a session only after the native runtime has created or loaded it. */
  private async finishSessionStart(threadId: string, cwd: string, result: SessionStartResult, accountContext: number): Promise<SessionStartResult> {
    this.assertAccountContext(accountContext);
    this.state.addSession(threadId, cwd);
    if (result.modes) this.state.setModes(threadId, result.modes.currentModeId, result.modes.availableModes);
    if (result.configOptions) this.state.setConfig(threadId, result.configOptions);
    // The authoritative timeline and the thread's MCP selection are independent reads.
    await Promise.all([
      this.refreshThread(threadId),
      this.supportsMcp && !isTemporaryThread(threadId) ? this.desktopMcp({ threadId, action: { kind: "list" } }) : undefined,
    ]);
    return { ...result, sessionId: threadId };
  }

  /** Invoke a deliberately selected application control. Never route pasted prompt text here. */
  async invokeCommand(threadId: string, command: string): Promise<PromptResult> {
    if (!this.supportsCommandInvocation) throw new ProtocolError("Restart AstreaAI to enable explicit commands.");
    if (!command.trimStart().startsWith("/") || Buffer.byteLength(command, "utf8") > 4 * 1024 * 1024) {
      throw new ProtocolError("Expected an explicit slash command");
    }
    const accountContext = this.state.accountContextToken();
    const result = await this.process.request<PromptResult>("_axiom/session/command", { sessionId: threadId, command }, 0);
    this.assertAccountContext(accountContext);
    return result;
  }

  async prompt(threadId: string, text: string, clientItemId: string, webEnabled = false, agentRevision = this.state.snapshot().sessions[threadId]?.desktopAgent?.revision ?? 0, revision?: { userItemId: string; expectedRevision: number; replaceAttachments?: boolean }, attachments: PromptAttachment[] = [], mcpRevision?: number, excludePreviousAttachments = false): Promise<PromptResult> {
    if (!this.supportsCommandInvocation && text.trimStart().startsWith("/")) {
      throw new ProtocolError("Restart AstreaAI before sending literal text beginning with a slash.");
    }
    if (revision && (!this.supportsMessageRevision || !revision.userItemId || revision.userItemId.length > 512
      || !Number.isSafeInteger(revision.expectedRevision) || revision.expectedRevision < 0)) {
      throw new ProtocolError("Restart AstreaAI before editing or regenerating messages.");
    }
    if (revision?.replaceAttachments && !this.supportsRevisionAttachments) {
      throw new ProtocolError("Restart AstreaAI before changing attachments while editing a message.");
    }
    if (this.state.snapshot().sessions[threadId]?.running || [...this.pendingPrompts].some(item => item.threadId === threadId)) {
      throw new ProtocolError(revision ? "Stop the current reply first." : "Wait for the current response or stop it first.");
    }
    if (typeof webEnabled !== "boolean") throw new ProtocolError("webEnabled must be a boolean");
    if (!Number.isSafeInteger(agentRevision) || agentRevision < 0) throw new ProtocolError("invalid Agent settings revision");
    if (mcpRevision !== undefined && (!this.supportsMcp || !Number.isSafeInteger(mcpRevision) || mcpRevision < 0)) throw new ProtocolError("invalid or unsupported MCP settings revision");
    validatePrompt(text, attachments, Boolean(revision && !revision.replaceAttachments));
    if (excludePreviousAttachments && !this.supportsExclusion) throw new ProtocolError("Restart AstreaAI to skip earlier files. Nothing was sent.");
    if (attachments.length && !this.supportsAttachments) throw new ProtocolError("Restart AstreaAI to enable attachments. No message was sent.");
    if (!clientItemId || clientItemId.length > 512) throw new ProtocolError("invalid client item ID");
    const accountContext = this.state.accountContextToken();
    let cancelWait!: () => void;
    const stopped = new Promise<void>(resolve => { cancelWait = resolve; });
    const pending = { threadId, cancelled: false, cancelWait };
    this.pendingPrompts.add(pending);
    this.state.setRunning(threadId, true);
    let submitted = false;
    try {
      await Promise.race([this.waitForSecurityPreflight(threadId), stopped]);
      this.assertAccountContext(accountContext);
      if (pending.cancelled) return { stopReason: "cancelled" };
      submitted = true;
      const revisionMeta = revision
        ? {
            userItemId: revision.userItemId,
            expectedRevision: revision.expectedRevision,
            ...(revision.replaceAttachments ? { replaceAttachments: true } : {}),
          }
        : undefined;
      const result = await this.process.request<PromptResult>(
        "session/prompt",
        {
          sessionId: threadId,
          prompt: [{ type: "text", text }],
          _meta: { axiom: { clientItemId, webEnabled, agentRevision, ...(excludePreviousAttachments ? { excludePreviousAttachments: true } : {}), ...(mcpRevision !== undefined ? { mcpRevision } : {}), ...(revisionMeta ? { revision: revisionMeta } : {}), ...(attachments.length ? { attachments } : {}) } },
        },
        0,
      );
      this.assertAccountContext(accountContext);
      return result;
    } catch (error) {
      this.noteUnknownSession(threadId, error, accountContext);
      if (revision && error instanceof AcpError && typeof error.data === "string") throw new ProtocolError(error.data);
      throw error;
    } finally {
      this.pendingPrompts.delete(pending);
      if (this.state.accountContextToken() === accountContext) {
        this.state.setRunning(threadId, false);
        if (submitted) await this.refreshThread(threadId, true).catch(() => undefined);
      }
    }
  }

  /** Retry/Continue is a native control, never a synthetic user message. */
  async continueSession(threadId: string, webEnabled = false,
    agentRevision = this.state.snapshot().sessions[threadId]?.desktopAgent?.revision ?? 0,
    mcpRevision?: number): Promise<PromptResult> {
    if (!this.supportsSessionContinuation) throw new ProtocolError("Restart AstreaAI to continue replies without adding a message.");
    if (!threadId || threadId.length > 128 || !this.state.snapshot().sessions[threadId]) throw new ProtocolError("Invalid conversation");
    if (typeof webEnabled !== "boolean" || !Number.isSafeInteger(agentRevision) || agentRevision < 0
      || (mcpRevision !== undefined && (!this.supportsMcp || !Number.isSafeInteger(mcpRevision) || mcpRevision < 0))) {
      throw new ProtocolError("Invalid continuation settings");
    }
    if (this.state.snapshot().sessions[threadId]?.running || [...this.pendingPrompts].some(item => item.threadId === threadId)) {
      throw new ProtocolError("Wait for the current response or stop it first.");
    }
    const context = this.state.accountContextToken();
    let cancelWait!: () => void;
    const stopped = new Promise<void>(resolve => { cancelWait = resolve; });
    const pending = { threadId, cancelled: false, cancelWait };
    this.pendingPrompts.add(pending);
    this.state.setRunning(threadId, true);
    let submitted = false;
    try {
      await Promise.race([this.waitForSecurityPreflight(threadId), stopped]);
      this.assertAccountContext(context);
      if (pending.cancelled) return { stopReason: "cancelled" };
      submitted = true;
      const result = await this.process.request<PromptResult>("_axiom/session/continue", {
        sessionId: threadId, webEnabled, agentRevision, ...(mcpRevision !== undefined ? { mcpRevision } : {}),
      }, 0);
      this.assertAccountContext(context);
      return result;
    } catch (error) {
      this.noteUnknownSession(threadId, error, context);
      throw error;
    } finally {
      this.pendingPrompts.delete(pending);
      if (this.state.accountContextToken() === context) {
        this.state.setRunning(threadId, false);
        if (submitted) await this.refreshThread(threadId, true).catch(() => undefined);
      }
    }
  }

  async regenerateImage(threadId: string, callId: string): Promise<{ callId: string }> {
    if (!this.supportsImageRegeneration) throw new ProtocolError("Restart AstreaAI to regenerate individual images.");
    if (!callId || callId.length > 512 || !threadId || threadId.length > 128) throw new ProtocolError("Invalid image identity");
    if (this.state.snapshot().sessions[threadId]?.running) throw new ProtocolError("Wait for the current response or stop it first.");
    const context = this.state.accountContextToken();
    const cancellation = new AbortController();
    this.pendingImageRequests.set(threadId, cancellation);
    this.state.setRunning(threadId, true);
    try {
      const result = await this.process.request<{ callId: string }>("_axiom/image/regenerate", { threadId, callId }, 0, cancellation.signal);
      this.assertAccountContext(context);
      return result;
    } finally {
      if (this.pendingImageRequests.get(threadId) === cancellation) this.pendingImageRequests.delete(threadId);
      if (this.state.accountContextToken() === context) {
        this.state.setRunning(threadId, false);
        await this.refreshThread(threadId, true).catch(() => undefined);
      }
    }
  }

  async getAttachments(threadId: string, userItemId: string): Promise<GetAttachmentsResponse> {
    if (!this.supportsAttachments) throw new ProtocolError("Restart AstreaAI to view attachments.");
    const context = this.state.accountContextToken();
    const result = await this.process.request<GetAttachmentsResponse>("_axiom/thread/attachments", { threadId, userItemId });
    this.assertAccountContext(context);
    return result;
  }

  async readImage(threadId: string, callId: string, sha256: string): Promise<ReadImageResponse> {
    if (!this.supportsImageResources) throw new ProtocolError("Restart AstreaAI to load saved images.");
    const context = this.state.accountContextToken();
    const result = await this.process.request<ReadImageResponse>("_axiom/image/read", { threadId, callId, sha256 });
    this.assertAccountContext(context);
    if (result.sha256 !== sha256 || result.mimeType !== "image/png" || typeof result.data !== "string" || result.data.length > 28_000_000) {
      throw new ProtocolError("Saved image identity differs");
    }
    return result;
  }

  /** Resolve a conversation-local `img_…` ID to the exact image image tools see. */
  async resolveImage(threadId: string, imageId: string): Promise<ResolveImageResponse> {
    if (!this.supportsImageResolution) throw new ProtocolError("Restart AstreaAI to show conversation images.");
    if (!threadId || threadId.length > 128 || !/^img_[0-9a-f]{32}$/.test(imageId)) throw new ProtocolError("Invalid image identity");
    const context = this.state.accountContextToken();
    const result = await this.process.request<ResolveImageResponse>("_axiom/image/resolve", { threadId, imageId });
    this.assertAccountContext(context);
    if (result.imageId !== imageId || !/^image\/(?:png|jpeg|webp|gif)$/.test(result.mimeType)
      || typeof result.data !== "string" || result.data.length > 28_000_000
      || !["uploaded", "generated", "edited"].includes(result.origin) || typeof result.name !== "string") {
      throw new ProtocolError("Conversation image identity differs");
    }
    return result;
  }

  async readVideo(threadId: string, callId: string, sha256: string): Promise<ReadVideoResponse> {
    if (!this.supportsVideoResources) throw new ProtocolError("Restart AstreaAI to load saved videos.");
    const context = this.state.accountContextToken();
    const result = await this.process.request<ReadVideoResponse>("_axiom/video/read", { threadId, callId, sha256 });
    this.assertAccountContext(context);
    if (result.sha256 !== sha256 || result.mimeType !== "video/mp4" || typeof result.data !== "string" || result.data.length > 56_000_000) {
      throw new ProtocolError("Saved video identity differs");
    }
    return result;
  }

  async composerCapabilities(): Promise<ComposerCapabilitiesResponse> {
    if (!this.supportsComposer) {
      return { imageGeneration: false, imageAspectRatios: [], videoGeneration: false, videoAspectRatios: [] };
    }
    const context = this.state.accountContextToken();
    const result = await this.process.request<ComposerCapabilitiesResponse>("_axiom/composer/capabilities", {});
    this.assertAccountContext(context);
    return result;
  }

  async listComposerHistory(options?: { limit?: number; cursor?: string }): Promise<ListComposerHistoryResponse> {
    if (!this.supportsComposer) return { items: [], totalCount: 0 };
    const context = this.state.accountContextToken();
    const params: Record<string, unknown> = {};
    if (options?.limit !== undefined) params.limit = options.limit;
    if (options?.cursor !== undefined) params.cursor = options.cursor;
    const result = await this.process.request<ListComposerHistoryResponse>("_axiom/composer/history", params);
    this.assertAccountContext(context);
    return result;
  }

  async readComposerAsset(itemId: string, sha256: string, variant?: ComposerAssetVariant): Promise<ReadComposerAssetResponse> {
    if (!this.supportsComposer) throw new ProtocolError("Restart AstreaAI to load saved composer media.");
    const context = this.state.accountContextToken();
    const params: { itemId: string; sha256: string; variant?: ComposerAssetVariant } = { itemId, sha256 };
    if (variant) params.variant = variant;
    const result = await this.process.request<ReadComposerAssetResponse>("_axiom/composer/readAsset", params);
    this.assertAccountContext(context);
    if (result.sha256 !== sha256 || typeof result.data !== "string" || result.data.length > 56_000_000) {
      throw new ProtocolError("Saved composer asset identity differs");
    }
    return result;
  }

  async deleteComposerItem(itemId: string): Promise<DeleteComposerItemResponse> {
    if (!this.supportsComposer) return { deleted: false };
    const context = this.state.accountContextToken();
    const result = await this.process.request<DeleteComposerItemResponse>("_axiom/composer/delete", { itemId });
    this.assertAccountContext(context);
    return result;
  }

  async rewriteComposerPrompt(
    request: ComposerRewriteRequest,
    onDelta?: (text: string) => void,
  ): Promise<ComposerRewriteResponse> {
    if (!this.supportsComposer) throw new ProtocolError("Restart AstreaAI to rewrite prompts in composer mode.");
    const context = this.state.accountContextToken();
    if (onDelta) this.composerRewriteListeners.set(request.requestId, onDelta);
    try {
      const result = await this.process.request<ComposerRewriteResponse>("_axiom/composer/rewrite", request, 0);
      this.assertAccountContext(context);
      return result;
    } finally {
      this.composerRewriteListeners.delete(request.requestId);
    }
  }

  async generateComposerMedia(
    request: ComposerGenerateRequest,
    onProgress?: (progress: ComposerGenerateProgressNotification) => void,
  ): Promise<ComposerGenerateResponse> {
    if (!this.supportsComposer) throw new ProtocolError("Restart AstreaAI to generate media in composer mode.");
    const context = this.state.accountContextToken();
    if (onProgress) this.composerProgressListeners.set(request.requestId, onProgress);
    try {
      const result = await this.process.request<ComposerGenerateResponse>("_axiom/composer/generate", request, 0);
      this.assertAccountContext(context);
      return result;
    } finally {
      this.composerProgressListeners.delete(request.requestId);
    }
  }

  async cancelComposerRequest(requestId: string): Promise<ComposerCancelResponse> {
    if (!this.supportsComposer) return { cancelled: false };
    return this.process.request<ComposerCancelResponse>("_axiom/composer/cancel", { requestId });
  }

  async cancel(threadId: string): Promise<void> {
    this.pendingImageRequests.get(threadId)?.abort();
    // A prompt waiting for attestation must not start after Stop was sent.
    for (const pending of this.pendingPrompts) if (pending.threadId === threadId) {
      pending.cancelled = true;
      pending.cancelWait?.();
    }
    try {
      await this.process.notify("session/cancel", { sessionId: threadId });
    } finally {
      for (const [interactionId, pending] of this.interactions) {
        if (pending.interaction.sessionId !== threadId) continue;
        this.resolveInteraction(
          interactionId,
          pending.interaction.kind === "permission" ? { outcome: { outcome: "cancelled" } } : { action: "cancel" },
        );
      }
    }
  }

  async steer(request: SteerTurnRequest): Promise<SteerTurnResponse> {
    if (!request.text.trim() || new TextEncoder().encode(request.text).length > 64 * 1024
      || !request.clientItemId || request.clientItemId.length > 128 || !request.expectedTurnId
      || typeof request.webEnabled !== "boolean") throw new ProtocolError("invalid steering input");
    const context = this.state.accountContextToken();
    const result = await this.process.request<SteerTurnResponse>("_axiom/turn/steer", request, 0);
    this.assertAccountContext(context);
    return result;
  }

  async setMode(threadId: string, modeId: string): Promise<void> {
    await this.waitForSecurityPreflight(threadId);
    await this.process.request("session/set_mode", { sessionId: threadId, modeId });
  }

  async setConfig(threadId: string, configId: string, value: string): Promise<SessionConfigOption[]> {
    await this.waitForSecurityPreflight(threadId);
    const accountContext = this.state.accountContextToken();
    const result = await this.process.request<{ configOptions: SessionConfigOption[] }>("session/set_config_option", {
      sessionId: threadId,
      configId,
      value,
    });
    this.assertAccountContext(accountContext);
    this.state.setConfig(threadId, result.configOptions);
    return result.configOptions;
  }

  async setSettings(request: ThreadSettingsRequest): Promise<ThreadSettingsResult> {
    if (!request.model && !request.thinkingLevel) throw new ProtocolError("no settings were provided");
    let configOptions = request.model
      ? await this.setConfig(request.threadId, "model", request.model)
      : null;
    if (request.thinkingLevel) {
      const thinking = configOptions?.find((option) => option.id === "thinking");
      const requestedIsSupported = thinking?.options?.some(
        (option) => option.value === request.thinkingLevel,
      ) ?? false;
      if (!request.model || requestedIsSupported) {
        if (thinking?.currentValue !== request.thinkingLevel) {
          configOptions = await this.setConfig(request.threadId, "thinking", request.thinkingLevel);
        }
      }
    }
    await this.refreshThread(request.threadId);
    const preferences = await this.getProfilePreferences();
    const session = this.state.snapshot().sessions[request.threadId];
    if (!session?.settings?.model) {
      throw new ProtocolError("AstreaAI CLI returned no authoritative active-thread settings");
    }
    return {
      ...preferences,
      threadId: request.threadId,
      settings: session.settings,
      configOptions: configOptions ?? session.configOptions,
    };
  }

  async listThreads(request: ListThreadsRequest = {}): Promise<ListThreadsResponse> {
    const accountContext = this.state.accountContextToken();
    const threads = [] as ListThreadsResponse["threads"];
    let cursor = request.cursor ?? undefined;
    for (let pageIndex = 0; pageIndex < 10_000; pageIndex += 1) {
      const page = await this.process.request<ListThreadsResponse>("_axiom/thread/list", {
        ...request,
        cursor,
        limit: request.limit ?? 200,
      });
      this.assertAccountContext(accountContext);
      threads.push(...page.threads);
      cursor = page.nextCursor ?? undefined;
      if (cursor === undefined) {
        const result = { threads, nextCursor: undefined };
        this.state.setCatalog(threads);
        return result;
      }
    }
    throw new ProtocolError("thread catalog pagination exceeded its safety limit");
  }

  async renameThread(threadId: string, title: string): Promise<RenameThreadResponse> {
    const accountContext = this.state.accountContextToken();
    const result = await this.process.request<RenameThreadResponse>("_axiom/thread/rename", { threadId, title });
    this.assertAccountContext(accountContext);
    await this.listThreads();
    this.assertAccountContext(accountContext);
    this.state.applyThreadRename(result.thread);
    return result;
  }

  refreshThread(threadId: string, afterInFlight = false): Promise<GetThreadTimelineResponse> {
    const accountContext = this.state.accountContextToken();
    const refreshKey = `${accountContext}:${threadId}`;
    const existing = this.refreshingThreads.get(refreshKey);
    if (existing) {
      if (!afterInFlight) return existing;
      // A snapshot started during a turn can still report it as running after
      // its RPC has completed. Terminal cleanup needs a later native snapshot.
      return existing.catch(() => undefined).then(() => {
        this.assertAccountContext(accountContext);
        return this.refreshThread(threadId);
      });
    }
    const refresh = this.fetchTimeline(threadId, accountContext)
      .finally(() => this.refreshingThreads.delete(refreshKey));
    this.refreshingThreads.set(refreshKey, refresh);
    return refresh;
  }

  listModels(): Promise<ListModelsResponse> {
    return this.process.request("_axiom/models/list", {});
  }

  async getProfilePreferences(): Promise<ProfilePreferencesResponse> {
    const accountContext = this.state.accountContextToken();
    const result = await this.process.request<ProfilePreferencesResponse>("_axiom/profile/preferences", {});
    this.assertAccountContext(accountContext);
    this.state.setPreferences(result.preferences);
    return result;
  }

  async setProfilePreferences(request: SetProfilePreferencesRequest): Promise<ProfilePreferencesResponse> {
    const accountContext = this.state.accountContextToken();
    const result = await this.process.request<ProfilePreferencesResponse>("_axiom/profile/preferences/set", request);
    this.assertAccountContext(accountContext);
    this.state.setPreferences(result.preferences);
    return result;
  }

  async listCollections(): Promise<CollectionStateResponse> {
    const accountContext = this.state.accountContextToken();
    const result = await this.process.request<CollectionStateResponse>("_axiom/collection/list", {});
    this.assertAccountContext(accountContext);
    this.state.setCollections(result.state);
    return result;
  }

  createCollection(name: string): Promise<CollectionStateResponse> {
    return this.collectionRequest("_axiom/collection/create", { name });
  }

  renameCollection(collectionId: string, name: string): Promise<CollectionStateResponse> {
    return this.collectionRequest("_axiom/collection/rename", { collectionId, name });
  }

  setCollectionCollapsed(collectionId: string, collapsed: boolean): Promise<CollectionStateResponse> {
    return this.collectionRequest("_axiom/collection/set_collapsed", { collectionId, collapsed });
  }

  moveCollection(collectionId: string, position: number): Promise<CollectionStateResponse> {
    return this.collectionRequest("_axiom/collection/move", { collectionId, position });
  }

  deleteCollection(collectionId: string): Promise<CollectionStateResponse> {
    return this.collectionRequest("_axiom/collection/delete", { collectionId });
  }

  async assignThreadCollection(threadId: string, collectionId: string | null): Promise<AssignThreadCollectionResponse> {
    const accountContext = this.state.accountContextToken();
    const result = await this.process.request<AssignThreadCollectionResponse>("_axiom/collection/assign", {
      threadId,
      collectionId,
    });
    this.assertAccountContext(accountContext);
    this.state.setCollections(result.state);
    if (this.state.isLoaded(threadId)) await this.refreshThread(threadId);
    else this.state.advanceListedRevision(threadId, result.threadRevision, result.lastTimelineSequence);
    return result;
  }

  accountStatus(): Promise<AccountStatusResponse> {
    return this.accountRequest("_axiom/account/status", {}, 0);
  }

  nativeLoginStart(methodHint?: LoginMethod): Promise<NativeLoginStartResponse> {
    return this.process.request("_axiom/account/native_login_start", { methodHint });
  }

  nativeLoginComplete(loginId: string, signal?: AbortSignal): Promise<AccountStatusResponse> {
    if (!loginId || loginId.length > 512) throw new ProtocolError("invalid native login ID");
    return this.accountRequest("_axiom/account/native_login_complete", { loginId }, 0, signal);
  }

  nativeLoginCancel(loginId: string): Promise<AccountStatusResponse> {
    if (!loginId || loginId.length > 512) throw new ProtocolError("invalid native login ID");
    return this.accountRequest("_axiom/account/native_login_cancel", { loginId });
  }

  logout(): Promise<AccountStatusResponse> {
    return this.accountRequest("_axiom/account/logout", {});
  }

  async usageSummary(request: UsageSummaryRequest = {}): Promise<UsageSummaryResponse> {
    const accountContext = this.state.accountContextToken();
    const result = await this.process.request<UsageSummaryResponse>("_axiom/usage/summary", request);
    this.assertAccountContext(accountContext);
    if (result.summary.period !== (request.period ?? "all_time")) {
      throw new Error("Usage is unavailable for the selected period");
    }
    return result;
  }

  async apiKeys(): Promise<ApiKeyListResponse> {
    const context = this.state.accountContextToken();
    const result = await this.process.request<ApiKeyListResponse>("_axiom/account/api_keys", {});
    this.assertAccountContext(context);
    return result;
  }

  async createApiKey(name: string): Promise<ApiKeyCreatedResponse> {
    if (!name.trim() || [...name].length > 120 || /[\u0000-\u001f\u007f]/.test(name)) throw new ProtocolError("Invalid API key name");
    const context = this.state.accountContextToken();
    const result = await this.process.request<ApiKeyCreatedResponse>("_axiom/account/api_key_create", {name: name.normalize("NFC").trim()});
    this.assertAccountContext(context);
    return result;
  }

  async revokeApiKey(id: string): Promise<ApiKeyRevokeResponse> {
    if (!/^[A-Za-z0-9_-]{1,128}$/.test(id)) throw new ProtocolError("Invalid API key ID");
    const context = this.state.accountContextToken();
    const result = await this.process.request<ApiKeyRevokeResponse>("_axiom/account/api_key_revoke", {id});
    this.assertAccountContext(context);
    return result;
  }

  billingStatus(): Promise<BillingStatusResponse> {
    const accountContext = this.state.accountContextToken();
    if (this.billingRefresh?.context === accountContext) return this.billingRefresh.promise;
    // Startup, the account menu and the balance/deposit screens can all request
    // the same balance at once. Share only in-flight work for this exact account
    // generation; never cache a settled balance or join an old owner's request.
    const promise = this.process.request<BillingStatusResponse>("_axiom/billing/status", {}).then(async (result) => {
      this.assertAccountContext(accountContext);
      this.state.setBilling(result.status);
      if (this.supportsCreditBilling) {
        await this.creditBilling({kind: "summary"}).catch(() => undefined);
        this.assertAccountContext(accountContext);
      }
      return result;
    }).finally(() => {
      // An old account's completion must not detach a newer account's request.
      if (this.billingRefresh?.promise === promise) this.billingRefresh = null;
    });
    this.billingRefresh = { context: accountContext, promise };
    return promise;
  }

  async creditBilling(action: import("./generated/protocol.js").CreditBillingAction): Promise<import("./generated/protocol.js").CreditBillingResponse> {
    if (!this.supportsCreditBilling) throw new ProtocolError("Restart AstreaAI with the updated native app to manage subscriptions and credits.", "unsupported");
    const { validateCreditAction } = await import("./credit-billing.js");
    validateCreditAction(action);
    if (!this.supportsBalancePlans) {
      if (action.kind === "balance_plan_options") return {result: {kind: "balance_plan_options", value: null}};
      if (action.kind === "purchase_balance_plan" || action.kind === "set_balance_plan_renewal") throw new ProtocolError("Update AstreaAI to manage plans paid from balance.");
    }
    const context = this.state.accountContextToken();
    const compatibleAction = action.kind === "usage" && !this.supportsBillingReportOptions
      ? {kind: "usage", period: action.period, timezone: action.timezone}
      : action;
    const result = await this.process.request<import("./generated/protocol.js").CreditBillingResponse>("_axiom/billing/credits", {action: compatibleAction});
    this.assertAccountContext(context);
    if (result.result.kind === "summary") {
      const summary: unknown = result.result.value;
      if (summary === null) this.state.setCreditBalances(null);
      else {
        validateCreditBalances(summary);
        this.state.setCreditBalances(summary);
      }
    }
    return result;
  }

  async cryptoOptions(): Promise<CryptoOptionsResponse> {
    const context = this.state.accountContextToken();
    const result = await this.process.request<CryptoOptionsResponse>("_axiom/billing/crypto_options", this.supportsBillingReportOptions ? {includeMinimums: true} : {});
    this.assertAccountContext(context);
    return result;
  }

  async cryptoPayments(): Promise<CryptoPaymentsResponse> {
    const context = this.state.accountContextToken();
    const result = await this.process.request<CryptoPaymentsResponse>("_axiom/billing/crypto_payments", {});
    this.assertAccountContext(context);
    return result;
  }

  async createCryptoPayment(request: CreateCryptoPaymentRequest): Promise<CryptoPaymentResponse> {
    if (!/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(request.id)
      || !Number.isSafeInteger(request.amountMicrousd) || request.amountMicrousd < 5_000_000 || request.amountMicrousd > 1_000_000_000
      || request.amountMicrousd % 10_000 !== 0 || !/^[a-z0-9]{1,32}$/.test(request.payCurrency) || request.payCurrency === "zec") {
      throw new ProtocolError("Invalid payment request.");
    }
    const context = this.state.accountContextToken();
    const result = await this.process.request<CryptoPaymentResponse>("_axiom/billing/create_crypto_payment", request);
    this.assertAccountContext(context);
    return result;
  }

  async cryptoInvoiceAction(request: CryptoInvoiceActionRequest): Promise<CryptoPaymentResponse> {
    if (!this.supportsCryptoInvoices) throw new ProtocolError("Restart AstreaAI with the updated native app to manage invoices.");
    const uuid = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
    if (!uuid.test(request.invoiceId) || !["cancel","check","refresh"].includes(request.action)
      || (request.action === "refresh" ? !uuid.test(request.id ?? "") || !uuid.test(request.previousQuoteId ?? "")
        : Boolean(request.id || request.previousQuoteId))) throw new ProtocolError("Invalid invoice action.");
    const context = this.state.accountContextToken();
    const result = await this.process.request<CryptoPaymentResponse>("_axiom/billing/crypto_invoice_action", request);
    this.assertAccountContext(context);
    return result;
  }

  async redeemGiftCode(code: string): Promise<GiftCodeRedeemResponse> {
    if (typeof code !== "string" || !code.trim() || code.length > 64 || /[^\x20-\x7e]/.test(code)) {
      throw new ProtocolError("Enter a valid AstreaAI gift code.");
    }
    const accountContext = this.state.accountContextToken();
    const result = await this.process.request<GiftCodeRedeemResponse>("_axiom/billing/redeem_gift_code", {code});
    this.assertAccountContext(accountContext);
    this.state.setBilling(result.status);
    return result;
  }

  async submitFeedback(request: FeedbackSubmitRequest): Promise<FeedbackSubmitResponse> {
    if (!this.supportsFeedback) throw new ProtocolError("Restart AstreaAI with the updated native app to send feedback.");
    const description = typeof request.description === "string" ? request.description.trim() : "";
    if (Array.from(description).length < 10 || description.length > 4000) {
      throw new ProtocolError("Please enter between 10 and 4000 characters.");
    }
    const title = typeof request.title === "string" ? request.title.trim() : "";
    if (title.length > 120) {
      throw new ProtocolError("Feedback summary must be 120 characters or fewer.");
    }
    const includeDiagnostics = request.includeDiagnostics === true;
    const payload: FeedbackSubmitRequest = {
      category: request.category,
      ...(title ? { title } : {}),
      description,
      includeDiagnostics,
      ...(includeDiagnostics && request.diagnostics ? { diagnostics: request.diagnostics } : {}),
    };
    return this.process.request<FeedbackSubmitResponse>("_axiom/feedback/submit", payload);
  }

  /** Prepare the selected model while its composer is active. */
  prewarmSecurity(modelId: string, options?: { refresh?: boolean }): Promise<VerifySecurityResponse> {
    const refresh = options?.refresh === true;
    const accountContext = this.state.accountContextToken();
    const cached = this.securityWarmups.get(modelId);
    const previous = !refresh && cached?.context === accountContext ? cached : undefined;
    const now = Date.now();
    // A usable report avoids RPC until its early refresh window.
    // Account/runtime transitions invalidate the context; disconnect clears the map.
    if (previous && (previous.pending || now + 30_000 < previous.validUntil || now < previous.retryAt)) return previous.promise;
    const snapshot = this.state.snapshot();
    if (!snapshot.connected || !modelId || modelId.length > 512 || snapshot.account?.state !== "valid") {
      return Promise.reject(new ProtocolError("Sign in and select a model before verifying"));
    }
    if (!refresh) {
      for (const [threadId, verification] of this.securityVerifications) {
        if (snapshot.sessions[threadId]?.settings?.model === modelId
          && this.state.securityContextToken(threadId) === verification.context) return verification.promise;
      }
    } else {
      this.securityWarmups.delete(modelId);
    }
    const contexts = Object.values(snapshot.sessions)
      .filter((session) => session.settings?.model === modelId && !session.running)
      .map((session) => [session.sessionId, this.state.securityContextToken(session.sessionId)] as const);
    const entry = { context: accountContext, promise: null! as Promise<VerifySecurityResponse>, pending: true, validUntil: 0, retryAt: 0, failures: refresh ? 0 : (previous?.failures ?? 0) };
    entry.promise = Promise.resolve().then(async () => {
      try {
        const result = await this.process.request<VerifySecurityResponse>(
          "_axiom/security/prewarm",
          refresh ? { modelId, refresh: true } : { modelId },
          0,
        );
        this.assertAccountContext(accountContext);
        if (this.securityWarmups.get(modelId) !== entry) throw new ProtocolError("Verification context changed");
        const evidence = publicSecurityEvidence(result, modelId);
        if (!evidence || evidence.hardExpiresAtUnixSeconds * 1000 <= Date.now()) throw new ProtocolError("Verification returned no fresh evidence");
        entry.validUntil = evidence.hardExpiresAtUnixSeconds * 1000;
        entry.failures = 0;
        for (const [threadId, context] of contexts) {
          const session = this.state.snapshot().sessions[threadId];
          if (session && !session.running && !this.securityVerifications.has(threadId)
            && this.state.securityContextToken(threadId) === context) {
            this.state.setSecurityVerification(threadId, { pending: false, evidence, status: result.status });
          }
        }
        return { status: result.status, evidence };
      } catch (error) {
        entry.failures = Math.min(entry.failures + 1, 5);
        entry.retryAt = Date.now() + Math.min(300_000, 30_000 * 2 ** (entry.failures - 1));
        throw error;
      } finally { entry.pending = false; }
    });
    this.securityWarmups.set(modelId, entry);
    this.runBackground(entry.promise);
    return entry.promise;
  }

  /** Renew the displayed report through the native reusable proof cache.
   * Explicit verifySecurity remains the only path that forces fresh attestation. */
  async ensureSecurity(threadId: string): Promise<VerifySecurityResponse> {
    const accountContext = this.state.accountContextToken();
    const context = this.state.securityContextToken(threadId);
    const session = this.state.snapshot().sessions[threadId];
    const modelId = session?.settings?.model;
    if (!context || !modelId) throw new ProtocolError("Load this thread before verifying its model");
    const existing = this.securityVerifications.get(threadId);
    if (existing?.context === context) return existing.promise;
    const warmup = this.prewarmSecurity(modelId);
    const result = await warmup;
    const current = this.state.snapshot().sessions[threadId];
    if (this.state.accountContextToken() !== accountContext || this.state.securityContextToken(threadId) !== context
      || !current || (!session.running && current.running) || this.securityVerifications.has(threadId)
      || (session.running && current.security?.state !== session.security?.state)) {
      // A superseded result must not become a later cached retry that hides
      // the request's newer report or failure. Keep any newer warmup intact.
      if (this.securityWarmups.get(modelId)?.promise === warmup) this.securityWarmups.delete(modelId);
      throw new ProtocolError("The verification context changed; refresh the selected model");
    }
    const evidence = publicSecurityEvidence(result, modelId);
    if (!evidence || evidence.hardExpiresAtUnixSeconds * 1000 <= Date.now()) throw new ProtocolError("Verification returned no fresh evidence");
    // Model-only prewarm does not reserve or cancel this thread's active work.
    // Renew its environment report while an existing image/tool turn continues;
    // a new request or newer request report/status still takes precedence.
    this.state.setSecurityVerification(threadId, { pending: false, evidence, status: result.status });
    return { status: result.status, evidence };
  }

  verifySecurity(threadId: string, acceptOutdatedTee = false, expectedModelId?: string): Promise<VerifySecurityResponse> {
    const context = this.state.securityContextToken(threadId);
    const accountContext = this.state.accountContextToken();
    const session = this.state.snapshot().sessions[threadId];
    const modelId = session?.settings?.model;
    if (!context || !modelId) return Promise.reject(new ProtocolError("Load this thread before verifying its model"));
    if (acceptOutdatedTee && expectedModelId !== modelId) return Promise.reject(new ProtocolError("The selected model changed; review its warning before continuing."));
    const current = () => this.state.accountContextToken() === accountContext
      && this.state.securityContextToken(threadId) === context;
    const existing = this.securityVerifications.get(threadId);
    if (existing?.context === context) return acceptOutdatedTee
      ? existing.promise.catch(() => undefined).then(() => {
        if (!current()) throw new ProtocolError("The verification context changed; review its warning before continuing.");
        return this.verifySecurity(threadId, true, expectedModelId);
      })
      : existing.promise;
    if (session.running) return Promise.reject(new ProtocolError("Wait for the current reply before refreshing verification"));
    this.securityWarmups.delete(modelId);
    this.state.setSecurityVerification(threadId, { pending: true });
    // Defer dispatch until the map entry exists, including synchronous bridges.
    const promise = Promise.resolve().then(async () => {
      try {
        if (!current()) throw new ProtocolError("The verification context changed; review its warning before continuing.");
        const result = await this.process.request<VerifySecurityResponse>("_axiom/security/verify", { threadId, ...(acceptOutdatedTee ? { acceptOutdatedTee: true, modelId } : {}) }, 0);
        if (!current()) throw new ProtocolError("The verification context changed; refresh the selected model");
        const evidence = publicSecurityEvidence(result, modelId);
        this.state.setSecurityVerification(threadId, { pending: false, evidence });
        return { status: result.status, evidence };
      } catch (error) {
        if (current()) this.state.setSecurityVerification(threadId, {
          pending: false, error: error instanceof AcpError && error.code === -32001
            ? "Refresh your AstreaAI account or sign in again before verifying this connection."
            : "Couldn’t refresh the verification report. Try again.",
        });
        throw error;
      } finally {
        if (this.securityVerifications.get(threadId)?.context === context) this.securityVerifications.delete(threadId);
      }
    });
    this.securityVerifications.set(threadId, { context, promise });
    return promise;
  }

  compact(threadId: string, focus?: string): Promise<CompactResponse> {
    return this.waitForSecurityPreflight(threadId).then(() =>
      this.process.request("_axiom/compaction/start", { threadId, focus }, 0)
    );
  }

  async deletePreview(
    threadIds: string[],
    options: { cancelActiveWork?: boolean } = {},
  ): Promise<DeletePreviewResponse> {
    const accountContext = this.state.accountContextToken();
    if (!options.cancelActiveWork) {
      const preview = await this.process.request<DeletePreviewResponse>("_axiom/thread/delete_preview", { threadIds });
      this.assertAccountContext(accountContext);
      return preview;
    }
    // The desktop opts in only after the user confirms deletion. session/cancel
    // requests cancellation but does not acknowledge cleanup; a successful
    // preview is the native guard's acknowledgment that work has drained.
    const deadline = Date.now() + DELETE_DRAIN_TIMEOUT_MS;
    while (Date.now() < deadline) {
      this.assertAccountContext(accountContext);
      await Promise.all(threadIds.map((threadId) => this.cancel(threadId)));
      this.assertAccountContext(accountContext);
      try {
        const preview = await this.process.request<DeletePreviewResponse>(
          "_axiom/thread/delete_preview", { threadIds }, Math.max(1, deadline - Date.now()),
        );
        this.assertAccountContext(accountContext);
        return preview;
      } catch (error) {
        // Never retry arbitrary errors or send delete-confirm more than once.
        if (!(error instanceof AcpError)
          || error.code !== -32603
          || error.data !== "sessions with active work must be cancelled before deletion") throw error;
        await new Promise<void>((resolve) => setTimeout(resolve, Math.min(100, Math.max(0, deadline - Date.now()))));
      }
    }
    throw new ProtocolError("This thread is still stopping. Wait a moment and try deleting it again.");
  }

  async deleteConfirm(confirmationToken: string, threadIds: string[]): Promise<DeleteConfirmResponse> {
    const accountContext = this.state.accountContextToken();
    const result = await this.process.request<DeleteConfirmResponse>("_axiom/thread/delete_confirm", {
      confirmationToken,
      threadIds,
    });
    this.assertAccountContext(accountContext);
    for (const threadId of threadIds) this.state.removeSession(threadId);
    await Promise.all([this.listThreads(), this.listCollections()]);
    return result;
  }

  resolvePermission(interactionId: string, outcome: PermissionOutcome): void {
    const pending = this.interactions.get(interactionId);
    if (!pending || pending.interaction.kind !== "permission") {
      throw new ProtocolError("permission request is stale or has the wrong kind");
    }
    if (outcome.outcome === "selected") {
      const payload = pending.interaction.payload as { options?: Array<{ optionId?: string }> };
      if (!payload.options?.some((option) => option.optionId === outcome.optionId)) {
        throw new ProtocolError("permission option was not offered by AstreaAI CLI");
      }
    }
    this.resolveInteraction(interactionId, { outcome });
  }

  resolveElicitation(interactionId: string, outcome: ElicitationOutcome): void {
    const pending = this.interactions.get(interactionId);
    if (!pending || pending.interaction.kind !== "elicitation") {
      throw new ProtocolError("elicitation request is stale or has the wrong kind");
    }
    this.resolveInteraction(interactionId, outcome);
  }

  async close(): Promise<void> {
    if (this.accountingTimer) clearTimeout(this.accountingTimer);
    this.accountingTimer = null;
    this.closing = true;
    for (const pending of this.interactions.values()) {
      pending.respond(pending.interaction.kind === "permission" ? { outcome: { outcome: "cancelled" } } : { action: "cancel" });
    }
    this.interactions.clear();
    try {
      await this.process.close();
    } catch (error) {
      throw new ProtocolError(`could not close AstreaAI CLI: ${error instanceof Error ? error.message : String(error)}`);
    }
    this.background.clear();
  }

  private async fetchTimeline(
    threadId: string,
    accountContext: number,
  ): Promise<GetThreadTimelineResponse> {
    for (let attempt = 0; attempt < TIMELINE_RESTART_LIMIT; attempt += 1) {
      const pages: GetThreadTimelineResponse[] = [];
      let cursor: number | undefined;
      let usageCursor: string | undefined;
      let hasMore: boolean;
      let restart = false;
      do {
        const page = await this.process.request<GetThreadTimelineResponse>("_axiom/thread/timeline", {
          threadId,
          afterSequence: cursor,
          afterRequestId: usageCursor,
          limit: TIMELINE_PAGE_SIZE,
        });
        this.assertAccountContext(accountContext);
        const first = pages[0];
        if (first && (
          page.thread.threadId !== first.thread.threadId
          || page.thread.revision !== first.thread.revision
          || page.thread.lastTimelineSequence !== first.thread.lastTimelineSequence
        )) {
          restart = true;
          break;
        }
        if (page.thread.threadId !== threadId
          || (page.nextCursor != null && (page.nextCursor <= (cursor ?? 0)
            || page.nextCursor !== page.items.at(-1)?.sequence))
          || (page.nextRequestUsageCursor != null && (page.nextRequestUsageCursor <= (usageCursor ?? "")
            || page.nextRequestUsageCursor !== page.requestUsage?.at(-1)?.requestId))) {
          throw new ProtocolError("AstreaAI CLI returned a non-progressing timeline cursor");
        }
        pages.push(page);
        hasMore = page.nextCursor != null || page.nextRequestUsageCursor != null;
        cursor = page.nextCursor ?? page.thread.lastTimelineSequence;
        usageCursor = page.nextRequestUsageCursor ?? page.requestUsage?.at(-1)?.requestId ?? usageCursor;
      } while (hasMore);
      if (restart) continue;
      if (!this.state.replaceTimeline(pages)) continue;
      return pages.at(-1) ?? (() => { throw new ProtocolError("AstreaAI CLI returned no timeline page"); })();
    }
    throw new ProtocolError("thread changed repeatedly while its timeline was being synchronized");
  }

  private onNotification(notification: RpcNotification): void {
    if (this.closing) return;
    if (notification.method === "$/cancel_request") {
      const params = notification.params as { requestId?: string | number | null } | undefined;
      const requestId = params?.requestId;
      if (typeof requestId === "string" || typeof requestId === "number") {
        let removed = false;
        for (const [interactionId, pending] of this.interactions) {
          if (pending.interaction.requestId !== requestId) continue;
          this.interactions.delete(interactionId);
          this.state.removeInteraction(interactionId);
          removed = true;
          pending.reject(-32800, "Request cancelled");
        }
        if (removed) this.state.flush();
      }
      return;
    }
    if (notification.method === "session/update") {
      const threadId = this.state.standardUpdate(notification.params);
      if (threadId) this.runBackground(this.refreshThread(threadId));
    }
    if (notification.method === "_axiom/event") {
      const accountContext = this.state.accountContextToken();
      const result = this.state.extensionEvent(notification.params as EventNotification);
      const accountChanged = accountContext !== this.state.accountContextToken();
      if (accountChanged) this.resetClientAccountContext();
      if (result?.fullResync && !accountChanged) this.fullResyncRequired = true;
      if (this.fullResyncRequired) this.runBackground(this.resyncAll());
      else if (result?.threadId) this.runBackground(this.refreshThread(result.threadId));
    }
    if (notification.method === "_axiom/composer/rewriteDelta") {
      const params = notification.params as ComposerRewriteDeltaNotification | undefined;
      if (params && typeof params.requestId === "string" && typeof params.text === "string") {
        this.composerRewriteListeners.get(params.requestId)?.(params.text);
      }
    }
    if (notification.method === "_axiom/composer/generateProgress") {
      const params = notification.params as ComposerGenerateProgressNotification | undefined;
      if (params && typeof params.requestId === "string" && typeof params.stage === "string") {
        this.composerProgressListeners.get(params.requestId)?.(params);
      }
    }
  }

  private onRequest(incoming: IncomingRequest): void {
    const { request } = incoming;
    const params = request.params as Record<string, unknown> | undefined;
    const mode = params?.mode && typeof params.mode === "object" ? params.mode as Record<string, unknown> : undefined;
    const sessionId = typeof params?.sessionId === "string"
      ? params.sessionId
      : typeof mode?.sessionId === "string"
        ? mode.sessionId
        : null;
    let kind: PendingInteraction["kind"];
    if (request.method === "session/request_permission") kind = "permission";
    else if (request.method === "elicitation/create") kind = "elicitation";
    else {
      incoming.reject(-32601, "unsupported client method");
      return;
    }
    const interaction: PendingInteraction = {
      id: crypto.randomUUID(),
      requestId: request.id,
      sessionId,
      kind,
      payload: request.params,
    };
    this.interactions.set(interaction.id, { interaction, respond: incoming.respond, reject: incoming.reject });
    this.state.addInteraction(interaction);
    // The interaction event must follow the state that lists it.
    this.state.flush();
    this.publish("interaction", interaction);
  }

  private resolveInteraction(interactionId: string, result: unknown): void {
    const pending = this.interactions.get(interactionId);
    if (!pending) throw new ProtocolError("interaction is stale or already answered");
    this.interactions.delete(interactionId);
    this.state.removeInteraction(interactionId);
    pending.respond(result);
  }

  private assertInitialized(): void {
    if (!this.initialized) throw new ProtocolError("ACP client is not initialized");
  }

  private requireDesktopBootstrap(): DesktopBootstrapResponse {
    this.assertInitialized();
    if (!this.desktopBootstrap) throw new ProtocolError("desktop bootstrap has not completed");
    return this.desktopBootstrap;
  }

  private requireDesktopChatCwd(): string {
    const cwd = this.requireDesktopBootstrap().chatCwd;
    if (!cwd) {
      throw new ProtocolError("Sign in to an AstreaAI account before opening local threads");
    }
    return cwd;
  }

  private assertAccountContext(expected: number): void {
    if (this.state.accountContextToken() !== expected) {
      throw new ProtocolError("AstreaAI account changed while the request was in progress");
    }
  }

  /** Reopening a thread the native runtime does not know must load it again. */
  private noteUnknownSession(threadId: string, error: unknown, accountContext: number): void {
    if (error instanceof AcpError && error.code === UNKNOWN_SESSION
      && this.state.accountContextToken() === accountContext) this.state.markUnloaded(threadId);
  }

  private resetClientAccountContext(): void {
    this.desktopBootstrap = null;
    this.refreshingThreads.clear();
    this.securityWarmups.clear();
    this.securityVerifications.clear();
    this.fullResync = null;
    this.fullResyncRequired = false;
    for (const [interactionId, pending] of this.interactions) {
      pending.respond(
        pending.interaction.kind === "permission"
          ? { outcome: { outcome: "cancelled" } }
          : { action: "cancel" },
      );
      this.interactions.delete(interactionId);
    }
  }

  private runBackground(task: Promise<unknown>): void {
    let tracked: Promise<void>;
    tracked = task.then(() => undefined, () => undefined).finally(() => this.background.delete(tracked));
    this.background.add(tracked);
  }

  private async waitForSecurityPreflight(threadId: string): Promise<void> {
    // Explicit verification reserves the native thread. Model-only warmup
    // shares the native cache with Send and never reserves the thread.
    await this.securityVerifications.get(threadId)?.promise.catch(() => undefined);
  }

  private resyncAll(): Promise<void> {
    if (this.fullResync) return this.fullResync;
    this.fullResync = (async () => {
      const requests: Promise<unknown>[] = [
        this.listThreads(),
        this.listCollections(),
        this.getProfilePreferences(),
      ];
      if (this.state.snapshot().account?.state === "valid") this.runBackground(this.billingStatus());
      await Promise.all(requests);
      const staleThreads = Object.values(this.state.snapshot().sessions)
        .filter((session) => session.needsResync)
        .map((session) => session.sessionId);
      await Promise.all(staleThreads.map((threadId) => this.refreshThread(threadId)));
      this.fullResyncRequired = false;
    })().finally(() => {
      this.fullResync = null;
    });
    return this.fullResync;
  }

  private async collectionRequest(method: string, params: unknown): Promise<CollectionStateResponse> {
    const accountContext = this.state.accountContextToken();
    const result = await this.process.request<CollectionStateResponse>(method, params);
    this.assertAccountContext(accountContext);
    this.state.setCollections(result.state);
    return result;
  }

  private async accountRequest(
    method: string,
    params: unknown,
    timeoutMs = 120_000,
    signal?: AbortSignal,
  ): Promise<AccountStatusResponse> {
    const accountContext = this.state.accountContextToken();
    const result = await this.process.request<AccountStatusResponse>(method, params, timeoutMs, signal);
    this.state.setAccount(result.status);
    if (accountContext !== this.state.accountContextToken()) {
      this.resetClientAccountContext();
      if (result.status.state === "valid") {
        await this.bootstrapDesktop();
        await this.initializeDesktopState();
      }
    }
    return result;
  }
}
