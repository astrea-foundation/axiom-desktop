import { ipcRenderer } from "electron";
import { AgentStateImages } from "./agent-state-images";
import type { AgentImagePacket, AgentStatePacket, AgentStateUpdate, AgentVideoPacket } from "../shared/agent-state";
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
  ListComposerHistoryResponse,
  ListModelsResponse,
  ListThreadsRequest,
  ListThreadsResponse,
  LoginMethod,
  NativeLoginStartResponse,
  PendingInteraction,
  PermissionOutcome,
  PromptResult,
  ReadComposerAssetResponse,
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
  desktopMcp: (request: DesktopMcpRequest) => Promise<DesktopMcpResponse>;
  configureDesktopAgent: (request: ConfigureDesktopAgentRequest) => Promise<ConfigureDesktopAgentResponse>;
  chooseWorkingDirectory: (current?: string) => Promise<string | null>;
  loadChat: (sessionId: string) => Promise<SessionStartResult>;
  // Deliberately distinct from the legacy prompt API: a hot-reloaded renderer
  // must never send through a preload/main process that ignores Web consent.
  promptWithWebConsent: (sessionId: string, text: string, clientItemId: string, webEnabled: boolean, agentRevision?: number, mcpRevision?: number) => Promise<PromptResult>;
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
  listComposerHistory?: () => Promise<ListComposerHistoryResponse>;
  loadComposerAsset?: (itemId: string, sha256: string) => Promise<{ url: string; mimeType: string; width: number; height: number; frames?: number; fps?: number }>;
  readComposerAssetBytes?: (itemId: string, sha256: string) => Promise<{ bytes: Uint8Array; mimeType: string }>;
  releaseComposerAsset?: (itemId: string, sha256: string) => void;
  deleteComposerItem?: (itemId: string) => Promise<DeleteComposerItemResponse>;
  rewriteComposerPrompt?: (request: ComposerRewriteRequest, onDelta?: (text: string) => void) => Promise<ComposerRewriteResponse>;
  generateComposerMedia?: (request: ComposerGenerateRequest, onProgress?: (progress: ComposerGenerateProgressNotification) => void) => Promise<ComposerGenerateResponse>;
  cancelComposerRequest?: (requestId: string) => Promise<void>;
  revisePrompt: (sessionId: string, text: string, userItemId: string, expectedRevision: number, webEnabled: boolean, agentRevision: number, mcpRevision?: number) => Promise<PromptResult>;
  steer: (request: SteerTurnRequest) => Promise<SteerTurnResponse>;
  cancel: (sessionId: string) => Promise<void>;
  setConfig: (sessionId: string, configId: string, value: string) => Promise<void>;
  listThreads: (request?: ListThreadsRequest) => Promise<ListThreadsResponse>;
  renameThread: (threadId: string, title: string) => Promise<RenameThreadResponse>;
  listModels: () => Promise<ListModelsResponse>;
  setSettings: (settings: ThreadSettingsRequest) => Promise<ThreadSettingsResult>;
  accountStatus: () => Promise<AccountStatusResponse>;
  billingStatus: () => Promise<BillingStatusResponse>;
  creditBilling?: (action: CreditBillingAction, accountId: string) => Promise<CreditBillingResponse>;
  cryptoOptions: (accountId: string) => Promise<CryptoOptionsResponse>;
  cryptoPayments: (accountId: string) => Promise<CryptoPaymentsResponse>;
  cryptoInvoiceAction: (request: CryptoInvoiceActionRequest, accountId: string) => Promise<CryptoPaymentResponse>;
  createCryptoPayment: (request: CreateCryptoPaymentRequest, accountId: string) => Promise<CryptoPaymentResponse>;
  redeemGiftCode: (code: string, accountId: string) => Promise<GiftCodeRedeemResponse>;
  usageSummary: (accountId: string, request?: UsageSummaryRequest) => Promise<UsageSummaryResponse>;
  apiKeys: (accountId: string) => Promise<ApiKeyListResponse>;
  createApiKey: (name: string, accountId: string) => Promise<ApiKeyCreatedResponse>;
  revokeApiKey: (id: string, accountId: string) => Promise<ApiKeyRevokeResponse>;
  nativeLoginStart: (methodHint?: LoginMethod) => Promise<NativeLoginStartResponse>;
  nativeLoginComplete: (loginId: string) => Promise<AccountStatusResponse>;
  nativeLoginCancel: (loginId: string) => Promise<AccountStatusResponse>;
  openAccountPortal: (section?: "subscriptions") => Promise<void>;
  logout: () => Promise<AccountStatusResponse>;
  prewarmSecurity: (modelId: string) => Promise<VerifySecurityResponse>;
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
  onStateUpdate?: (callback: (update: AgentStateUpdate) => void) => () => void;
  onInteraction: (callback: (interaction: PendingInteraction) => void) => () => void;
}

function invoke<T>(method: string, ...args: unknown[]): Promise<T> {
  return ipcRenderer.invoke(`agent:${method}`, ...args) as Promise<T>;
}

const stateImages = new AgentStateImages();
const composerAssetUrls = new Map<string, { url: string; blob: Blob; mimeType: string; width: number; height: number; frames?: number; fps?: number; refs: number }>();
const composerAssetLoads = new Map<string, Promise<{ url: string; mimeType: string; width: number; height: number; frames?: number; fps?: number }>>();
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
let snapshot: Promise<void> | null = null;
function acceptState(packet: AgentStatePacket): ClientState | null {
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
  if (stateImages.needsSnapshot) requestSnapshot();
  return state;
}
// A reload or a missed packet leaves patches without their base. Ask main for
// the whole projection; patches that arrive meanwhile wait and apply after it.
function requestSnapshot(): void {
  if (snapshot) return;
  snapshot = invoke<AgentStatePacket>("state").then((packet) => { acceptState(packet); }, () => undefined)
    .finally(() => { snapshot = null; });
}

ipcRenderer.on("agent:state-changed", (_event, packet: AgentStatePacket) => { acceptState(packet); });
window.addEventListener("unload", () => { stateImages.dispose(); disposeComposerAssets(); }, { once: true });

export const agentApi: AgentApi = {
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
  desktopMcp: (request) => invoke("desktop-mcp", request),
  configureDesktopAgent: (request) => invoke("desktop-agent-configure", request),
  chooseWorkingDirectory: (current) => invoke("working-directory-choose", current),
  loadChat: (sessionId) => invoke("chat-load", sessionId),
  promptWithWebConsent: (sessionId, text, clientItemId, webEnabled, agentRevision = 0, mcpRevision) => invoke("prompt-with-agent-context", sessionId, text, clientItemId, webEnabled, agentRevision, mcpRevision),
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
  listComposerHistory: () => invoke("composer-history"),
  loadComposerAsset: async (itemId, sha256) => {
    const key = `${localEpoch}:${itemId}:${sha256}`;
    const existing = composerAssetUrls.get(key);
    if (existing) {
      existing.refs++;
      return { url: existing.url, mimeType: existing.mimeType, width: existing.width, height: existing.height, frames: existing.frames, fps: existing.fps };
    }
    let pending = composerAssetLoads.get(key);
    if (!pending) {
      const epoch = localEpoch;
      const created = invoke<ReadComposerAssetResponse>("composer-read-asset", itemId, sha256).then((asset) => {
        if (epoch !== localEpoch) throw new Error("Account changed");
        const binary = atob(asset.data);
        const bytes = new Uint8Array(binary.length);
        for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
        const blob = new Blob([bytes], { type: asset.mimeType });
        const url = URL.createObjectURL(blob);
        bytes.fill(0);
        const frames = asset.frames ?? undefined;
        const fps = asset.fps ?? undefined;
        const entry = { url, blob, mimeType: asset.mimeType, width: asset.width, height: asset.height, frames, fps, refs: 0 };
        composerAssetUrls.set(key, entry);
        return { url, mimeType: asset.mimeType, width: asset.width, height: asset.height, frames, fps };
      }).finally(() => { composerAssetLoads.delete(key); });
      composerAssetLoads.set(key, created);
      pending = created;
    }
    const loaded = await pending;
    const entry = composerAssetUrls.get(key);
    if (entry) entry.refs++;
    return loaded;
  },
  readComposerAssetBytes: async (itemId, sha256) => {
    const key = `${localEpoch}:${itemId}:${sha256}`;
    const existing = composerAssetUrls.get(key);
    if (existing) {
      return { bytes: new Uint8Array(await existing.blob.arrayBuffer()), mimeType: existing.mimeType };
    }
    const epoch = localEpoch;
    const asset = await invoke<ReadComposerAssetResponse>("composer-read-asset", itemId, sha256);
    if (epoch !== localEpoch) throw new Error("Account changed");
    const binary = atob(asset.data);
    const bytes = new Uint8Array(binary.length);
    for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
    return { bytes, mimeType: asset.mimeType };
  },
  releaseComposerAsset: (itemId, sha256) => {
    const key = `${localEpoch}:${itemId}:${sha256}`;
    const entry = composerAssetUrls.get(key);
    if (!entry) return;
    entry.refs--;
    if (entry.refs <= 0) {
      URL.revokeObjectURL(entry.url);
      composerAssetUrls.delete(key);
    }
  },
  deleteComposerItem: (itemId) => invoke("composer-delete", itemId),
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
  revisePrompt: (sessionId, text, userItemId, expectedRevision, webEnabled, agentRevision, mcpRevision) => invoke("prompt-revise", sessionId, text, userItemId, expectedRevision, webEnabled, agentRevision, mcpRevision),
  steer: (request) => invoke("steer", request),
  cancel: (sessionId) => invoke("cancel", sessionId),
  setConfig: (sessionId, configId, value) => invoke("set-config", sessionId, configId, value),
  listThreads: (request) => invoke("threads-list", request),
  renameThread: (threadId, title) => invoke("thread-rename", threadId, title),
  listModels: () => invoke("models-list"),
  setSettings: (settings) => invoke("set-settings", settings),
  accountStatus: () => invoke("account-status"),
  billingStatus: () => invoke("billing-status"),
  creditBilling: (action, accountId) => invoke("credit-billing", action, accountId),
  cryptoOptions: (accountId) => invoke("crypto-options", accountId),
  cryptoPayments: (accountId) => invoke("crypto-payments", accountId),
  cryptoInvoiceAction: (request, accountId) => invoke("crypto-invoice-action", request, accountId),
  createCryptoPayment: (request, accountId) => invoke("create-crypto-payment", request, accountId),
  redeemGiftCode: (code, accountId) => invoke("redeem-gift-code", code, accountId),
  usageSummary: (accountId, request = {}) => invoke("usage-summary", accountId, request.period ?? "all_time", request.timezone ?? "UTC"),
  apiKeys: (accountId) => invoke("api-keys", accountId),
  createApiKey: (name, accountId) => invoke("api-key-create", name, accountId),
  revokeApiKey: (id, accountId) => invoke("api-key-revoke", id, accountId),
  nativeLoginStart: (methodHint) => invoke("native-login-start", methodHint),
  nativeLoginComplete: (loginId) => invoke("native-login-complete", loginId),
  nativeLoginCancel: (loginId) => invoke("native-login-cancel", loginId),
  openAccountPortal: (section) => invoke("account-open", section),
  logout: () => invoke("logout"),
  prewarmSecurity: (modelId) => invoke("security-prewarm", modelId),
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
