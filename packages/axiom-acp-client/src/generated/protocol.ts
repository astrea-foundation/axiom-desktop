/* Generated from protocol/axiom-acp-extension/v0.2/schema.json. Do not edit. */

export type LocalPayloadAction =
  | {
      kind: "get";
    }
  | {
      value: unknown;
      kind: "put";
    }
  | {
      value: unknown;
      /**
       * Normalize/archive without creating the destination (composer merge).
       */
      preview?: boolean;
      kind: "import_legacy";
    }
  | {
      kind: "remove";
    };
export type DesktopMcpAction =
  | {
      kind: "list";
    }
  | {
      server: DesktopMcpServerInput;
      kind: "save";
    }
  | {
      name: string;
      kind: "delete";
    }
  | {
      name: string;
      kind: "test";
    }
  | {
      name: string;
      kind: "connect";
    }
  | {
      name: string;
      kind: "cancel_connect";
    }
  | {
      name: string;
      kind: "disconnect";
    }
  | {
      tools: string[];
      kind: "select";
    }
  | {
      servers: {
        [k: string]: DesktopMcpServerSelection;
      };
      kind: "select_servers";
    }
  | {
      name: string;
      query?: string | null;
      offset?: number | null;
      limit?: number | null;
      kind: "list_tools";
    }
  | {
      name: string;
      prompt: string;
      arguments?: {
        [k: string]: string;
      };
      kind: "get_prompt";
    }
  | {
      servers: DesktopMcpServerInput[];
      kind: "import";
    };
/**
 * Compact per-server selection rule for a thread (scales cleanly to 2,000+ tools).
 */
export type DesktopMcpServerSelection =
  | {
      mode: "all";
    }
  | {
      tools: string[];
      mode: "include";
    }
  | {
      tools: string[];
      mode: "exclude";
    };
export type DesktopAgentPermission = "approve_commands" | "full_access";
export type ThreadLifecycle =
  "ready" | "running" | "waiting_for_approval" | "waiting_for_answer" | "compacting" | "closed";
export type PromptAttachment =
  | {
      name: string;
      text: string;
      kind: "text";
    }
  | {
      name: string;
      image: ImageContent;
      kind: "image";
    }
  | {
      name: string;
      file: FileContent;
      kind: "file";
    };
export type VideoAspectRatio = "1:1" | "16:9" | "9:16" | "4:3" | "3:4" | "3:2" | "2:3";
export type TimelineItemKind = "user_message" | "assistant_message" | "reasoning" | "tool_call" | "plan" | "notice";
export type TimelineItemStatus = "pending" | "in_progress" | "completed" | "cancelled" | "failed" | "interrupted";
export type AccountState = "starting" | "signed_out" | "valid" | "expired" | "unavailable";
export type LoginMethod = "passkey" | "google" | "password" | "ethereum_wallet";
export type AccountPreparationPhase = "checking_sign_in" | "opening_chats" | "decrypting_chats" | "switching_account";
export type StorageMigrationPhase = "encrypting" | "moving_media" | "checking" | "finalizing" | "failed";
/**
 * A finite operation set. Renderers cannot select arbitrary URLs, headers or principals.
 */
export type CreditBillingAction =
  | {
      kind: "summary";
    }
  | {
      kind: "plans";
    }
  | {
      kind: "balance_plan_options";
    }
  | {
      id: string;
      plan_key: string;
      catalog_version: string;
      coverage_end_on: string;
      renewal_consent_version: string;
      renewal_consent_accepted: boolean;
      kind: "purchase_balance_plan";
    }
  | {
      id: string;
      enabled: boolean;
      kind: "set_balance_plan_renewal";
    }
  | {
      kind: "prices";
    }
  | {
      period?: string | null;
      timezone?: string | null;
      allowance_only?: boolean | null;
      kind: "usage";
    }
  | {
      id: string;
      plan_key: string;
      catalog_version: string;
      kind: "checkout";
    }
  | {
      id: string;
      plan_key: string;
      catalog_version: string;
      kind: "change";
    }
  | {
      kind: "portal";
    }
  | {
      id: string;
      kind: "setup_card";
    }
  | {
      kind: "cards";
    }
  | {
      kind: "auto_topup";
    }
  | {
      settings: AutomaticTopupSettings;
      kind: "configure_auto_topup";
    }
  | {
      enabled: boolean;
      kind: "fallback";
    }
  | {
      kind: "operations";
    }
  | {
      id: string;
      kind: "operation";
    }
  | {
      id: string;
      kind: "check";
    }
  | {
      id: string;
      kind: "cancel_topup";
    }
  | {
      kind: "card_options";
    }
  | {
      id: string;
      amount_microusd: number;
      kind: "create_card_payment";
    }
  | {
      kind: "card_payments";
    }
  | {
      id: string;
      kind: "check_card_payment";
    }
  | {
      id: string;
      kind: "cancel_card_payment";
    };
export type CreditBillingResult =
  | {
      kind: "summary";
      value: CreditSummary | null;
      [k: string]: unknown;
    }
  | {
      kind: "plans";
      value: SubscriptionPlans;
      [k: string]: unknown;
    }
  | {
      kind: "balance_plan_options";
      value: BalancePlanOptions | null;
      [k: string]: unknown;
    }
  | {
      kind: "balance_plan_purchase";
      value: BalancePlanPurchase;
      [k: string]: unknown;
    }
  | {
      kind: "balance_plan_renewal";
      value: BalancePlanRenewal;
      [k: string]: unknown;
    }
  | {
      kind: "prices";
      value: CreditPrices;
      [k: string]: unknown;
    }
  | {
      kind: "usage";
      value: CreditUsage;
      [k: string]: unknown;
    }
  | {
      kind: "operation";
      value: BillingOperation;
      [k: string]: unknown;
    }
  | {
      kind: "portal";
      value: BillingPortal;
      [k: string]: unknown;
    }
  | {
      kind: "cards";
      value: SavedBillingCards;
      [k: string]: unknown;
    }
  | {
      kind: "auto_topup";
      value: AutomaticTopup;
      [k: string]: unknown;
    }
  | {
      kind: "operations";
      value: BillingOperation[];
      [k: string]: unknown;
    }
  | {
      kind: "card_options";
      value: CardFundingOptions;
      [k: string]: unknown;
    }
  | {
      kind: "card_payment";
      value: CardFundingPayment;
      [k: string]: unknown;
    }
  | {
      kind: "card_payments";
      value: CardFundingPayment[];
      [k: string]: unknown;
    };
export type CryptoInvoiceAction = "cancel" | "check" | "refresh";
export type SecurityState =
  "unverified" | "verifying" | "unattested_development" | "verified" | "degraded" | "outdated" | "failed";
export type ComposerMediaKind = "image" | "video";
export type ComposerAssetVariant = "full" | "thumbnail";
export type ComposerImageQuality = "fast" | "quality" | "ultra";
export type FeedbackCategory = "bug" | "broken_feature" | "performance" | "ui_ux" | "other";
export type ActivityEvent =
  | {
      turnId?: string | null;
      kind: "active_turn_changed";
      [k: string]: unknown;
    }
  | {
      usage: ContextUsage;
      kind: "context_usage_changed";
      [k: string]: unknown;
    }
  | {
      usage: RequestUsage;
      kind: "request_usage_changed";
      [k: string]: unknown;
    }
  | {
      status: SecurityStatus;
      /**
       * Public report from the locally verified session for this request.
       */
      evidence?: SecurityEvidence | null;
      kind: "security_changed";
      [k: string]: unknown;
    }
  | {
      status: AccountStatus;
      kind: "account_changed";
      [k: string]: unknown;
    }
  | {
      status: BillingStatus;
      kind: "billing_changed";
      [k: string]: unknown;
    }
  | {
      task_id: string;
      state: string;
      kind: "background_task";
      [k: string]: unknown;
    }
  | {
      paths: string[];
      kind: "workspace_changed";
      [k: string]: unknown;
    }
  | {
      phase: CompactionPhase;
      detail?: string | null;
      progress?: CompactionProgress | null;
      kind: "compaction";
      [k: string]: unknown;
    }
  | {
      state: CollectionState;
      kind: "collections_changed";
      [k: string]: unknown;
    }
  | {
      preferences: ProfilePreferences1;
      kind: "profile_preferences_changed";
      [k: string]: unknown;
    }
  | {
      turnId: string;
      kind: "tool_call_drafting";
      [k: string]: unknown;
    };
export type CompactionPhase = "started" | "summarizing" | "replacing_context" | "completed" | "cancelled" | "failed";
export type ExtensionErrorCode =
  | "unsupported_feature"
  | "invalid_request"
  | "invalid_state"
  | "not_found"
  | "conflict"
  | "permission_denied"
  | "authentication_required"
  | "security_verification_failed"
  | "cancelled"
  | "expired"
  | "provider_unavailable"
  | "internal";

/**
 * Schema root used to generate the checked-in language-neutral contract.
 */
export interface ProtocolSchema {
  localPayloadRequest: LocalPayloadRequest;
  localPayloadResponse: LocalPayloadResponse;
  desktopMcpRequest: DesktopMcpRequest;
  desktopMcpResponse: DesktopMcpResponse;
  configureDesktopAgentRequest: ConfigureDesktopAgentRequest;
  configureDesktopAgentResponse: ConfigureDesktopAgentResponse;
  capabilities: ExtensionCapabilities;
  desktopBootstrapRequest: DesktopBootstrapRequest;
  desktopBootstrapResponse: DesktopBootstrapResponse;
  promptMetadata: PromptMetadata;
  sessionCommandRequest: SessionCommandRequest;
  sessionContinuationRequest: SessionContinuationRequest;
  getAttachmentsRequest: GetAttachmentsRequest;
  getAttachmentsResponse: GetAttachmentsResponse;
  regenerateImageRequest: RegenerateImageRequest;
  regenerateImageResponse: RegenerateImageResponse;
  readImageRequest: ReadImageRequest;
  readImageResponse: ReadImageResponse;
  resolveImageRequest: ResolveImageRequest;
  resolveImageResponse: ResolveImageResponse;
  generateVideoRequest: GenerateVideoRequest;
  generateVideoResponse: GenerateVideoResponse;
  regenerateVideoRequest: RegenerateVideoRequest;
  regenerateVideoResponse: RegenerateVideoResponse;
  readVideoRequest: ReadVideoRequest;
  readVideoResponse: ReadVideoResponse;
  directCapabilities: DirectCapabilities;
  deliveryMetadata: DeliveryMetadata;
  listThreadsRequest: ListThreadsRequest;
  listThreadsResponse: ListThreadsResponse;
  renameThreadRequest: RenameThreadRequest;
  renameThreadResponse: RenameThreadResponse;
  getThreadTimelineRequest: GetThreadTimelineRequest;
  getThreadTimelineResponse: GetThreadTimelineResponse;
  deletePreviewRequest: DeletePreviewRequest;
  deletePreviewResponse: DeletePreviewResponse;
  deleteConfirmRequest: DeleteConfirmRequest;
  deleteConfirmResponse: DeleteConfirmResponse;
  listModelsRequest: ListModelsRequest;
  listModelsResponse: ListModelsResponse;
  getProfilePreferencesRequest: GetProfilePreferencesRequest;
  setProfilePreferencesRequest: SetProfilePreferencesRequest;
  profilePreferencesResponse: ProfilePreferencesResponse;
  listCollectionsRequest: ListCollectionsRequest;
  createCollectionRequest: CreateCollectionRequest;
  renameCollectionRequest: RenameCollectionRequest;
  setCollectionCollapsedRequest: SetCollectionCollapsedRequest;
  moveCollectionRequest: MoveCollectionRequest;
  deleteCollectionRequest: DeleteCollectionRequest;
  assignThreadCollectionRequest: AssignThreadCollectionRequest;
  collectionStateResponse: CollectionStateResponse;
  assignThreadCollectionResponse: AssignThreadCollectionResponse;
  accountStatusRequest: AccountStatusRequest;
  accountStatusResponse: AccountStatusResponse;
  nativeLoginStartRequest: NativeLoginStartRequest;
  nativeLoginStartResponse: NativeLoginStartResponse;
  nativeLoginCompleteRequest: NativeLoginCompleteRequest;
  nativeLoginCancelRequest: NativeLoginCancelRequest;
  logoutRequest: LogoutRequest;
  billingStatusRequest: BillingStatusRequest;
  billingStatusResponse: BillingStatusResponse;
  creditBillingRequest: CreditBillingRequest;
  creditBillingResponse: CreditBillingResponse;
  cryptoOptionsRequest: CryptoOptionsRequest;
  cryptoOptionsResponse: CryptoOptionsResponse;
  createCryptoPaymentRequest: CreateCryptoPaymentRequest;
  cryptoPaymentResponse: CryptoPaymentResponse;
  cryptoPaymentsRequest: CryptoPaymentsRequest;
  cryptoInvoiceActionRequest: CryptoInvoiceActionRequest;
  cryptoPaymentsResponse: CryptoPaymentsResponse;
  giftCodeRedeemRequest: GiftCodeRedeemRequest;
  giftCodeRedeemResponse: GiftCodeRedeemResponse;
  usageSummaryRequest: UsageSummaryRequest;
  usageSummaryResponse: UsageSummaryResponse;
  apiKeyListRequest: ApiKeyListRequest;
  apiKeyListResponse: ApiKeyListResponse;
  apiKeyCreateRequest: ApiKeyCreateRequest;
  apiKeyCreatedResponse: ApiKeyCreatedResponse;
  apiKeyRevokeRequest: ApiKeyRevokeRequest;
  apiKeyRevokeResponse: ApiKeyRevokeResponse;
  prewarmSecurityRequest: PrewarmSecurityRequest;
  verifySecurityRequest: VerifySecurityRequest;
  verifySecurityResponse: VerifySecurityResponse;
  compactRequest: CompactRequest;
  compactResponse: CompactResponse;
  steerTurnRequest: SteerTurnRequest;
  steerTurnResponse: SteerTurnResponse;
  composerCapabilitiesRequest: ComposerCapabilitiesRequest;
  composerCapabilitiesResponse: ComposerCapabilitiesResponse;
  listComposerHistoryRequest: ListComposerHistoryRequest;
  listComposerHistoryResponse: ListComposerHistoryResponse;
  readComposerAssetRequest: ReadComposerAssetRequest;
  readComposerAssetResponse: ReadComposerAssetResponse;
  deleteComposerItemRequest: DeleteComposerItemRequest;
  deleteComposerItemResponse: DeleteComposerItemResponse;
  composerRewriteRequest: ComposerRewriteRequest;
  composerRewriteResponse: ComposerRewriteResponse;
  composerRewriteDeltaNotification: ComposerRewriteDeltaNotification;
  composerGenerateRequest: ComposerGenerateRequest;
  composerGenerateResponse: ComposerGenerateResponse;
  composerGenerateProgressNotification: ComposerGenerateProgressNotification;
  composerCancelRequest: ComposerCancelRequest;
  composerCancelResponse: ComposerCancelResponse;
  feedbackSubmitRequest: FeedbackSubmitRequest;
  feedbackSubmitResponse: FeedbackSubmitResponse;
  eventNotification: EventNotification;
  error: ExtensionError;
  metadata: {
    [k: string]: unknown;
  };
  [k: string]: unknown;
}
/**
 * Native-only local persistence. The renderer never receives encryption keys.
 */
export interface LocalPayloadRequest {
  accountId: string;
  id: string;
  action: LocalPayloadAction;
}
export interface LocalPayloadResponse {
  value?: unknown;
  /**
   * Media omitted during an explicit legacy import; authored text is unchanged.
   */
  omittedMedia?: number | null;
}
export interface DesktopMcpRequest {
  threadId?: string | null;
  expectedRevision?: number | null;
  action: DesktopMcpAction;
}
/**
 * Missing remote configuration preserves existing local stdio connections.
 * Environment values, bearer tokens, and secret headers are write-only secrets.
 */
export interface DesktopMcpServerInput {
  name: string;
  displayName?: string | null;
  command?: string;
  args?: string[];
  enabled: boolean;
  /**
   * None preserves existing credentials; an empty map clears them.
   */
  env?: {
    [k: string]: string;
  } | null;
  remote?: McpRemoteConnection | null;
  /**
   * None preserves the saved token; an empty string clears it.
   */
  bearerToken?: string | null;
  /**
   * Write-only remote secret headers stored in the OS credential store.
   * None preserves existing secret headers; an empty map clears them.
   */
  secretHeaders?: {
    [k: string]: string;
  } | null;
  /**
   * Remote tool names explicitly trusted by the user as read-only.
   * None preserves the existing list on edit.
   */
  readOnlyTools?: string[] | null;
  /**
   * Per-call absolute tool timeout in seconds (1..=86400; default 300).
   */
  toolTimeoutSecs?: number | null;
  /**
   * Per-server startup/initialization timeout in seconds (1..=120; default 15).
   */
  startupTimeoutSecs?: number | null;
  /**
   * When true, a connection failure aborts turns that select this server.
   */
  required?: boolean | null;
  /**
   * Explicit absolute working directory for local stdio processes.
   * None preserves existing value; empty string clears back to default.
   */
  cwd?: string | null;
}
/**
 * Public remote connection identity. Secrets never appear in snapshots.
 */
export interface McpRemoteConnection {
  url: string;
  auth?: "none" | "bearer" | "oauth";
  clientId?: string | null;
  clientMetadataUrl?: string | null;
  /**
   * Non-secret static HTTP headers forwarded with every remote MCP request.
   */
  httpHeaders?: {
    [k: string]: string;
  };
  /**
   * Prefer legacy HTTP+SSE transport directly (Streamable HTTP also auto-falls back).
   */
  legacySse?: boolean;
}
export interface DesktopMcpResponse {
  remoteSupported?: boolean;
  v3Supported?: boolean;
  revision: number;
  servers: DesktopMcpServer[];
  selectedTools: string[];
  serverSelections?: {
    [k: string]: DesktopMcpServerSelection;
  };
  toolPage?: DesktopMcpToolPage | null;
  promptText?: string | null;
  [k: string]: unknown;
}
export interface DesktopMcpServer {
  name: string;
  displayName?: string | null;
  command: string;
  args: string[];
  remote?: McpRemoteConnection | null;
  enabled: boolean;
  environmentKeys: string[];
  credentialId?: string | null;
  secretHeaderKeys?: string[];
  secretHeadersCredentialId?: string | null;
  readOnlyTools?: string[];
  toolTimeoutSecs?: number;
  startupTimeoutSecs?: number;
  required?: boolean;
  cwd?: string | null;
  /**
   * Total discovered tools in the encrypted catalog (may exceed inline `tools` when paginated).
   */
  toolCount?: number;
  tools: DesktopMcpTool[];
  prompts?: DesktopMcpPrompt[];
  supportsResources?: boolean;
  transportUsed?: string | null;
  catalogStale?: boolean;
  status: string;
  error?: string | null;
  /**
   * Bounded, redacted stderr diagnostics from the most recent local test failure.
   */
  diagnostics?: string | null;
  [k: string]: unknown;
}
export interface DesktopMcpTool {
  name: string;
  remoteName?: string | null;
  description: string;
  schemaHash: string;
  [k: string]: unknown;
}
export interface DesktopMcpPrompt {
  name: string;
  description?: string | null;
  arguments?: DesktopMcpPromptArgument[];
  [k: string]: unknown;
}
export interface DesktopMcpPromptArgument {
  name: string;
  description?: string | null;
  required?: boolean;
  [k: string]: unknown;
}
export interface DesktopMcpToolPage {
  serverName: string;
  total: number;
  offset: number;
  nextOffset?: number | null;
  tools: DesktopMcpTool[];
  [k: string]: unknown;
}
export interface ConfigureDesktopAgentRequest {
  threadId: string;
  expectedRevision: number;
  enabled: boolean;
  permission: DesktopAgentPermission;
  /**
   * None resets to the application-owned per-thread directory. A custom
   * directory must be an absolute, existing directory on this machine.
   */
  workingDirectory?: string | null;
}
export interface ConfigureDesktopAgentResponse {
  thread: ThreadSummary;
  agent: DesktopAgentSettings;
  [k: string]: unknown;
}
export interface ThreadSummary {
  threadId: string;
  title?: string | null;
  cwd: string;
  origin: string;
  profile: string;
  selectedModel?: string | null;
  thinkingLevel: string;
  lifecycle: ThreadLifecycle;
  archived: boolean;
  revision: number;
  lastTimelineSequence: number;
  createdAt: string;
  updatedAt: string;
  /**
   * Latest actual message activity, absent for message-free threads.
   */
  lastMessageAt?: string | null;
  /**
   * Latest user submission. Streaming output does not advance sidebar order.
   */
  lastUserMessageAt?: string | null;
  [k: string]: unknown;
}
export interface DesktopAgentSettings {
  enabled: boolean;
  permission: DesktopAgentPermission;
  workingDirectory: string;
  defaultWorkingDirectory: string;
  usesDefaultDirectory: boolean;
  revision: number;
}
export interface ExtensionCapabilities {
  protocolVersion: string;
  features: FeatureVersions;
  runtimeInstanceId?: string | null;
  [k: string]: unknown;
}
export interface FeatureVersions {
  desktopChat?: number;
  desktopAgent?: number;
  desktopMcp?: number;
  /**
   * Account-bound encrypted local drafts and outbox data. Version 2 adds
   * transactional, omission-tolerant legacy browser import.
   */
  localPayload?: number;
  threadCatalog?: number;
  timeline?: number;
  modelCatalog?: number;
  profilePreferences?: number;
  collections?: number;
  account?: number;
  billing?: number;
  usage?: number;
  securityEvidence?: number;
  webConsent?: number;
  /**
   * Version 2 exposes one image tool automatically for vision models.
   */
  imageGeneration?: number;
  /**
   * Metadata-only image presentation with account-scoped on-demand reads.
   * Version 2 adds conversation-local image ID resolution.
   */
  imageResources?: number;
  /**
   * Conversation-local attested video generation and regeneration.
   */
  videoGeneration?: number;
  /**
   * Metadata-only video presentation with account-scoped on-demand MP4 reads.
   */
  videoResources?: number;
  steering?: number;
  /**
   * Version 2 adds `replaceAttachments` to revise prompts with updated files/images.
   */
  messageRevision?: number;
  attachments?: number;
  excludePreviousAttachments?: number;
  compaction?: number;
  /**
   * Version 2 adds display-only tool-call drafting activity.
   */
  activity?: number;
  /**
   * Explicit application command invocation; prompt text stays literal.
   */
  commandInvocation?: number;
  /**
   * Retry/Continue without submitting a visible user message.
   */
  sessionContinuation?: number;
  /**
   * Standalone composer mode for image/video generation and prompt rewriting.
   */
  composer?: number;
  /**
   * Authenticated user feedback and problem report submission.
   */
  feedback?: number;
  [k: string]: unknown;
}
export interface DesktopBootstrapRequest {
  [k: string]: unknown;
}
export interface DesktopBootstrapResponse {
  /**
   * Stable front-end identifier selected when the sidecar was launched.
   */
  frontend: string;
  /**
   * Canonical parent of application-owned, per-thread desktop workspaces.
   */
  chatCwd?: string | null;
  /**
   * Default permission profile for a new desktop chat (Agent starts off).
   */
  permissionProfile: string;
  newThreadSettings: ProfilePreferences;
  [k: string]: unknown;
}
/**
 * Settings `AxiomCLI` will apply to the next thread. On a clean profile the
 * thinking level is `medium`; afterward these are the last-used values.
 */
export interface ProfilePreferences {
  model?: string | null;
  thinkingLevel: string;
  customInstructions?: string | null;
  updatedAt: string;
  [k: string]: unknown;
}
/**
 * Metadata Axiom Desktop attaches beneath the standard ACP `_meta.axiom`
 * namespace when submitting a user message.
 */
export interface PromptMetadata {
  clientItemId: string;
  /**
   * Explicit per-message desktop consent to external web tools. Never
   * inherited from an earlier turn, saved thread, or permission profile.
   */
  webEnabled?: boolean;
  /**
   * Omit prior file uploads from this turn. Current uploads, images,
   * text and previous answers remain. Does not delete saved history.
   */
  excludePreviousAttachments?: boolean | null;
  /**
   * Bind queued input to the exact locally approved Agent configuration.
   */
  agentRevision?: number | null;
  mcpRevision?: number | null;
  /**
   * Replace local history starting at this user message before the normal
   * native E2EE turn. Never interpreted by the hosted backend.
   */
  revision?: PromptRevision | null;
  attachments?: PromptAttachment[];
  [k: string]: unknown;
}
export interface PromptRevision {
  userItemId: string;
  expectedRevision: number;
  /**
   * When true, use the attachments supplied with this prompt (including an
   * empty list to remove all attachments) instead of copying the original
   * message's stored attachments.
   */
  replaceAttachments?: boolean;
}
export interface ImageContent {
  mimeType: string;
  /**
   * Canonical base64, without a data-URL prefix. Remote URLs are not images.
   */
  data: string;
}
/**
 * Original file bytes. Extraction belongs to the attested provider, not Axiom.
 */
export interface FileContent {
  name: string;
  mimeType: string;
  data: string;
}
/**
 * Application controls selected explicitly by the client. Never infer this
 * request from ordinary pasted or submitted prompt text.
 */
export interface SessionCommandRequest {
  sessionId: string;
  /**
   * A slash command selected intentionally, such as `/thinking high`.
   */
  command: string;
}
/**
 * Resume the existing model history using a native application instruction.
 */
export interface SessionContinuationRequest {
  sessionId: string;
  webEnabled: boolean;
  agentRevision: number;
  mcpRevision?: number | null;
}
export interface GetAttachmentsRequest {
  threadId: string;
  userItemId: string;
  [k: string]: unknown;
}
export interface GetAttachmentsResponse {
  attachments: PromptAttachment[];
  [k: string]: unknown;
}
export interface RegenerateImageRequest {
  threadId: string;
  callId: string;
}
export interface RegenerateImageResponse {
  callId: string;
  [k: string]: unknown;
}
export interface ReadImageRequest {
  threadId: string;
  callId: string;
  sha256: string;
}
export interface ReadImageResponse {
  data: string;
  mimeType: string;
  width: number;
  height: number;
  sha256: string;
  [k: string]: unknown;
}
/**
 * Read one conversation-local image by the exact `img_…` ID that image tools
 * accept, so a client can show what `view_image` inspected or which references
 * an image request used. IDs never resolve across threads or accounts.
 */
export interface ResolveImageRequest {
  threadId: string;
  imageId: string;
}
export interface ResolveImageResponse {
  imageId: string;
  /**
   * `uploaded`, `generated` or `edited`.
   */
  origin: string;
  name: string;
  data: string;
  mimeType: string;
  [k: string]: unknown;
}
export interface GenerateVideoRequest {
  threadId: string;
  prompt: string;
  referenceImageIds: string[];
  openingReferenceId?: string | null;
  aspectRatio?: VideoAspectRatio | null;
}
export interface GenerateVideoResponse {
  callId: string;
  [k: string]: unknown;
}
export interface RegenerateVideoRequest {
  threadId: string;
  callId: string;
}
export interface RegenerateVideoResponse {
  callId: string;
  [k: string]: unknown;
}
export interface ReadVideoRequest {
  threadId: string;
  callId: string;
  sha256: string;
}
export interface ReadVideoResponse {
  data: string;
  mimeType: string;
  width: number;
  height: number;
  frames: number;
  fps: number;
  sha256: string;
  [k: string]: unknown;
}
/**
 * Live capabilities of the installed or publisher-updated Direct worker.
 */
export interface DirectCapabilities {
  chat?: boolean;
  imageGeneration?: boolean;
  videoGeneration?: boolean;
  videoAspectRatios?: VideoAspectRatio[];
  videoPriceMicrousd?: number | null;
  videoPriceVersion?: string | null;
  [k: string]: unknown;
}
/**
 * Durable identity attached beneath `_meta.axiom` on standard ACP
 * notifications. Content still belongs exclusively to standard ACP; this
 * metadata lets a client reconcile it with an authoritative timeline page.
 */
export interface DeliveryMetadata {
  threadRevision: number;
  lastTimelineSequence: number;
  /**
   * Latest actual message activity; operational updates do not advance it.
   */
  lastMessageAt?: string | null;
  /**
   * Latest user submission. Streaming output does not advance sidebar order.
   */
  lastUserMessageAt?: string | null;
  timelineItemId?: string | null;
  clientItemId?: string | null;
  [k: string]: unknown;
}
export interface ListThreadsRequest {
  query?: string | null;
  includeArchived?: boolean;
  limit?: number | null;
  /**
   * Opaque cursor returned by the previous page.
   */
  cursor?: string | null;
  [k: string]: unknown;
}
export interface ListThreadsResponse {
  threads: ThreadSummary[];
  nextCursor?: string | null;
  [k: string]: unknown;
}
export interface RenameThreadRequest {
  threadId: string;
  title: string;
  [k: string]: unknown;
}
export interface RenameThreadResponse {
  thread: ThreadSummary;
  [k: string]: unknown;
}
export interface GetThreadTimelineRequest {
  threadId: string;
  afterSequence?: number | null;
  afterRequestId?: string | null;
  limit?: number | null;
  [k: string]: unknown;
}
export interface GetThreadTimelineResponse {
  thread: ThreadSummary;
  desktopAgent?: DesktopAgentSettings | null;
  /**
   * Active durable turn, including when a client missed its start event.
   */
  activeTurnId?: string | null;
  contextUsage?: ContextUsage | null;
  requestUsage?: RequestUsage[];
  items: TimelineItem[];
  nextCursor?: number | null;
  nextRequestUsageCursor?: string | null;
  [k: string]: unknown;
}
/**
 * Last provider-reported conversation request, not a measurement of the next
 * request or a cumulative billing total. Auxiliary title/compaction requests
 * never replace this report. Limits describe the model used by that request.
 */
export interface ContextUsage {
  inputTokens: number;
  outputTokens: number;
  modelId: string;
  reportedAt: string;
  contextWindowTokens?: number | null;
  autoCompactThresholdTokens?: number | null;
  [k: string]: unknown;
}
/**
 * Decimal strings remain exact in JavaScript, on disk, and over ACP.
 * A settled charge does not imply an authenticated/complete model response.
 */
export interface RequestUsage {
  requestId: string;
  modelId: string;
  providerId: string;
  billingModel?: RequestBillingModel | null;
  contextWindowTokens?: number | null;
  autoCompactThresholdTokens?: number | null;
  turnId?: string | null;
  purpose?: "conversation" | "title" | "compaction";
  state?: "running" | "completed" | "failed" | "cancelled";
  completeness?: "unknown" | "live" | "final" | "partial";
  inputTokens?: string | null;
  cachedInputTokens?: string | null;
  outputTokens?: string | null;
  reasoningTokens?: string | null;
  imagePixels?: string | null;
  imageSteps?: string | null;
  inputImagePixels?: string | null;
  costMicrousd?: string | null;
  settled?: boolean;
  responseVerified?: boolean;
  startedAtMs?: string;
  finishedAtMs?: string | null;
  errorCode?: string | null;
  finishReason?: string | null;
  [k: string]: unknown;
}
/**
 * The model used for billing attribution when it differs from the worker model.
 */
export interface RequestBillingModel {
  providerId: string;
  modelId: string;
  modelName: string;
  [k: string]: unknown;
}
export interface TimelineItem {
  id: string;
  threadId: string;
  turnId?: string | null;
  sequence: number;
  kind: TimelineItemKind;
  status: TimelineItemStatus;
  clientItemId?: string | null;
  externalId?: string | null;
  content: string;
  metadata: unknown;
  createdAt: string;
  updatedAt: string;
  [k: string]: unknown;
}
export interface DeletePreviewRequest {
  threadIds: string[];
  [k: string]: unknown;
}
export interface DeletePreviewResponse {
  confirmationToken: string;
  expiresAtUnixSeconds: number;
  threads: ThreadSummary[];
  [k: string]: unknown;
}
export interface DeleteConfirmRequest {
  confirmationToken: string;
  threadIds: string[];
  [k: string]: unknown;
}
export interface DeleteConfirmResponse {
  deleted: number;
  [k: string]: unknown;
}
export interface ListModelsRequest {
  [k: string]: unknown;
}
export interface ListModelsResponse {
  models: ModelInfo[];
  /**
   * Offerings whose provider is temporarily unavailable. Clients show them
   * greyed out and must not select them; they are never in `models`.
   */
  unavailableModels?: ModelInfo[];
  /**
   * Live Direct media capabilities from the verified baseline or signed update.
   */
  directCapabilities?: DirectCapabilities | null;
  [k: string]: unknown;
}
export interface ModelInfo {
  id: string;
  label: string;
  shortLabel: string;
  providerId: string;
  providerLabel: string;
  upstreamModel: string;
  thinkingLevels: string[];
  contextWindowTokens: number;
  maxOutputTokens: number;
  supportsImages?: boolean;
  fileMimeTypes?: string[];
  autoCompactThresholdTokens: number;
  inputPriceMicrousdPerMillionTokens?: number | null;
  outputPriceMicrousdPerMillionTokens?: number | null;
  /**
   * Catalog tags, sorted by position then ID.
   */
  tags?: ModelTag[];
  [k: string]: unknown;
}
/**
 * Backend-curated model label. Tags filter and annotate model lists, and the
 * native runtime uses the `uncensored` tag to select the uncensored image
 * adapter. Tags never affect routing, pricing, attestation or availability.
 */
export interface ModelTag {
  id: string;
  label: string;
  /**
   * Color vocabulary for model tags.
   */
  tone?: "gray" | "green" | "blue" | "violet" | "amber" | "pink" | "orange" | "teal" | "red";
  position?: number;
  [k: string]: unknown;
}
export interface GetProfilePreferencesRequest {
  [k: string]: unknown;
}
export interface SetProfilePreferencesRequest {
  model?: string | null;
  thinkingLevel?: string | null;
  /**
   * Additional user instructions appended for newly created chats.
   * `Some("")` clears saved instructions; `None` leaves them unchanged.
   */
  customInstructions?: string | null;
  [k: string]: unknown;
}
export interface ProfilePreferencesResponse {
  preferences: ProfilePreferences1;
  [k: string]: unknown;
}
export interface ProfilePreferences1 {
  model?: string | null;
  thinkingLevel: string;
  customInstructions?: string | null;
  updatedAt: string;
  [k: string]: unknown;
}
export interface ListCollectionsRequest {
  [k: string]: unknown;
}
export interface CreateCollectionRequest {
  name: string;
  [k: string]: unknown;
}
export interface RenameCollectionRequest {
  collectionId: string;
  name: string;
  [k: string]: unknown;
}
export interface SetCollectionCollapsedRequest {
  collectionId: string;
  collapsed: boolean;
  [k: string]: unknown;
}
export interface MoveCollectionRequest {
  collectionId: string;
  position: number;
  [k: string]: unknown;
}
export interface DeleteCollectionRequest {
  collectionId: string;
  [k: string]: unknown;
}
export interface AssignThreadCollectionRequest {
  threadId: string;
  collectionId?: string | null;
  [k: string]: unknown;
}
export interface CollectionStateResponse {
  state: CollectionState;
  [k: string]: unknown;
}
export interface CollectionState {
  revision: number;
  collections: Collection[];
  [k: string]: unknown;
}
export interface Collection {
  id: string;
  name: string;
  collapsed: boolean;
  position: number;
  threadIds: string[];
  createdAt: string;
  updatedAt: string;
  [k: string]: unknown;
}
export interface AssignThreadCollectionResponse {
  state: CollectionState;
  threadRevision: number;
  lastTimelineSequence: number;
  [k: string]: unknown;
}
export interface AccountStatusRequest {
  [k: string]: unknown;
}
export interface AccountStatusResponse {
  status: AccountStatus;
  [k: string]: unknown;
}
export interface AccountStatus {
  /**
   * Monotonic within one agent runtime. Clients must ignore account states
   * whose revision is not newer than the state they already applied.
   */
  revision: number;
  state: AccountState;
  account?: AccountProfile | null;
  session?: NativeSession | null;
  detail?: string | null;
  /**
   * Current native preparation work; never inferred from an error string.
   */
  preparationPhase?: AccountPreparationPhase | null;
  /**
   * Local storage work must finish before this account becomes usable.
   */
  storageMigration?: StorageMigrationProgress | null;
  /**
   * With `unavailable`: this account's store and open sessions are still in
   * use because only the check failed. Absent when the failure left no
   * usable account context; clients must then discard the previous one.
   */
  retainedAccountId?: string | null;
  [k: string]: unknown;
}
export interface AccountProfile {
  id: string;
  displayName?: string | null;
  avatarUrl?: string | null;
  verifiedEmail?: string | null;
  linkedMethods: LoginMethod[];
  [k: string]: unknown;
}
export interface NativeSession {
  expiresAt: string;
  credentialStore: string;
  [k: string]: unknown;
}
export interface StorageMigrationProgress {
  phase: StorageMigrationPhase;
  /**
   * Counts describe this phase only; omitted for indivisible database work.
   */
  completed?: number | null;
  total?: number | null;
  [k: string]: unknown;
}
export interface NativeLoginStartRequest {
  methodHint?: LoginMethod | null;
  [k: string]: unknown;
}
export interface NativeLoginStartResponse {
  login: NativeLoginState;
  [k: string]: unknown;
}
export interface NativeLoginState {
  loginId: string;
  userCode: string;
  authorizationUrl: string;
  browserOpened: boolean;
  expiresAt: string;
  [k: string]: unknown;
}
export interface NativeLoginCompleteRequest {
  loginId: string;
  [k: string]: unknown;
}
export interface NativeLoginCancelRequest {
  loginId: string;
  [k: string]: unknown;
}
export interface LogoutRequest {
  [k: string]: unknown;
}
export interface BillingStatusRequest {
  [k: string]: unknown;
}
export interface BillingStatusResponse {
  status: BillingStatus;
  [k: string]: unknown;
}
export interface BillingStatus {
  /**
   * Monotonic within one agent runtime; clients ignore older projections.
   */
  revision: number;
  postedMicrousd: number;
  availableMicrousd: number;
  ledgerSequence: number;
  trialMicrousd: number;
  trialGrantedMicrousd?: number | null;
  paidMicrousd: number;
  paymentReviewRequired?: boolean;
  currency: string;
  paymentAccount?: PaymentAccount | null;
  zecUsdQuote?: ZecUsdQuote | null;
  trialCapacity?: TrialCapacity | null;
  [k: string]: unknown;
}
/**
 * Payment-service values remain exact decimal strings across Rust/ACP/JS.
 * Nested fields retain the backend's `snake_case` HTTP contract.
 */
export interface PaymentAccount {
  network: string;
  asset: string;
  conversion_status: string;
  valuation_enabled?: boolean;
  state: string;
  address?: string | null;
  payment_uri?: string | null;
  monitoring_status: string;
  required_confirmations?: string | null;
  confirmed_zatoshis: string;
  confirming_zatoshis: string;
  review_required: boolean;
  deposits: DepositReceipt[];
}
export interface DepositReceipt {
  id: string;
  amount_zatoshis: string;
  state: string;
  object_version: string;
  confirmations: string;
  required_confirmations: string;
  review_required: boolean;
  observed_at: string;
  valuation_status?: string | null;
  credit_microusd?: string | null;
  price_microusd_per_zec?: string | null;
  price_source?: string | null;
  priced_at?: string | null;
}
/**
 * Indicative live market price; deposit credit uses its confirmation-time rate.
 */
export interface ZecUsdQuote {
  price_microusd_per_zec: string;
  source: string;
  as_of: string;
  expires_at: string;
}
export interface TrialCapacity {
  available: boolean;
  capacity_microusd: number;
  spent_microusd: string;
  retry_at?: string | null;
}
export interface CreditBillingRequest {
  action: CreditBillingAction;
}
export interface AutomaticTopupSettings {
  enabled: boolean;
  version: string;
  threshold_units: string;
  amount_cents: number;
  monthly_cap_cents: number;
  payment_method_id?: string | null;
  consent_version: string;
  consent_accepted: boolean;
}
export interface CreditBillingResponse {
  result: CreditBillingResult;
}
export interface CreditSummary {
  format: string;
  enabled: boolean;
  scale: string;
  revision: string;
  policy_version: string;
  reference_microusd_per_credit: number;
  default_multiplier_ppm: number;
  paid_fallback: boolean;
  payment_review_required: boolean;
  purchased: PurchasedCredits;
  trial: TrialCredits;
  allowance: WeeklyCredits;
  subscription?: CreditSubscription | null;
  capabilities: CreditCapabilities;
}
export interface PurchasedCredits {
  currency: string;
  scale: string;
  posted_units: string;
  held_units: string;
  available_units: string;
}
export interface TrialCredits {
  posted_units: string;
  held_units: string;
}
export interface WeeklyCredits {
  limit_units: string;
  remaining_units: string;
  held_units: string;
  generation?: string | null;
  resets_at?: string | null;
  effective_until?: string | null;
}
export interface CreditSubscription {
  id: string;
  plan_key: string;
  amount_cents: number;
  weekly_units: string;
  state: string;
  paid_through_at?: string | null;
  cancel_at_period_end: boolean;
  pending_plan_key?: string | null;
}
export interface CreditCapabilities {
  subscriptions: boolean;
  auto_topup: boolean;
  card: boolean;
  crypto: boolean;
  admin: boolean;
}
export interface SubscriptionPlans {
  enabled: boolean;
  currency: string;
  billing_interval: string;
  allowance_interval_days: number;
  plans: SubscriptionPlan[];
}
export interface SubscriptionPlan {
  key: string;
  name: string;
  amount_cents: number;
  weekly_units: string;
  version: string;
}
export interface BalancePlanOptions {
  suspended_renewal?: SuspendedRenewal | null;
  catalog: SubscriptionPlans;
  balance_subscription_id?: string | null;
  renewal_consent_version: string;
  renewal_authorized: boolean;
  renewal_failure?: string | null;
  coverage_end_on?: string | null;
  completion_reserved_units: string;
}
export interface SuspendedRenewal {
  subscription_id: string;
  plan_key: string;
  amount_cents: number;
  weekly_units: string;
  paid_through_at: string;
  can_resume: boolean;
  coverage_end_on: string;
}
export interface BalancePlanPurchase {
  id: string;
  subscription_id: string;
  plan_key: string;
  amount_cents: number;
  period_start: string;
  period_end: string;
}
export interface BalancePlanRenewal {
  id: string;
  enabled: boolean;
  paid_through_at: string;
}
export interface CreditPrices {
  scale: string;
  reference_microusd_per_credit: number;
  default_version: string;
  default_multiplier_ppm: number;
  overrides: CreditModelPrice[];
}
export interface CreditModelPrice {
  provider: string;
  model_id: string;
  version: string;
  multiplier_ppm: number;
}
export interface CreditUsage {
  period: string;
  scale: string;
  total_units: string;
  allocation: CreditUsageAllocation;
  models: CreditModelUsage[];
  purchased: PurchasedUsage;
}
export interface CreditUsageAllocation {
  subscription_units: string;
  trial_units: string;
}
export interface CreditModelUsage {
  provider: string;
  model_id: string;
  units: string;
}
export interface PurchasedUsage {
  currency: string;
  scale: string;
  total_units: string;
  models: CreditModelUsage[];
}
export interface BillingOperation {
  id: string;
  kind: string;
  state: string;
  url?: string | null;
  amount_cents: number;
  card?: SavedBillingCard | null;
  created_at: string;
}
export interface SavedBillingCard {
  id: string;
  brand: string;
  last4: string;
  exp_month: number;
  exp_year: number;
}
export interface BillingPortal {
  url: string;
}
export interface SavedBillingCards {
  cards: SavedBillingCard[];
}
export interface AutomaticTopup {
  currency: string;
  scale: string;
  available: boolean;
  enabled: boolean;
  version: string;
  threshold_units: string;
  amount_cents: number;
  monthly_cap_cents: number;
  payment_method_id?: string | null;
  paused_reason?: string | null;
  cap_month: string;
  used_cents: number;
  consent_version: string;
}
export interface CardFundingOptions {
  enabled: boolean;
  currency: string;
  min_amount_microusd: number;
  max_amount_microusd: number;
}
export interface CardFundingPayment {
  id: string;
  amount_microusd: number;
  credited_microusd: number;
  refunded_microusd: number;
  status: string;
  checkout_url?: string | null;
  expires_at: string;
  created_at: string;
  review_required: boolean;
  cancel_requested: boolean;
}
export interface CryptoOptionsRequest {
  includeMinimums?: boolean | null;
}
export interface CryptoOptionsResponse {
  options: CryptoOptions;
  [k: string]: unknown;
}
export interface CryptoOptions {
  enabled: boolean;
  zcash_discount_bps: number;
  min_amount_microusd: number;
  max_amount_microusd: number;
  currencies: CryptoCurrency[];
}
/**
 * Independent funding contract; billing/status remains compatible with older clients.
 */
export interface CryptoCurrency {
  code: string;
  name: string;
  network: string;
  min_amount_microusd?: number | null;
}
export interface CreateCryptoPaymentRequest {
  id: string;
  amountMicrousd: number;
  payCurrency: string;
}
export interface CryptoPaymentResponse {
  payment: CryptoPayment;
  [k: string]: unknown;
}
export interface CryptoPayment {
  id: string;
  quote_id?: string | null;
  invoice_expires_at?: string | null;
  active?: boolean | null;
  status: string;
  amount_microusd: number;
  credited_microusd: number;
  pay_currency: string;
  pay_amount?: string | null;
  pay_address?: string | null;
  payin_extra_id?: string | null;
  expires_at?: string | null;
  review_required: boolean;
  created_at: string;
}
export interface CryptoPaymentsRequest {
  [k: string]: unknown;
}
export interface CryptoInvoiceActionRequest {
  invoiceId: string;
  action: CryptoInvoiceAction;
  id?: string | null;
  previousQuoteId?: string | null;
}
export interface CryptoPaymentsResponse {
  payments: CryptoPayment[];
  [k: string]: unknown;
}
export interface GiftCodeRedeemRequest {
  code: string;
}
export interface GiftCodeRedeemResponse {
  creditedMicrousd: number;
  alreadyRedeemed: boolean;
  status: BillingStatus;
  [k: string]: unknown;
}
export interface UsageSummaryRequest {
  period?: "week" | "month" | "all_time";
  /**
   * IANA timezone for calendar boundaries. Omitted clients retain UTC/all-time behavior.
   */
  timezone?: string | null;
  [k: string]: unknown;
}
export interface UsageSummaryResponse {
  summary: UsageSummary;
  [k: string]: unknown;
}
export interface UsageSummary {
  period: string;
  totalCostMicrousd: string;
  models: ModelSpend[];
  [k: string]: unknown;
}
export interface ModelSpend {
  provider: string;
  modelId?: string | null;
  modelName?: string | null;
  /**
   * Exact USD millionths; never an IEEE-754 amount.
   */
  costMicrousd: string;
  [k: string]: unknown;
}
export interface ApiKeyListRequest {
  [k: string]: unknown;
}
export interface ApiKeyListResponse {
  keys: ApiKeyRecord[];
}
export interface ApiKeyRecord {
  id: string;
  name: string;
  scopes: string[];
  createdAt: string;
  lastUsedAt?: string | null;
  expiresAt?: string | null;
  revokedAt?: string | null;
  usageStartedAt: string;
  usage: ApiKeyUsage;
}
export interface ApiKeyUsage {
  requestCount: string;
  inputTokens: string;
  cachedInputTokens: string;
  outputTokens: string;
  costMicrousd: string;
}
export interface ApiKeyCreateRequest {
  name: string;
}
export interface ApiKeyCreatedResponse {
  key: ApiKeyRecord;
  token: string;
  [k: string]: unknown;
}
export interface ApiKeyRevokeRequest {
  id: string;
}
export interface ApiKeyRevokeResponse {
  [k: string]: unknown;
}
/**
 * Model-only warmup: no thread, prompt, inference, or implicit consent.
 */
export interface PrewarmSecurityRequest {
  modelId: string;
  refresh?: boolean;
  [k: string]: unknown;
}
export interface VerifySecurityRequest {
  threadId: string;
  acceptOutdatedTee?: boolean;
  modelId?: string | null;
  [k: string]: unknown;
}
export interface VerifySecurityResponse {
  evidence?: SecurityEvidence | null;
  status: SecurityStatus;
  [k: string]: unknown;
}
export interface SecurityEvidence {
  status: SecurityStatus;
  providerId: string;
  modelId: string;
  attestationProtocol: string;
  e2eeProtocol: string;
  e2eeEncryptionVersion: number;
  trustPolicyVersion: string;
  verifiedAtUnixSeconds: number;
  /**
   * Relay lease generation, when the provider protocol uses relay leases.
   */
  attestationGeneration?: number | null;
  hardExpiresAtUnixSeconds: number;
  modelKeyFingerprint: string;
  tlsSpkiFingerprint?: string | null;
  checks: EvidenceCheck[];
  providerClaims: EvidenceClaim[];
  workloadManifest?: string | null;
  [k: string]: unknown;
}
export interface SecurityStatus {
  state: SecurityState;
  detail?: string | null;
  [k: string]: unknown;
}
export interface EvidenceCheck {
  name: string;
  passed: boolean;
  detail: string;
  [k: string]: unknown;
}
export interface EvidenceClaim {
  name: string;
  value: string;
  [k: string]: unknown;
}
export interface CompactRequest {
  threadId: string;
  focus?: string | null;
  [k: string]: unknown;
}
export interface CompactResponse {
  messagesBefore: number;
  [k: string]: unknown;
}
export interface SteerTurnRequest {
  agentRevision?: number | null;
  threadId: string;
  expectedTurnId: string;
  clientItemId: string;
  text: string;
  webEnabled: boolean;
}
export interface SteerTurnResponse {
  turnId: string;
  clientItemId: string;
  [k: string]: unknown;
}
export interface ComposerCapabilitiesRequest {}
export interface ComposerCapabilitiesResponse {
  imageGeneration: boolean;
  imageAspectRatios?: string[];
  imagePriceMicrousd?: number | null;
  imageQualityModes?: boolean;
  imageUltraEnabled?: boolean;
  imageMicrousdPerMegapixelStep?: number | null;
  videoGeneration: boolean;
  videoAspectRatios?: string[];
  videoDurationSeconds?: number | null;
  videoDurationsSeconds?: number[];
  videoPriceMicrousd?: number | null;
  videoPriceMicrousdPerSecond?: number | null;
  [k: string]: unknown;
}
export interface ListComposerHistoryRequest {
  limit?: number | null;
  cursor?: string | null;
}
export interface ListComposerHistoryResponse {
  items: ComposerHistoryItem[];
  nextCursor?: string | null;
  totalCount?: number | null;
  [k: string]: unknown;
}
export interface ComposerHistoryItem {
  id: string;
  kind: ComposerMediaKind;
  prompt: string;
  aspectRatio: string;
  mimeType: string;
  width: number;
  height: number;
  frames?: number | null;
  fps?: number | null;
  sha256: string;
  createdAt: number;
  [k: string]: unknown;
}
export interface ReadComposerAssetRequest {
  itemId: string;
  sha256: string;
  variant?: ComposerAssetVariant | null;
}
export interface ReadComposerAssetResponse {
  data: string;
  mimeType: string;
  width: number;
  height: number;
  frames?: number | null;
  fps?: number | null;
  sha256: string;
  variant?: ComposerAssetVariant | null;
  [k: string]: unknown;
}
export interface DeleteComposerItemRequest {
  itemId: string;
}
export interface DeleteComposerItemResponse {
  deleted: boolean;
  [k: string]: unknown;
}
export interface ComposerRewriteRequest {
  requestId: string;
  kind: ComposerMediaKind;
  prompt: string;
  modelId: string;
  aspectRatio: string;
  referenceCount: number;
  references?: ComposerReferenceImage[];
}
export interface ComposerReferenceImage {
  name: string;
  mimeType: string;
  data: string;
}
export interface ComposerRewriteResponse {
  text: string;
  [k: string]: unknown;
}
export interface ComposerRewriteDeltaNotification {
  requestId: string;
  text: string;
  [k: string]: unknown;
}
export interface ComposerGenerateRequest {
  requestId: string;
  kind: ComposerMediaKind;
  prompt: string;
  aspectRatio: string;
  references?: ComposerReferenceImage[];
  modelId?: string | null;
  imageQuality?: ComposerImageQuality | null;
  videoDurationSeconds?: number | null;
}
export interface ComposerGenerateResponse {
  item: ComposerHistoryItem;
  [k: string]: unknown;
}
export interface ComposerGenerateProgressNotification {
  requestId: string;
  stage: string;
  percent: number;
  queuePosition?: number | null;
  queueEstimatedWaitSeconds?: number | null;
  [k: string]: unknown;
}
export interface ComposerCancelRequest {
  requestId: string;
}
export interface ComposerCancelResponse {
  cancelled: boolean;
  [k: string]: unknown;
}
export interface FeedbackSubmitRequest {
  category: FeedbackCategory;
  title?: string | null;
  description: string;
  includeDiagnostics?: boolean;
  diagnostics?: FeedbackDiagnostics | null;
}
export interface FeedbackDiagnostics {
  appVersion?: string | null;
  os?: string | null;
  arch?: string | null;
  browserFamily?: string | null;
  locale?: string | null;
  modelId?: string | null;
  errorCode?: string | null;
  surfaceContext?: string | null;
}
export interface FeedbackSubmitResponse {
  id: string;
  status: string;
  [k: string]: unknown;
}
export interface EventNotification {
  runtimeInstanceId: string;
  sessionId?: string | null;
  sequence: number;
  /**
   * RFC 3339 time recorded by `AxiomCLI` when the outward event was created.
   */
  occurredAt: string;
  correlationId?: string | null;
  threadRevision?: number | null;
  lastTimelineSequence?: number | null;
  event: ActivityEvent;
  [k: string]: unknown;
}
/**
 * Live work counters, independent of billable request usage. Streamed text and
 * reasoning are estimates until the provider supplies an output-token count.
 */
export interface CompactionProgress {
  completed: number;
  total: number;
  generatedTokens: number;
  estimated: boolean;
  [k: string]: unknown;
}
export interface ExtensionError {
  code: ExtensionErrorCode;
  message: string;
  retryable: boolean;
  correlationId?: string | null;
  [k: string]: unknown;
}
