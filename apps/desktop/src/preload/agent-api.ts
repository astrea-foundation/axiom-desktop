import type { DraftRecovery } from "../shared/draft-recovery";
import { agentFailureReason } from "../shared/agent-failure";
import { snapshotReader } from "./snapshot-reader";
import { ipcRenderer } from "electron";
import { AgentStateImages } from "./agent-state-images";
import type { AgentComposerAssetPacket, AgentImagePacket, AgentStatePacket, AgentStateUpdate, AgentVideoPacket } from "../shared/agent-state";
import type { FeedbackSubmitResult } from "../shared/feedback";
import type { GeneratedImageUrl, GeneratedVideoUrl } from "./agent-state-images";
import type { PromptAttachment, GetAttachmentsResponse, ResolveImageResponse } from "@axiom/axiom-acp-client";
import type {
  AccountStatusResponse,
  LocalPayloadRequest,
  LocalPayloadResponse,
  BillingStatusResponse,
  CreditBillingAction,
  CreditBillingResponse,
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
  ClientState,
  CollectionStateResponse,
  CompactResponse,
  ComposerAssetVariant,
  ComposerCapabilitiesResponse,
  ComposerGenerateProgressNotification,
  ComposerGenerateRequest,
  ComposerGenerateResponse,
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
  ElicitationOutcome,
  FeedbackSubmitRequest,
  ListComposerHistoryResponse,
  ListModelsResponse,
  ListThreadsRequest,
  ListThreadsResponse,
  LoginMethod,
  NativeLoginStartResponse,
  PendingInteraction,
  PermissionOutcome,
  ProfilePreferencesResponse,
  PromptResult,
  RenameThreadResponse,
  SessionStartResult,
  SteerTurnRequest,
  SteerTurnResponse,
  ThreadSettingsRequest,
  ThreadSettingsResult,
  VerifySecurityResponse,
} from "@axiom/axiom-acp-client";

export interface AgentApi {
  localPayload: (request: LocalPayloadRequest) => Promise<LocalPayloadResponse>;
  getState: () => Promise<ClientState>;
  desktopBootstrap: () => Promise<DesktopBootstrapResponse>;
  newChat: () => Promise<SessionStartResult>;
  newTemporaryChat: () => Promise<SessionStartResult>;
  desktopMcp: (request: DesktopMcpRequest) => Promise<DesktopMcpResponse>;
  configureDesktopAgent: (request: ConfigureDesktopAgentRequest) => Promise<ConfigureDesktopAgentResponse>;
  chooseWorkingDirectory: (current?: string) => Promise<string | null>;
  loadChat: (sessionId: string) => Promise<SessionStartResult>;
  // Deliberately distinct from the legacy prompt API: a hot-reloaded renderer
  // must never send through a preload/main process that ignores Web consent.
  promptWithWebConsent: (sessionId: string, text: string, clientItemId: string, webEnabled: boolean, agentRevision?: number, mcpRevision?: number) => Promise<PromptResult>;
  preserveDraft?: (account: string, id: string, draft: DraftRecovery) => Promise<void>;
  recoverDraft?: (account: string, id: string, remove?: boolean) => Promise<DraftRecovery | null>;
  promptExcludingPreviousAttachments: (sessionId: string, text: string, clientItemId: string, webEnabled: boolean, agentRevision: number, attachments: PromptAttachment[], mcpRevision?: number) => Promise<PromptResult>;
  promptWithAttachments: (sessionId: string, text: string, clientItemId: string, webEnabled: boolean, agentRevision: number, attachments: PromptAttachment[], mcpRevision?: number) => Promise<PromptResult>;
  continueSession: (sessionId: string, webEnabled: boolean, agentRevision: number, mcpRevision?: number) => Promise<PromptResult>;
  getAttachments: (threadId: string, userItemId: string) => Promise<GetAttachmentsResponse>;
  regenerateImage: (threadId: string, callId: string) => Promise<{ callId: string }>;
  resolveImage: (threadId: string, imageId: string) => Promise<ResolveImageResponse>;
  loadGeneratedImage: (assetId: string) => Promise<GeneratedImageUrl>;
  releaseGeneratedImage: (assetId: string) => void;
  loadGeneratedVideo: (assetId: string) => Promise<GeneratedVideoUrl>;
  releaseGeneratedVideo: (assetId: string) => void;
  composerCapabilities?: () => Promise<ComposerCapabilitiesResponse>;
  listComposerHistory?: (options?: { limit?: number; cursor?: string }) => Promise<ListComposerHistoryResponse>;
  loadComposerAsset?: (itemId: string, sha256: string, variant?: ComposerAssetVariant) => Promise<{ url: string; mimeType: string; width: number; height: number; frames?: number; fps?: number; variant?: ComposerAssetVariant }>;
  readComposerAssetBytes?: (itemId: string, sha256: string) => Promise<{ bytes: Uint8Array; mimeType: string }>;
  releaseComposerAsset?: (itemId: string, sha256: string, variant?: ComposerAssetVariant) => void;
  deleteComposerItem?: (itemId: string) => Promise<DeleteComposerItemResponse>;
  rewriteComposerPrompt?: (request: ComposerRewriteRequest, onDelta?: (text: string) => void) => Promise<ComposerRewriteResponse>;
  generateComposerMedia?: (request: ComposerGenerateRequest, onProgress?: (progress: ComposerGenerateProgressNotification) => void) => Promise<ComposerGenerateResponse>;
  cancelComposerRequest?: (requestId: string) => Promise<void>;
  revisePrompt: (sessionId: string, text: string, userItemId: string, expectedRevision: number, webEnabled: boolean, agentRevision: number, mcpRevision?: number, attachments?: PromptAttachment[]) => Promise<PromptResult>;
  steer: (request: SteerTurnRequest) => Promise<SteerTurnResponse>;
  cancel: (sessionId: string) => Promise<void>;
  setConfig: (sessionId: string, configId: string, value: string) => Promise<void>;
  listThreads: (request?: ListThreadsRequest) => Promise<ListThreadsResponse>;
  renameThread: (threadId: string, title: string) => Promise<RenameThreadResponse>;
  listModels: () => Promise<ListModelsResponse>;
  setSettings: (settings: ThreadSettingsRequest) => Promise<ThreadSettingsResult>;
  setNewChatModel: (accountId: string, model: string, thinkingLevel: string) => Promise<ProfilePreferencesResponse>;
  setCustomInstructions?: (instructions: string) => Promise<ProfilePreferencesResponse>;
  accountStatus: () => Promise<AccountStatusResponse>;
  billingStatus: () => Promise<BillingStatusResponse>;
  creditBilling?: (action: CreditBillingAction, accountId: string) => Promise<CreditBillingResponse>;
  cryptoOptions: (accountId: string) => Promise<CryptoOptionsResponse>;
  cryptoPayments: (accountId: string) => Promise<CryptoPaymentsResponse>;
  cryptoInvoiceAction: (request: CryptoInvoiceActionRequest, accountId: string) => Promise<CryptoPaymentResponse>;
  createCryptoPayment: (request: CreateCryptoPaymentRequest, accountId: string) => Promise<CryptoPaymentResponse>;
  redeemGiftCode: (code: string, accountId: string) => Promise<GiftCodeRedeemResponse>;
  submitFeedback?: (request: FeedbackSubmitRequest, accountId: string) => Promise<FeedbackSubmitResult>;
  usageSummary: (accountId: string, request?: UsageSummaryRequest) => Promise<UsageSummaryResponse>;
  apiKeys: (accountId: string) => Promise<ApiKeyListResponse>;
  createApiKey: (name: string, accountId: string) => Promise<ApiKeyCreatedResponse>;
  revokeApiKey: (id: string, accountId: string) => Promise<ApiKeyRevokeResponse>;
  nativeLoginStart: (methodHint?: LoginMethod) => Promise<NativeLoginStartResponse>;
  nativeLoginComplete: (loginId: string) => Promise<AccountStatusResponse>;
  nativeLoginCancel: (loginId: string) => Promise<AccountStatusResponse>;
  openAccountPortal: (section?: "subscriptions" | "plans") => Promise<void>;
  announcements?: () => Promise<unknown>;
  logout: () => Promise<AccountStatusResponse>;
  prewarmSecurity: (modelId: string, refresh?: boolean) => Promise<VerifySecurityResponse>;
  ensureSecurity: (sessionId: string) => Promise<VerifySecurityResponse>;
  verifySecurity: (sessionId: string, acceptOutdatedTee?: boolean, modelId?: string) => Promise<VerifySecurityResponse>;
  compact: (sessionId: string, focus?: string) => Promise<CompactResponse>;
  deletePreview: (sessionIds: string[]) => Promise<DeletePreviewResponse>;
  deleteConfirm: (confirmationToken: string, sessionIds: string[]) => Promise<DeleteConfirmResponse>;
  resolvePermission: (interactionId: string, outcome: PermissionOutcome) => Promise<void>;
  resolveElicitation: (interactionId: string, outcome: ElicitationOutcome) => Promise<void>;
  listCollections: () => Promise<CollectionStateResponse>;
  createCollection: (name: string) => Promise<CollectionStateResponse>;
  renameCollection: (collectionId: string, name: string) => Promise<CollectionStateResponse>;
  setCollectionCollapsed: (collectionId: string, collapsed: boolean) => Promise<CollectionStateResponse>;
  moveCollection: (collectionId: string, position: number) => Promise<CollectionStateResponse>;
  deleteCollection: (collectionId: string) => Promise<CollectionStateResponse>;
  assignThreadCollection: (threadId: string, collectionId: string | null) => Promise<unknown>;
  /** Whole visible state after every change. Prefer `onStateUpdate` for rendering. */
  onState: (callback: (state: ClientState) => void) => () => void;
  /**
   * The whole state once, then ordered patches. The context bridge copies
   * whatever crosses it, so patches keep each update proportional to what
   * changed and let the page keep untouched objects. Bridges that publish only
   * whole states omit this.
   */
  onSnapshotError?: (callback: () => void) => () => void;
  onStateUpdate?: (callback: (update: AgentStateUpdate) => void) => () => void;
  onInteraction: (callback: (interaction: PendingInteraction) => void) => () => void;
}

async function invoke<T>(method: string, ...args: unknown[]): Promise<T> {
  const result: T = await ipcRenderer.invoke(`agent:${method}`, ...args);
  if (agentFailureReason(result)) throw result;
  return result;
}

type CachedComposerAsset = {
  url: string;
  blob: Blob;
  mimeType: string;
  width: number;
  height: number;
  frames?: number;
  fps?: number;
  variant?: ComposerAssetVariant;
  bytes: number;
  refs: number;
};
const COMPOSER_ASSET_CACHE_BYTES = 64 * 1024 * 1024;
const COMPOSER_READ_CONCURRENCY = 4;
const stateImages = new AgentStateImages();
const composerAssetUrls = new Map<string, CachedComposerAsset>();
const composerAssetLoads = new Map<string, Promise<CachedComposerAsset>>();
let activeComposerReads = 0;
const waitingComposerReads: (() => void)[] = [];
async function withComposerReadSlot<T>(work: () => Promise<T>): Promise<T> {
  if (activeComposerReads < COMPOSER_READ_CONCURRENCY) activeComposerReads++;
  else await new Promise<void>((resolve) => waitingComposerReads.push(resolve));
  try { return await work(); }
  finally {
    const next = waitingComposerReads.shift();
    if (next) next(); else activeComposerReads--;
  }
}
function trimComposerAssetCache(): void {
  let idleBytes = 0;
  for (const entry of composerAssetUrls.values()) {
    if (entry.refs <= 0) idleBytes += entry.bytes;
  }
  for (const [key, entry] of composerAssetUrls) {
    if (idleBytes <= COMPOSER_ASSET_CACHE_BYTES) break;
    if (entry.refs > 0) continue;
    idleBytes -= entry.bytes;
    URL.revokeObjectURL(entry.url);
    composerAssetUrls.delete(key);
  }
}
function touchComposerAssetEntry(key: string, entry: CachedComposerAsset): void {
  composerAssetUrls.delete(key);
  composerAssetUrls.set(key, entry);
}
async function ensureComposerAssetEntry(itemId: string, sha256: string, variant: ComposerAssetVariant): Promise<CachedComposerAsset> {
  const key = `${localEpoch}:${itemId}:${sha256}:${variant}`;
  const existing = composerAssetUrls.get(key);
  if (existing) {
    touchComposerAssetEntry(key, existing);
    return existing;
  }
  let pending = composerAssetLoads.get(key);
  if (!pending) {
    const epoch = localEpoch;
    const created = withComposerReadSlot(async () => {
      if (epoch !== localEpoch) throw new Error("Account changed");
      const asset = await invoke<AgentComposerAssetPacket>("composer-read-asset", itemId, sha256, variant);
      if (epoch !== localEpoch) throw new Error("Account changed");
      const blob = new Blob([asset.bytes], { type: asset.mimeType });
      const url = URL.createObjectURL(blob);
      const frames = asset.frames ?? undefined;
      const fps = asset.fps ?? undefined;
      const resolvedVariant = asset.variant ?? undefined;
      const entry: CachedComposerAsset = {
        url,
        blob,
        mimeType: asset.mimeType,
        width: asset.width,
        height: asset.height,
        frames,
        fps,
        variant: resolvedVariant,
        bytes: asset.bytes.byteLength,
        refs: 0,
      };
      composerAssetUrls.set(key, entry);
      return entry;
    }).finally(() => { composerAssetLoads.delete(key); });
    composerAssetLoads.set(key, created);
    pending = created;
  }
  return pending;
}
const composerRewriteCallbacks = new Map<string, (text: string) => void>();
const composerProgressCallbacks = new Map<string, (progress: ComposerGenerateProgressNotification) => void>();
ipcRenderer.on("agent:composer-rewrite-delta", (_event, payload: { requestId?: string; text?: string }) => {
  if (payload?.requestId && typeof payload.text === "string") composerRewriteCallbacks.get(payload.requestId)?.(payload.text);
});
ipcRenderer.on("agent:composer-generate-progress", (_event, payload: ComposerGenerateProgressNotification) => {
  if (payload?.requestId) composerProgressCallbacks.get(payload.requestId)?.(payload);
});
function disposeComposerAssets(): void {
  for (const entry of composerAssetUrls.values()) URL.revokeObjectURL(entry.url);
  composerAssetUrls.clear();
  composerAssetLoads.clear();
}
const stateListeners = new Set<(state: ClientState) => void>();
// Each update listener first receives the whole state and patches after that.
const updateListeners = new Map<(update: AgentStateUpdate) => void, { whole: boolean }>();
// Subscribe before any renderer listeners: initial image payloads must not be
// lost between bootstrap and React mounting. State projections carry document-
// local URLs; explicit draft/attachment APIs transfer their owning input bytes.
let localState: ClientState | null = null;
let localEpoch = 0;
const snapshotErrors = new Set<() => void>();
function acceptState(packet: AgentStatePacket, fromSnapshot = false): ClientState | null {
  const { state, update } = stateImages.ingest(packet);
  if (state) {
    const identity = (value: ClientState | null) => JSON.stringify([value?.connected, value?.runtimeInstanceId, value?.account?.state, value?.account?.account?.id]);
    if (identity(state) !== identity(localState)) { localEpoch++; disposeComposerAssets(); }
    localState = state;
    // Listeners follow every advance, including one made by a getState reply:
    // a later patch is only meaningful on top of the state it was made from.
    if (update) {
      for (const listener of stateListeners) listener(state);
      for (const [listener, delivered] of updateListeners) {
        if (delivered.whole && "patches" in update) listener(update);
        else { delivered.whole = true; listener({ state }); }
      }
    }
  }
  if (!fromSnapshot && stateImages.needsSnapshot) requestSnapshot();
  return state;
}
// A reload or a missed packet leaves patches without their base. Ask main for
// the whole projection; patches that arrive meanwhile wait and apply after it.
const requestSnapshot = snapshotReader(async () => {
  if (!stateImages.needsSnapshot) return;
  acceptState(await invoke<AgentStatePacket>("state"), true);
  if (stateImages.needsSnapshot) throw new Error("Snapshot is incomplete");
}, () => {
  for (const report of snapshotErrors) report();
});

ipcRenderer.on("agent:state-changed", (_event, packet: AgentStatePacket) => { acceptState(packet); });
window.addEventListener("unload", () => { stateImages.dispose(); disposeComposerAssets(); }, { once: true });

export const agentApi: AgentApi = {
  onSnapshotError: callback => { snapshotErrors.add(callback); return () => { snapshotErrors.delete(callback); }; },
  localPayload: async (request) => {
    if (!localState?.connected || localState.account?.state !== "valid" || localState.account.account?.id !== request.accountId) {
      throw new Error("The account changed. Local data was not accessed.");
    }
    const epoch = localEpoch;
    const result = await invoke<LocalPayloadResponse>("local-payload", request);
    if (epoch !== localEpoch) throw new Error("The account changed while saving local data.");
    return result;
  },
  getState: async () => {
    const state = acceptState(await invoke<AgentStatePacket>("state"));
    if (!state) throw new Error("Desktop state is missing");
    return state;
  },
  desktopBootstrap: () => invoke("desktop-bootstrap"),
  newChat: () => invoke("chat-new"),
  newTemporaryChat: () => invoke("chat-new-temporary"),
  desktopMcp: (request) => invoke("desktop-mcp", request),
  configureDesktopAgent: (request) => invoke("desktop-agent-configure", request),
  chooseWorkingDirectory: (current) => invoke("working-directory-choose", current),
  loadChat: (sessionId) => invoke("chat-load", sessionId),
  promptWithWebConsent: (sessionId, text, clientItemId, webEnabled, agentRevision = 0, mcpRevision) => invoke("prompt-with-agent-context", sessionId, text, clientItemId, webEnabled, agentRevision, mcpRevision),
  preserveDraft: (account, id, draft) => invoke("draft-preserve", account, id, draft),
  recoverDraft: async (account, id, remove) => {
    const epoch = localEpoch;
    const result = await invoke<DraftRecovery | null>("draft-recovery", account, id, remove);
    if (epoch !== localEpoch) throw new Error("Draft owner changed.");
    return result;
  },
  promptExcludingPreviousAttachments: (sessionId, text, clientItemId, webEnabled, agentRevision, attachments, mcpRevision) => invoke("prompt-excluding-previous-attachments", sessionId, text, clientItemId, webEnabled, agentRevision, attachments, mcpRevision),
  promptWithAttachments: (sessionId, text, clientItemId, webEnabled, agentRevision, attachments, mcpRevision) => invoke("prompt-with-attachments", sessionId, text, clientItemId, webEnabled, agentRevision, attachments, mcpRevision),
  continueSession: (sessionId, webEnabled, agentRevision, mcpRevision) => invoke("session-continue", sessionId, webEnabled, agentRevision, mcpRevision),
  getAttachments: (threadId, userItemId) => invoke("attachments", threadId, userItemId),
  regenerateImage: (threadId, callId) => invoke("image-regenerate", threadId, callId),
  resolveImage: (threadId, imageId) => invoke("image-resolve", threadId, imageId),
  loadGeneratedImage: (assetId) => stateImages.load(assetId, (context, id) => invoke<AgentImagePacket>("image-read", context, id)),
  releaseGeneratedImage: (assetId) => stateImages.release(assetId),
  loadGeneratedVideo: (assetId) => stateImages.loadVideo(assetId, (context, id) => invoke<AgentVideoPacket>("video-read", context, id)),
  releaseGeneratedVideo: (assetId) => stateImages.release(assetId),
  composerCapabilities: () => invoke("composer-capabilities"),
  listComposerHistory: (options) => options ? invoke("composer-history", options) : invoke("composer-history"),
  loadComposerAsset: async (itemId, sha256, variant = "full") => {
    const epoch = localEpoch;
    const key = `${epoch}:${itemId}:${sha256}:${variant}`;
    let entry = await ensureComposerAssetEntry(itemId, sha256, variant);
    if (epoch !== localEpoch) throw new Error("Account changed");
    if (composerAssetUrls.get(key) !== entry) {
      entry = await ensureComposerAssetEntry(itemId, sha256, variant);
      if (epoch !== localEpoch) throw new Error("Account changed");
    }
    entry.refs++;
    touchComposerAssetEntry(key, entry);
    trimComposerAssetCache();
    return {
      url: entry.url,
      mimeType: entry.mimeType,
      width: entry.width,
      height: entry.height,
      frames: entry.frames,
      fps: entry.fps,
      variant: entry.variant,
    };
  },
  readComposerAssetBytes: async (itemId, sha256) => {
    const epoch = localEpoch;
    const key = `${epoch}:${itemId}:${sha256}:full`;
    let entry = await ensureComposerAssetEntry(itemId, sha256, "full");
    if (epoch !== localEpoch) throw new Error("Account changed");
    if (composerAssetUrls.get(key) !== entry) {
      entry = await ensureComposerAssetEntry(itemId, sha256, "full");
      if (epoch !== localEpoch) throw new Error("Account changed");
    }
    touchComposerAssetEntry(key, entry);
    trimComposerAssetCache();
    return { bytes: new Uint8Array(await entry.blob.arrayBuffer()), mimeType: entry.mimeType };
  },
  releaseComposerAsset: (itemId, sha256, variant = "full") => {
    const key = `${localEpoch}:${itemId}:${sha256}:${variant}`;
    const entry = composerAssetUrls.get(key);
    if (!entry) return;
    entry.refs = Math.max(0, entry.refs - 1);
    trimComposerAssetCache();
  },
  deleteComposerItem: (itemId) => {
    const prefix = `${localEpoch}:${itemId}:`;
    for (const [key, entry] of composerAssetUrls) {
      if (key.startsWith(prefix)) {
        URL.revokeObjectURL(entry.url);
        composerAssetUrls.delete(key);
      }
    }
    return invoke("composer-delete", itemId);
  },
  rewriteComposerPrompt: async (request, onDelta) => {
    if (onDelta) composerRewriteCallbacks.set(request.requestId, onDelta);
    try {
      return await invoke<ComposerRewriteResponse>("composer-rewrite", request);
    } finally {
      composerRewriteCallbacks.delete(request.requestId);
    }
  },
  generateComposerMedia: async (request, onProgress) => {
    if (onProgress) composerProgressCallbacks.set(request.requestId, onProgress);
    try {
      return await invoke<ComposerGenerateResponse>("composer-generate", request);
    } finally {
      composerProgressCallbacks.delete(request.requestId);
    }
  },
  cancelComposerRequest: async (requestId) => { await invoke("composer-cancel", requestId); },
  revisePrompt: (sessionId, text, userItemId, expectedRevision, webEnabled, agentRevision, mcpRevision, attachments) =>
    attachments === undefined
      ? invoke("prompt-revise", sessionId, text, userItemId, expectedRevision, webEnabled, agentRevision, mcpRevision)
      : invoke("prompt-revise", sessionId, text, userItemId, expectedRevision, webEnabled, agentRevision, mcpRevision, attachments),
  steer: (request) => invoke("steer", request),
  cancel: (sessionId) => invoke("cancel", sessionId),
  setConfig: (sessionId, configId, value) => invoke("set-config", sessionId, configId, value),
  listThreads: (request) => invoke("threads-list", request),
  renameThread: (threadId, title) => invoke("thread-rename", threadId, title),
  listModels: () => invoke("models-list"),
  setSettings: (settings) => invoke("set-settings", settings),
  setNewChatModel: (accountId, model, thinkingLevel) => invoke("set-new-chat-model", accountId, model, thinkingLevel),
  setCustomInstructions: (instructions) => invoke("set-custom-instructions", instructions),
  accountStatus: () => invoke("account-status"),
  billingStatus: () => invoke("billing-status"),
  creditBilling: (action, accountId) => invoke("credit-billing", action, accountId),
  cryptoOptions: (accountId) => invoke("crypto-options", accountId),
  cryptoPayments: (accountId) => invoke("crypto-payments", accountId),
  cryptoInvoiceAction: (request, accountId) => invoke("crypto-invoice-action", request, accountId),
  createCryptoPayment: (request, accountId) => invoke("create-crypto-payment", request, accountId),
  redeemGiftCode: (code, accountId) => invoke("redeem-gift-code", code, accountId),
  submitFeedback: (request, accountId) => invoke("submit-feedback", request, accountId),
  usageSummary: (accountId, request = {}) => invoke("usage-summary", accountId, request.period ?? "all_time", request.timezone ?? "UTC"),
  apiKeys: (accountId) => invoke("api-keys", accountId),
  createApiKey: (name, accountId) => invoke("api-key-create", name, accountId),
  revokeApiKey: (id, accountId) => invoke("api-key-revoke", id, accountId),
  nativeLoginStart: (methodHint) => invoke("native-login-start", methodHint),
  nativeLoginComplete: (loginId) => invoke("native-login-complete", loginId),
  nativeLoginCancel: (loginId) => invoke("native-login-cancel", loginId),
  openAccountPortal: (section) => invoke("account-open", section),
  announcements: () => invoke("announcements"),
  logout: () => invoke("logout"),
  prewarmSecurity: (modelId, refresh) => refresh ? invoke("security-prewarm", modelId, true) : invoke("security-prewarm", modelId),
  ensureSecurity: (sessionId) => invoke("security-ensure", sessionId),
  verifySecurity: (sessionId, acceptOutdatedTee, modelId) => invoke("security-verify", sessionId, acceptOutdatedTee, modelId),
  compact: (sessionId, focus) => invoke("compact", sessionId, focus),
  deletePreview: (sessionIds) => invoke("delete-preview", sessionIds),
  deleteConfirm: (confirmationToken, sessionIds) => invoke("delete-confirm", confirmationToken, sessionIds),
  resolvePermission: (interactionId, outcome) => invoke("permission-resolve", interactionId, outcome),
  resolveElicitation: (interactionId, outcome) => invoke("elicitation-resolve", interactionId, outcome),
  listCollections: () => invoke("collections-list"),
  createCollection: (name) => invoke("collection-create", name),
  renameCollection: (collectionId, name) => invoke("collection-rename", collectionId, name),
  setCollectionCollapsed: (collectionId, collapsed) => invoke("collection-collapsed", collectionId, collapsed),
  moveCollection: (collectionId, position) => invoke("collection-move", collectionId, position),
  deleteCollection: (collectionId) => invoke("collection-delete", collectionId),
  assignThreadCollection: (threadId, collectionId) => invoke("collection-assign", threadId, collectionId),
  onState: (callback) => {
    stateListeners.add(callback);
    return () => { stateListeners.delete(callback); };
  },
  onStateUpdate: (callback) => {
    updateListeners.set(callback, { whole: false });
    return () => { updateListeners.delete(callback); };
  },
  onInteraction: (callback) => {
    const listener = (_event: unknown, interaction: PendingInteraction) => callback(interaction);
    ipcRenderer.on("agent:interaction", listener);
    return () => ipcRenderer.removeListener("agent:interaction", listener);
  },
};
