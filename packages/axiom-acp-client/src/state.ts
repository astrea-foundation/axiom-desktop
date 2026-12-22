import { deepStrictEqual } from "node:assert";
import { EventEmitter } from "node:events";
import type { ToolActivity as ViewToolActivity } from "@axiom/chat-core/viewTypes";
import { ProtocolError } from "./errors.js";
import { publicSecurityEvidence } from "./security-evidence.js";
import { stateSnapshot } from "./state-snapshot.js";
import type {
  AccountStatus,
  ActivityEvent,
  BillingStatus,
  CollectionState,
  ContextUsage,
  RequestUsage,
  DeliveryMetadata,
  EventNotification,
  GetThreadTimelineResponse,
  DesktopAgentSettings,
  ConfigureDesktopAgentResponse,
  DesktopMcpResponse,
  ProfilePreferences,
  SecurityStatus,
  SecurityEvidence,
  ThreadSummary,
  TimelineItem as DurableTimelineItem,
} from "./generated/protocol.js";
import type { PendingInteraction, SessionConfigOption, SessionMode } from "./types.js";

export type ToolActivity = {
  mcpSource?: { server: string; destination?: string | null };
  started?: boolean;
  callId: string;
  name?: string;
  title: string;
  kind: string;
  status: string;
  input: unknown;
  content: unknown[];
  locations: unknown[];
  imageProgress?: ViewToolActivity["imageProgress"];
  videoProgress?: ViewToolActivity["videoProgress"];
};

export type ClientTimelineItem = {
  id: string;
  turnId?: string;
  clientItemId?: string;
  sequence?: number;
  kind: "user" | "assistant" | "reasoning" | "tool" | "plan" | "activity" | "error";
  text: string;
  status?: string;
  reasoningStartedAtMs?: number;
  reasoningDurationMs?: number;
  /// True only when the authoritative durable item carries evidence that its
  /// exact terminal provider response was verified. Session preflight state
  /// is deliberately not promoted to this per-response claim.
  terminalVerified?: boolean;
  finishReason?: string;
  raw?: unknown;
  tool?: ToolActivity;
};

export interface ThreadSettings {
  model: string;
  thinkingLevel: string;
  permissionProfile: string;
}

export interface ClientSessionState {
  sessionId: string;
  title: string | null;
  cwd: string;
  /**
   * The native runtime has created or loaded this session, so it accepts
   * prompts. Saved history or an early update alone never makes it true.
   */
  loaded?: boolean;
  settings: ThreadSettings | null;
  security: SecurityStatus | null;
  /** Public report from the actual verified session or preflight; never terminal receipt proof. */
  securityEvidence?: SecurityEvidence | null;
  securityVerificationPending?: boolean;
  securityVerificationError?: string | null;
  contextUsage?: ContextUsage | null;
  requestUsage?: RequestUsage[];
  compaction?: { completed: number; total: number; generatedTokens: number; estimated: boolean } | null;
  modes: SessionMode[];
  currentModeId: string | null;
  configOptions: SessionConfigOption[];
  timeline: ClientTimelineItem[];
  interactions: PendingInteraction[];
  running: boolean;
  activeTurnId?: string | null;
  /** Turn whose model output is currently writing a tool call; display-only. */
  toolCallDraftTurnId?: string | null;
  desktopAgent?: DesktopAgentSettings | null;
  desktopMcp?: Pick<DesktopMcpResponse, "revision" | "selectedTools" | "serverSelections"> | null;
  needsResync: boolean;
  threadRevision: number;
  lastTimelineSequence: number;
  lastMessageAt?: string | null;
  lastUserMessageAt?: string | null;
}

export interface ClientState {
  imageGenerationAvailable?: boolean;
  mcp?: DesktopMcpResponse | null;
  connected: boolean;
  runtimeInstanceId: string | null;
  lastSequence: number;
  sessions: Record<string, ClientSessionState>;
  catalog: ThreadSummary[];
  collections: CollectionState;
  preferences: ProfilePreferences | null;
  account: AccountStatus | null;
  billing: (BillingStatus & { credits?: import("@axiom/chat-core/creditBalances").CreditBalanceSummary | null }) | null;
  diagnostic: string;
  error: string | null;
}

/** Accompanies every "change" emission so consumers can skip untouched sessions. */
export interface StateChange {
  /** The emitting store; revisions are comparable only for one source. */
  source: object;
  /** Consecutive per source: this emission follows `revision - 1`. */
  revision: number;
  /** Sessions that may differ from the previous emission; null means any of them. */
  sessions: string[] | null;
}

export interface ExtensionEventResult {
  threadId: string | null;
  fullResync: boolean;
}

function emptySession(sessionId: string, cwd = ""): ClientSessionState {
  return {
    sessionId,
    title: null,
    cwd,
    loaded: false,
    settings: null,
    security: null,
    contextUsage: null,
    requestUsage: [],
    modes: [],
    currentModeId: null,
    configOptions: [],
    timeline: [],
    interactions: [],
    running: false,
    needsResync: false,
    threadRevision: 0,
    lastTimelineSequence: 0,
    lastMessageAt: null,
    lastUserMessageAt: null,
  };
}

function textFromContent(value: unknown): string {
  if (!value || typeof value !== "object") return "";
  const record = value as Record<string, unknown>;
  if (typeof record.text === "string") return record.text;
  if (record.content && typeof record.content === "object") {
    const content = record.content as Record<string, unknown>;
    if (typeof content.text === "string") return content.text;
  }
  return "";
}

function object(value: unknown): Record<string, unknown> | null {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? value as Record<string, unknown>
    : null;
}

function timestampMs(value: unknown): number | undefined {
  const timestamp = typeof value === "string" ? Date.parse(value) : NaN;
  return Number.isFinite(timestamp) ? timestamp : undefined;
}

function deliveryMetadata(record: Record<string, unknown>, update: Record<string, unknown>): DeliveryMetadata | null {
  const topMeta = object(record._meta);
  const updateMeta = object(update._meta);
  const contentMeta = object(object(update.content)?._meta);
  const candidate = object(topMeta?.axiom) ?? object(updateMeta?.axiom) ?? object(contentMeta?.axiom);
  if (!candidate) return null;
  if (typeof candidate.threadRevision !== "number" || typeof candidate.lastTimelineSequence !== "number") {
    return null;
  }
  return candidate as DeliveryMetadata;
}

function mcpSource(value: unknown): ToolActivity["mcpSource"] {
  const source = object(value);
  if (typeof source?.server !== "string" || source.server.length > 128) return undefined;
  if (source.destination == null) return { server: source.server, destination: null };
  if (typeof source.destination !== "string" || source.destination.length > 4096) return undefined;
  try {
    const url = new URL(source.destination);
    if (!["http:", "https:"].includes(url.protocol) || url.username || url.password || url.search || url.hash) return undefined;
    return { server: source.server, destination: url.href };
  } catch { return undefined; }
}

function mediaProgress(
  value: unknown,
  previous?: ToolActivity["videoProgress"],
  queue = object(value)?.queue,
): ToolActivity["videoProgress"] {
  const progress = object(value);
  const stages = ["queued", "generating", "finishing"] as const;
  const stage = progress?.stage;
  const percent = progress?.percent;
  if (!stages.includes(stage as typeof stages[number]) || typeof percent !== "number" || !Number.isInteger(percent)
    || percent < 0 || percent > 99 || (stage === "queued" && percent !== 0) || (stage === "finishing" && percent !== 99)
    || (previous && (percent < previous.percent || stages.indexOf(stage as typeof stages[number]) < stages.indexOf(previous.stage)))) return previous;
  if (stage !== "queued") return { stage: stage as typeof stages[number], percent };
  const estimate = object(queue);
  const position = typeof estimate?.position === "number" && Number.isSafeInteger(estimate.position) && estimate.position >= 1
    ? estimate.position : undefined;
  const seconds = estimate?.estimatedWaitSeconds;
  const estimatedWaitSeconds = typeof seconds === "number" && Number.isSafeInteger(seconds) && seconds > 0
    ? seconds : undefined;
  return position !== undefined || estimatedWaitSeconds !== undefined
    ? {
        stage: "queued",
        percent: 0,
        queue: {
          ...(position !== undefined ? { position } : {}),
          ...(estimatedWaitSeconds !== undefined ? { estimatedWaitSeconds } : {}),
        },
      }
    : { stage: "queued", percent: 0 };
}

function mergeTool(
  previous: ToolActivity | undefined,
  callId: string,
  update: Record<string, unknown>,
): ToolActivity {
  const imageRes = object(object(update.rawOutput)?.imageResource);
  const videoRes = object(object(update.rawOutput)?.videoResource);
  const content = imageRes ? [{ type: "image", mimeType: imageRes.mimeType, width: imageRes.width, height: imageRes.height,
    imageResource: { callId: imageRes.callId, sha256: imageRes.sha256,
      ...(imageRes.providerId === "chutes" ? { providerId: "chutes" } : {}) } }]
    : videoRes ? [{ type: "video", mimeType: videoRes.mimeType, width: videoRes.width, height: videoRes.height,
      frames: videoRes.frames, fps: videoRes.fps,
      videoResource: { callId: videoRes.callId, sha256: videoRes.sha256,
        ...(typeof videoRes.providerId === "string" ? { providerId: videoRes.providerId } : {}) } }]
    : Array.isArray(update.content) ? update.content : [];
  const locations = Array.isArray(update.locations) ? update.locations : [];
  return {
    callId,
    mcpSource: mcpSource(object(update._meta)?.axiomMcpSource) ?? previous?.mcpSource,
    started: update.status === "in_progress" ? true : previous?.started ?? false,
    name: typeof update.title === "string" && /(?:^|(?: \u00b7|:) )[a-z][a-z0-9_]*$/.test(update.title)
      ? update.title.split(/(?: \u00b7|:) /).at(-1) : previous?.name,
    title: typeof update.title === "string" ? update.title : (previous?.title ?? "Tool activity"),
    kind: typeof update.kind === "string" ? update.kind : (previous?.kind ?? "other"),
    status: typeof update.status === "string" ? update.status : (previous?.status ?? "pending"),
    input: update.rawInput ?? previous?.input ?? null,
    content: content.length > 0 ? [
      ...(["generate", "generate_image", "edit_image", "generate_video"].includes(previous?.name ?? "") ? previous!.content.filter(entry => {
        const block = object(entry); const nested = object(block?.content) ?? block;
        return (nested?.type === "image" || nested?.type === "video") && !content.some(item => JSON.stringify(item) === JSON.stringify(entry));
      }) : []), ...content,
    ] : (previous?.content ?? []),
    locations: locations.length > 0 ? locations : (previous?.locations ?? []),
    imageProgress: mediaProgress(object(update.rawOutput)?.imageProgress, previous?.imageProgress),
    videoProgress: mediaProgress(object(update.rawOutput)?.videoProgress, previous?.videoProgress),
  };
}

function durableTool(item: DurableTimelineItem): ToolActivity {
  const metadata = object(item.metadata) ?? {};
  const content = Array.isArray(metadata.content) ? [...metadata.content] : [];
  // Background lifecycle rows store their failure reason in state, including in older threads.
  const text = item.content || (item.status === "failed" && metadata.name === "background_process"
    && typeof metadata.state === "string" ? metadata.state : "");
  if (text && !content.some((entry) => textFromContent(entry) === text)) {
    content.push({ type: "text", text });
  }
  const locations = Array.isArray(metadata.locations)
    ? metadata.locations
    : Array.isArray(metadata.files)
      ? metadata.files
      : [];
  return {
    callId: item.externalId ?? item.id,
    mcpSource: mcpSource(metadata.mcp_source),
    started: typeof metadata.started === "boolean" ? metadata.started : undefined,
    name: typeof metadata.name === "string" ? metadata.name : undefined,
    title: typeof metadata.title === "string"
      ? metadata.title
      : typeof metadata.name === "string"
        ? metadata.name
        : "Tool activity",
    kind: typeof metadata.kind === "string" ? metadata.kind : "other",
    status: item.status,
    input: metadata.arguments ?? metadata.input ?? null,
    content,
    locations,
    imageProgress: mediaProgress(metadata.image_progress, undefined, metadata.image_queue),
    videoProgress: mediaProgress(metadata.video_progress, undefined, metadata.video_queue),
  };
}

function fromDurable(item: DurableTimelineItem): ClientTimelineItem {
  const clientItemId = item.clientItemId ?? undefined;
  const metadata = object(item.metadata) ?? {};
  const terminalVerified = metadata.terminalVerified === true
    || metadata.terminal_verified === true;
  switch (item.kind) {
    case "user_message":
      return { id: item.id, turnId: item.turnId ?? undefined, clientItemId, sequence: item.sequence, kind: "user", text: item.content, status: item.status, raw: item };
    case "assistant_message":
      return { id: item.id, turnId: item.turnId ?? undefined, sequence: item.sequence, kind: "assistant", text: item.content, status: item.status, terminalVerified, finishReason: typeof metadata.finish_reason === "string" ? metadata.finish_reason : undefined, raw: item };
    case "reasoning": {
      const reasoningStartedAtMs = timestampMs(item.createdAt);
      const lastDeltaAt = timestampMs(metadata.last_reasoning_delta_at);
      const reasoningDurationMs = lastDeltaAt !== undefined && reasoningStartedAtMs !== undefined
        ? Math.max(0, lastDeltaAt - reasoningStartedAtMs) : undefined;
      return { id: item.id, turnId: item.turnId ?? undefined, sequence: item.sequence, kind: "reasoning",
        text: item.content, status: item.status, reasoningStartedAtMs, reasoningDurationMs, terminalVerified,
        finishReason: typeof metadata.finish_reason === "string" ? metadata.finish_reason : undefined, raw: item };
    }
    case "tool_call": {
      const tool = durableTool(item);
      return { id: item.id, turnId: item.turnId ?? undefined, sequence: item.sequence, kind: "tool", text: tool.title, status: item.status, raw: item, tool };
    }
    case "plan":
      return { id: item.id, turnId: item.turnId ?? undefined, sequence: item.sequence, kind: "plan", text: item.content || "Plan updated", status: item.status, raw: item };
    case "notice":
      return { id: item.id, turnId: item.turnId ?? undefined, sequence: item.sequence, kind: item.status === "failed" ? "error" : "activity", text: item.content, status: item.status, raw: item };
    default:
      // Timeline pages are durable state. Preserve an additive item kind as a
      // generic activity instead of dropping it (or inserting `undefined`).
      return {
        id: item.id,
        turnId: item.turnId ?? undefined,
        clientItemId,
        sequence: item.sequence,
        kind: item.status === "failed" ? "error" : "activity",
        text: item.content || `Unsupported timeline item: ${String(item.kind)}`,
        status: item.status,
        raw: item,
      };
  }
}

function messageTurnId(itemId: string, kind: ClientTimelineItem["kind"]): string | undefined {
  const prefix = kind === "assistant"
    ? "assistant:"
    : kind === "reasoning"
      ? "reasoning:"
      : kind === "user"
        ? "user:"
        : "";
  if (!prefix || !itemId.startsWith(prefix) || itemId.length === prefix.length) return undefined;
  return itemId.slice(prefix.length);
}

function settingsFromThread(thread: ThreadSummary): ThreadSettings {
  return {
    model: thread.selectedModel ?? "",
    thinkingLevel: thread.thinkingLevel,
    permissionProfile: thread.profile,
  };
}

function deepFreeze<T>(value: T, seen = new WeakSet<object>()): T {
  if (value === null || typeof value !== "object" || seen.has(value) || Object.isFrozen(value)) return value;
  seen.add(value);
  for (const item of Object.values(value)) deepFreeze(item, seen);
  return Object.freeze(value);
}

export class AxiomStateStore extends EventEmitter {
  /** Tests set this: every shared view is checked against a complete copy and frozen. */
  static verifyViews = false;
  private accountContextGeneration = 0;
  // `snapshot()` returns one immutable view that shares every session untouched
  // since the previous view. `stale` names sessions whose view must be copied
  // again; `pending` names those changed since the last emission (null = all).
  private view: ClientState | null = null;
  private viewDirty = true;
  private stale: Set<string> | null = null;
  private pending: Set<string> | null = null;
  private emitScheduled = false;
  private emitRevision = 0;
  private securityContexts = new WeakMap<ClientSessionState, object>();
  // Text already included by either a stream update or an authoritative page.
  private textRevisions = new Map<string, number>();
  private value: ClientState = {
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

  /**
   * Immutable view of the current state. Callers must not mutate it: sessions
   * that did not change are the same objects in consecutive views.
   */
  snapshot(): ClientState {
    if (!this.viewDirty && this.view) return this.view;
    const previous = this.view, stale = this.stale;
    let next: ClientState;
    if (!previous || stale === null) next = stateSnapshot(this.value);
    else {
      const sessions: Record<string, ClientSessionState> = {};
      for (const [id, session] of Object.entries(this.value.sessions)) {
        const shared = stale.has(id) ? undefined : previous.sessions[id];
        Object.defineProperty(sessions, id, { value: shared ?? stateSnapshot(session), enumerable: true, writable: true, configurable: true });
      }
      next = {} as ClientState;
      for (const [key, item] of Object.entries(this.value)) {
        Object.defineProperty(next, key, { value: key === "sessions" ? sessions : stateSnapshot(item), enumerable: true, writable: true, configurable: true });
      }
    }
    if (AxiomStateStore.verifyViews) {
      deepStrictEqual(next, stateSnapshot(this.value), "shared state view diverged from the store");
      deepFreeze(next);
    }
    this.view = next;
    this.viewDirty = false;
    this.stale = new Set();
    return next;
  }

  /** Publish any coalesced change now. Call before an event that depends on it. */
  flush(): void {
    if (!this.emitScheduled) return;
    this.emitScheduled = false;
    const sessions = this.pending ? [...this.pending] : null;
    this.pending = new Set();
    this.emit("change", this.snapshot(), { source: this, revision: ++this.emitRevision, sessions } satisfies StateChange);
  }

  accountContextToken(): number {
    return this.accountContextGeneration;
  }

  /** Bind the local process identity before exposing a connected client.
   * This is initialization metadata, not an activity event: never advance the
   * event sequence or reset account/security state to manufacture this binding.
   * Notifications can race the initialize response, so an already observed
   * identity must agree and its sequence must remain intact. */
  initializeRuntime(runtimeInstanceId: unknown): void {
    if (typeof runtimeInstanceId !== "string" || !runtimeInstanceId
      || runtimeInstanceId.length > 128 || /[\s\u0000-\u001f\u007f]/u.test(runtimeInstanceId)) {
      throw new ProtocolError("AstreaAI CLI returned an invalid runtime identity during initialization");
    }
    if (this.value.runtimeInstanceId !== null && this.value.runtimeInstanceId !== runtimeInstanceId) {
      throw new ProtocolError("AstreaAI CLI initialization runtime identity disagrees with its events");
    }
    this.value.runtimeInstanceId = runtimeInstanceId;
    this.touch([]);
    // setConnected publishes this together with readiness after the client
    // finishes negotiation; subscribers never see connected with a null ID.
  }

  setConnected(connected: boolean, error: string | null = null): void {
    if (!connected) {
      for (const session of Object.values(this.value.sessions)) this.invalidateSecurity(session);
    }
    this.value.connected = connected;
    this.value.error = error;
    this.changed(connected ? [] : undefined);
    // Connection identity is never deferred behind later work.
    this.flush();
  }

  setDiagnostic(diagnostic: string): void {
    this.value.diagnostic = diagnostic;
    this.changed([]);
  }

  setImageGenerationAvailable(available: boolean): void {
    this.value.imageGenerationAvailable = available;
    this.touch([]);
  }

  // A different model, removed/reloaded session, account or runtime gets a new
  // identity, including an A -> B -> A model switch while a request is pending.
  securityContextToken(sessionId: string): object | null {
    const session = this.value.sessions[sessionId];
    if (!session) return null;
    let token = this.securityContexts.get(session);
    if (!token) this.securityContexts.set(session, token = {});
    return token;
  }

  setSecurityVerification(sessionId: string, update: {
    pending: boolean; evidence?: SecurityEvidence | null; error?: string | null; status?: SecurityStatus;
  }): void {
    const session = this.value.sessions[sessionId];
    if (!session) return;
    session.securityVerificationPending = update.pending;
    session.securityVerificationError = update.error ?? null;
    if (update.evidence !== undefined) session.securityEvidence = update.evidence;
    if (update.status) session.security = update.status;
    this.changed([sessionId]);
  }

  private invalidateSecurity(session: ClientSessionState): void {
    this.securityContexts.delete(session);
    session.security = { state: "unverified" };
    session.securityEvidence = null;
    session.securityVerificationPending = false;
    session.securityVerificationError = null;
  }

  setAccount(account: AccountStatus): void {
    if (!this.applyAccount(account)) return;
    this.changed();
    // Account context is published atomically, before any later request.
    this.flush();
  }

  setAccountUnavailable(detail: string, expectedRevision?: number): boolean {
    const current = this.value.account;
    if (expectedRevision !== undefined && current && current.revision !== expectedRevision) return false;
    if (current?.state === "valid") return false;
    const revision = current?.revision ?? 0;
    this.value.account = { revision, state: "unavailable", detail };
    this.changed();
    this.flush();
    return true;
  }

  private applyAccount(account: AccountStatus): boolean {
    const current = this.value.account;
    if (current && account.revision <= current.revision) return false;
    if (account.state === "unavailable" && account.retainedAccountId
      && current?.state === "valid" && current.account?.id === account.retainedAccountId) {
      // Only this check failed. The native store and sessions of the confirmed
      // account are still open, so everything shown for it stays valid.
      this.value.account = { ...current, revision: account.revision };
      return true;
    }
    const previousAccountId = this.value.account?.account?.id ?? null;
    const nextAccountId = account.state === "valid" ? account.account?.id ?? null : null;
    if (previousAccountId !== nextAccountId) {
      // Account context is one atomic replacement. No thread, optimistic
      // timeline item, collection, preference, security state, or stale error
      // from the previous account survives this publication.
      this.value.mcp = null;
      this.value.sessions = {};
      this.textRevisions.clear();
      this.value.catalog = [];
      this.value.collections = { revision: 0, collections: [] };
      this.value.preferences = null;
      this.value.billing = null;
      this.value.error = null;
      this.accountContextGeneration += 1;
    }
    this.value.account = account;
    return true;
  }

  setCollections(collections: CollectionState): void {
    if (collections.revision >= this.value.collections.revision) this.value.collections = collections;
    this.changed([]);
  }

  setPreferences(preferences: ProfilePreferences): void {
    this.value.preferences = preferences;
    this.changed([]);
  }

  setBilling(status: BillingStatus): void {
    if (this.value.billing && status.revision <= this.value.billing.revision) return;
    if (this.value.billing && status.ledgerSequence < this.value.billing.ledgerSequence) return;
    this.value.billing = { ...status, ...(this.value.billing?.credits ? {credits: this.value.billing.credits} : {}) };
    this.changed([]);
  }

  setCreditBalances(summary: import("@axiom/chat-core/creditBalances").CreditBalanceSummary | null): void {
    if (!this.value.billing) return;
    if (summary && this.value.billing.credits && BigInt(summary.revision) < BigInt(this.value.billing.credits.revision)) return;
    this.value.billing = { ...this.value.billing, credits: summary };
    this.changed([]);
  }

  /** Record a session that the native runtime has created or loaded. */
  addSession(sessionId: string, cwd: string): ClientSessionState {
    const session = (this.value.sessions[sessionId] ??= emptySession(sessionId, cwd));
    if (cwd) session.cwd = cwd;
    session.loaded = true;
    this.changed([sessionId]);
    return session;
  }

  isLoaded(sessionId: string): boolean {
    return this.value.sessions[sessionId]?.loaded === true;
  }

  /** The native runtime no longer knows this session; it must be loaded again. */
  markUnloaded(sessionId: string): void {
    const session = this.value.sessions[sessionId];
    if (!session?.loaded) return;
    session.loaded = false;
    this.changed([sessionId]);
  }

  removeSession(sessionId: string): void {
    delete this.value.sessions[sessionId];
    this.textRevisions.delete(sessionId);
    this.changed([sessionId]);
  }

  setCatalog(catalog: ThreadSummary[]): void {
    this.value.catalog = catalog;
    for (const thread of catalog) {
      if (this.value.sessions[thread.threadId]) this.applyThreadSummary(thread);
    }
    this.changed();
  }

  /** Advance a listed thread's revision without opening the thread. */
  advanceListedRevision(threadId: string, revision: number, lastTimelineSequence: number): void {
    const listed = this.value.catalog.find((entry) => entry.threadId === threadId);
    if (!listed || revision <= listed.revision) return;
    this.value.catalog = this.value.catalog.map((entry) => entry === listed
      ? { ...entry, revision, lastTimelineSequence: Math.max(entry.lastTimelineSequence, lastTimelineSequence) }
      : entry);
    this.changed([]);
  }

  applyThreadRename(thread: ThreadSummary): void {
    const catalog = this.value.catalog.find((entry) => entry.threadId === thread.threadId);
    const latest = catalog && catalog.revision > thread.revision ? catalog : thread;
    if (catalog && latest === thread) Object.assign(catalog, thread);
    const session = this.value.sessions[thread.threadId];
    // A live delta may have advanced the session beyond the rename revision.
    // Update only its title, never roll back its stream/settings or load a chat.
    if (session) session.title = latest.title ?? null;
    this.changed([thread.threadId]);
  }

  replaceTimeline(pages: GetThreadTimelineResponse[]): boolean {
    const first = pages[0];
    if (!first) throw new Error("timeline replacement requires at least one page");
    const threadId = first.thread.threadId;
    const revision = first.thread.revision;
    const lastSequence = first.thread.lastTimelineSequence;
    if (pages.some((page) =>
      page.thread.threadId !== threadId
      || page.thread.revision !== revision
      || page.thread.lastTimelineSequence !== lastSequence
    )) {
      throw new Error("timeline changed while it was being paginated");
    }
    const existing = this.value.sessions[threadId];
    if (existing && revision < existing.threadRevision) {
      existing.needsResync = true;
      this.changed([threadId]);
      return false;
    }
    const items = pages.flatMap((page) => page.items);
    let previousSequence = 0;
    const ids = new Set<string>();
    for (const item of items) {
      if (item.threadId !== threadId || item.sequence <= previousSequence || ids.has(item.id)) {
        throw new Error("timeline page order or identity is invalid");
      }
      previousSequence = item.sequence;
      ids.add(item.id);
    }
    if (items.at(-1)?.sequence !== lastSequence && lastSequence !== 0) {
      throw new Error("timeline replacement did not reach the authoritative tail");
    }
    const requestUsage = pages.flatMap((page) => page.requestUsage ?? []);
    const usageIds = new Set<string>();
    for (const usage of requestUsage) {
      if (!validRequestUsage(usage) || usageIds.has(usage.requestId)) {
        throw new Error("timeline accounting page identity is invalid");
      }
      usageIds.add(usage.requestId);
    }
    const session = this.applyThreadSummary(first.thread);
    session.activeTurnId = session.running ? first.activeTurnId ?? null : null;
    session.contextUsage = validContextUsage(first.contextUsage);
    session.requestUsage = requestUsage;
    session.desktopAgent = first.desktopAgent ?? null;
    session.timeline = items.map(fromDurable);
    this.textRevisions.set(threadId, revision);
    session.needsResync = false;
    this.changed([threadId]);
    return true;
  }

  setDesktopMcp(response: DesktopMcpResponse, threadId?: string | null, resetSelections = false): void {
    this.value.mcp = response;
    const touched: string[] = [];
    for (const session of Object.values(this.value.sessions)) {
      if (!session.desktopMcp) continue;
      const hadSelections = session.desktopMcp.selectedTools.length > 0
        || Object.keys(session.desktopMcp.serverSelections ?? {}).length > 0;
      if (session.desktopMcp.revision !== response.revision || (resetSelections && hadSelections)) touched.push(session.sessionId);
      session.desktopMcp = {
        revision: response.revision,
        selectedTools: resetSelections ? [] : session.desktopMcp.selectedTools,
        ...(resetSelections ? {} : session.desktopMcp.serverSelections ? { serverSelections: session.desktopMcp.serverSelections } : {}),
      };
    }
    if (threadId && this.value.sessions[threadId]) {
      this.value.sessions[threadId].desktopMcp = {
        revision: response.revision,
        selectedTools: response.selectedTools,
        ...(response.serverSelections ? { serverSelections: response.serverSelections } : {}),
      };
      touched.push(threadId);
    }
    this.changed(touched);
  }

  setDesktopAgent(response: ConfigureDesktopAgentResponse): void {
    const existing = this.value.sessions[response.thread.threadId];
    if (existing && response.thread.revision < existing.threadRevision) return;
    const session = this.applyThreadSummary(response.thread);
    session.desktopAgent = response.agent;
    session.currentModeId = response.thread.profile;
    this.changed([response.thread.threadId]);
  }

  setModes(sessionId: string, currentModeId: string, modes: SessionMode[]): void {
    const session = (this.value.sessions[sessionId] ??= emptySession(sessionId));
    session.currentModeId = currentModeId;
    session.modes = modes;
    this.changed([sessionId]);
  }

  setConfig(sessionId: string, options: SessionConfigOption[]): void {
    const session = (this.value.sessions[sessionId] ??= emptySession(sessionId));
    session.configOptions = options;
    const model = options.find((option) => option.id === "model")?.currentValue;
    const thinking = options.find((option) => option.id === "thinking")?.currentValue;
    if (model || thinking) {
      session.settings ??= { model: "", thinkingLevel: "medium", permissionProfile: "web" };
      if (model) {
        if (model !== session.settings.model) this.invalidateSecurity(session);
        session.settings.model = model;
      }
      if (thinking) session.settings.thinkingLevel = thinking;
    }
    this.changed([sessionId]);
  }

  setRunning(sessionId: string, running: boolean): void {
    const session = (this.value.sessions[sessionId] ??= emptySession(sessionId));
    session.running = running;
    if (!running) {
      session.activeTurnId = null;
      session.compaction = null;
      session.toolCallDraftTurnId = null;
    }
    this.changed([sessionId]);
  }

  addInteraction(interaction: PendingInteraction): void {
    if (!interaction.sessionId) return;
    const session = (this.value.sessions[interaction.sessionId] ??= emptySession(interaction.sessionId));
    session.interactions.push(interaction);
    this.changed([interaction.sessionId]);
  }

  removeInteraction(interactionId: string): void {
    const touched: string[] = [];
    for (const session of Object.values(this.value.sessions)) {
      if (!session.interactions.some((item) => item.id === interactionId)) continue;
      session.interactions = session.interactions.filter((item) => item.id !== interactionId);
      touched.push(session.sessionId);
    }
    this.changed(touched);
  }

  standardUpdate(params: unknown): string | null {
    if (this.value.account !== null && this.value.account.state !== "valid") {
      return null;
    }
    const record = object(params);
    if (!record || typeof record.sessionId !== "string") return null;
    const update = object(record.update);
    if (!update) return null;
    const metadata = deliveryMetadata(record, update);
    const type = String(update.sessionUpdate ?? "");
    if (type === "session_info_update" && !this.value.sessions[record.sessionId]) {
      // Background title generation may finish after the UI unloads a thread.
      // Metadata can update its sidebar row without reopening empty chat state.
      const summary = this.value.catalog.find(thread => thread.threadId === record.sessionId);
      if (summary && typeof update.title === "string" && (!metadata || metadata.threadRevision >= summary.revision)) {
        summary.title = update.title;
        if (metadata) summary.revision = Math.max(summary.revision, metadata.threadRevision);
        this.changed([]);
      }
      return null;
    }
    const session = (this.value.sessions[record.sessionId] ??= emptySession(record.sessionId));
    // Every path below may alter this session, including those that return
    // without publishing; the next view must copy it again either way.
    this.touch([record.sessionId]);
    if (metadata) {
      if (metadata.threadRevision < session.threadRevision) return null;
      if (session.threadRevision > 0 && metadata.threadRevision > session.threadRevision + 1) {
        session.needsResync = true;
      }
      session.threadRevision = Math.max(session.threadRevision, metadata.threadRevision);
      session.lastTimelineSequence = Math.max(session.lastTimelineSequence, metadata.lastTimelineSequence);
      if (metadata.lastMessageAt !== undefined) session.lastMessageAt = metadata.lastMessageAt;
      if (metadata.lastUserMessageAt !== undefined) session.lastUserMessageAt = metadata.lastUserMessageAt;
    }

    if (type === "user_message_chunk" || type === "agent_message_chunk" || type === "agent_thought_chunk") {
      if (metadata && metadata.threadRevision <= (this.textRevisions.get(record.sessionId) ?? -1)) {
        return session.needsResync ? record.sessionId : null;
      }
      const kind = type === "user_message_chunk" ? "user" : type === "agent_message_chunk" ? "assistant" : "reasoning";
      const text = textFromContent(update.content);
      if (kind === "assistant" && text) session.toolCallDraftTurnId = null;
      const messageId = typeof update.messageId === "string"
        ? update.messageId
        : metadata?.timelineItemId ?? metadata?.clientItemId ?? crypto.randomUUID();
      const itemId = metadata?.timelineItemId ?? messageId;
      const turnId = messageTurnId(messageId, kind);
      // Native updates identify the exact durable segment. For standard ACP
      // peers without this metadata, only reuse a row AFTER the last tool:
      // the same turn can contain text -> tool -> text -> tool -> text.
      const recentItems = [...session.timeline].reverse();
      const boundary = recentItems.findIndex((item) => item.kind === "tool" || item.kind === "user");
      const segment = kind === "user" || boundary < 0 ? recentItems : recentItems.slice(0, boundary);
      let item = metadata?.timelineItemId
        ? session.timeline.find((item) => item.id === itemId)
        : segment.find((item) => item.id === itemId
          || (turnId && kind !== "user" && item.kind === kind && item.turnId === turnId));
      const status = kind === "user" ? "completed" : "streaming";
      if (item) {
        item.text += text;
        item.status = status;
        if (kind !== "user") item.terminalVerified = false;
      } else {
        item = {
          id: session.timeline.some((item) => item.id === itemId) ? crypto.randomUUID() : itemId,
          turnId,
          clientItemId: metadata?.clientItemId ?? undefined,
          kind,
          text,
          status,
          ...(kind === "user" && Array.isArray(object(update._meta)?.axiomAttachments)
            ? { raw: { metadata: { attachments: object(update._meta)!.axiomAttachments } } } : {}),
        };
        session.timeline.push(item);
      }
      if (kind === "reasoning" && text && !messageId.startsWith("provider:")) {
        const chunkAt = timestampMs(metadata?.lastMessageAt) ?? Date.now();
        item.reasoningStartedAtMs ??= chunkAt;
        item.reasoningDurationMs = Math.max(item.reasoningDurationMs ?? 0, chunkAt - item.reasoningStartedAtMs);
      }
      if (metadata) this.textRevisions.set(record.sessionId, metadata.threadRevision);
    } else if (type === "tool_call" || type === "tool_call_update") {
      // The validated call replaces the transient "writing tool call" row.
      session.toolCallDraftTurnId = null;
      const callId = String(update.toolCallId ?? update.id ?? metadata?.timelineItemId ?? crypto.randomUUID());
      const existing = session.timeline.find((item) => item.id === callId || item.tool?.callId === callId);
      if (existing) {
        existing.text = typeof update.title === "string" ? update.title : existing.text;
        existing.status = typeof update.status === "string" ? update.status : existing.status;
        existing.raw = { ...(object(existing.raw) ?? {}), ...update };
        existing.tool = mergeTool(existing.tool, callId, update);
      } else {
        const tool = mergeTool(undefined, callId, update);
        const turnId = [...session.timeline].reverse().find((item) => item.turnId)?.turnId;
        session.timeline.push({ id: callId, turnId, kind: "tool", text: tool.title, status: tool.status, raw: update, tool });
      }
    } else if (type === "plan") {
      const itemId = metadata?.timelineItemId ?? String(update.id ?? crypto.randomUUID());
      const existing = session.timeline.find((item) => item.id === itemId);
      if (existing) {
        existing.text = typeof update.content === "string" ? update.content : existing.text;
        existing.raw = update;
      } else {
        session.timeline.push({ id: itemId, kind: "plan", text: typeof update.content === "string" ? update.content : "Plan updated", raw: update });
      }
    } else if (type === "current_mode_update" && typeof update.currentModeId === "string") {
      session.currentModeId = update.currentModeId;
    } else if (type === "config_option_update" && Array.isArray(update.configOptions)) {
      this.setConfig(record.sessionId, update.configOptions as SessionConfigOption[]);
      return session.needsResync ? record.sessionId : null;
    } else if (type === "session_info_update" && typeof update.title === "string") {
      const summary = this.value.catalog.find((thread) => thread.threadId === record.sessionId);
      if (!metadata || !summary || metadata.threadRevision >= summary.revision) {
        session.title = update.title;
        if (summary) {
          summary.title = update.title;
          if (metadata) summary.revision = Math.max(summary.revision, metadata.threadRevision);
        }
      }
    }
    this.changed([record.sessionId]);
    return session.needsResync ? record.sessionId : null;
  }

  extensionEvent(notification: EventNotification): ExtensionEventResult | null {
    const previousRuntime = this.value.runtimeInstanceId;
    if (
      previousRuntime === notification.runtimeInstanceId
      && notification.sequence <= this.value.lastSequence
    ) {
      return null;
    }
    const runtimeChanged = previousRuntime !== null && previousRuntime !== notification.runtimeInstanceId;
    const sequenceGap = previousRuntime === notification.runtimeInstanceId
      && notification.sequence > this.value.lastSequence + 1;
    const fullResync = runtimeChanged || sequenceGap;
    // Account, runtime and gap handling may touch every session. Everything
    // else is confined to the event's own session and top-level fields.
    const scope = fullResync || notification.event.kind === "account_changed" ? undefined
      : notification.sessionId ? [notification.sessionId] : [];
    // A rejected event can leave partial updates behind without publishing.
    this.touch(scope);
    if (runtimeChanged) {
      this.value.lastSequence = 0;
      // Account revisions are monotonic only within one agent runtime.
      this.value.account = null;
      this.value.mcp = null;
      this.value.sessions = {};
      this.textRevisions.clear();
      this.value.catalog = [];
      this.value.collections = { revision: 0, collections: [] };
      this.value.preferences = null;
      this.value.billing = null;
      this.value.error = null;
      this.accountContextGeneration += 1;
    } else if (sequenceGap) {
      for (const session of Object.values(this.value.sessions)) session.needsResync = true;
    }
    this.value.runtimeInstanceId = notification.runtimeInstanceId;
    this.value.lastSequence = Math.max(this.value.lastSequence, notification.sequence);
    this.applyActivity(notification.sessionId ?? null, notification.event);
    const session = notification.sessionId ? this.value.sessions[notification.sessionId] : undefined;
    if (session && notification.threadRevision !== undefined && notification.threadRevision !== null) {
      if (session.threadRevision > 0 && notification.threadRevision > session.threadRevision + 1) session.needsResync = true;
      session.threadRevision = Math.max(session.threadRevision, notification.threadRevision);
      session.lastTimelineSequence = Math.max(session.lastTimelineSequence, notification.lastTimelineSequence ?? 0);
    }
    this.changed(scope);
    // Runtime, account and resync boundaries are published immediately.
    if (!scope) this.flush();
    return {
      threadId: session?.needsResync ? notification.sessionId ?? null : null,
      fullResync,
    };
  }

  private applyThreadSummary(thread: ThreadSummary): ClientSessionState {
    const session = (this.value.sessions[thread.threadId] ??= emptySession(thread.threadId, thread.cwd));
    if (thread.revision < session.threadRevision) return session;
    session.title = thread.title ?? null;
    session.cwd = thread.cwd;
    if (session.settings?.model && session.settings.model !== thread.selectedModel) this.invalidateSecurity(session);
    session.settings = settingsFromThread(thread);
    session.running = !["ready", "closed"].includes(thread.lifecycle);
    if (!session.running) { session.activeTurnId = null; session.toolCallDraftTurnId = null; }
    session.threadRevision = thread.revision;
    session.lastTimelineSequence = thread.lastTimelineSequence;
    session.lastMessageAt = thread.lastMessageAt ?? null;
    session.lastUserMessageAt = thread.lastUserMessageAt ?? null;
    // The sidebar also reads the listed copy. A list fetched mid-turn would
    // otherwise keep reporting "running" after this newer summary ends the turn.
    // Replace the entry rather than editing it: the list still belongs to its caller.
    const listed = this.value.catalog.findIndex((entry) => entry.threadId === thread.threadId);
    if (listed >= 0 && this.value.catalog[listed] !== thread && thread.revision >= this.value.catalog[listed]!.revision) {
      this.value.catalog = this.value.catalog.map((entry, index) => index === listed ? { ...thread } : entry);
    }
    return session;
  }

  private applyActivity(sessionId: string | null, event: ActivityEvent): void {
    if (event.kind === "account_changed") {
      this.applyAccount(event.status);
    }
    else if (this.value.account !== null && this.value.account.state !== "valid") {
      // AxiomCLI publishes a switching state before it drains old-account
      // work. Ignore any already-buffered account projection until the final
      // valid account status establishes the new context.
      return;
    }
    else if (event.kind === "active_turn_changed" && sessionId) {
      const session = (this.value.sessions[sessionId] ??= emptySession(sessionId));
      session.activeTurnId = event.turnId ?? null;
      if (!session.activeTurnId) session.compaction = null;
      session.toolCallDraftTurnId = null;
    }
    else if (event.kind === "compaction" && sessionId) {
      const session = this.value.sessions[sessionId] ??= emptySession(sessionId);
      if (["completed", "cancelled", "failed"].includes(event.phase)) session.compaction = null;
      else if (["started", "summarizing", "replacing_context"].includes(event.phase)) {
        const progress = event.progress;
        if (progress && [progress.completed, progress.total, progress.generatedTokens].every((count) => Number.isSafeInteger(count) && count >= 0)
          && progress.completed <= progress.total && typeof progress.estimated === "boolean") session.compaction = progress;
        else if (!session.compaction) session.compaction = { completed: 0, total: 0, generatedTokens: 0, estimated: true };
      }
    }
    else if (event.kind === "tool_call_drafting" && sessionId) {
      const session = this.value.sessions[sessionId];
      if (session?.running && typeof event.turnId === "string"
        && (!session.activeTurnId || session.activeTurnId === event.turnId)) session.toolCallDraftTurnId = event.turnId;
    }
    else if (event.kind === "collections_changed") {
      if (event.state.revision >= this.value.collections.revision) this.value.collections = event.state;
    } else if (event.kind === "profile_preferences_changed") this.value.preferences = event.preferences;
    else if (event.kind === "billing_changed") {
      if (
        !this.value.billing
        || (
          event.status.revision > this.value.billing.revision
          && event.status.ledgerSequence >= this.value.billing.ledgerSequence
        )
      ) {
        this.value.billing = { ...event.status, ...(this.value.billing?.credits ? {credits: this.value.billing.credits} : {}) };
      }
    }
    else if (event.kind === "security_changed" && sessionId) {
      const session = this.value.sessions[sessionId] ??= emptySession(sessionId);
      if (event.evidence != null) {
        const report = publicSecurityEvidence({ status: event.status, evidence: event.evidence }, session.settings?.model ?? "");
        if (!report || report.hardExpiresAtUnixSeconds * 1000 <= Date.now()) {
          throw new ProtocolError("The inference session returned no fresh attestation report");
        }
        // A request's actual session supersedes in-flight prewarm or manual work.
        // A late result for another key must never overwrite this report.
        this.securityContexts.set(session, {});
        session.securityEvidence = report;
        session.securityVerificationPending = false;
        session.securityVerificationError = null;
      }
      session.security = event.status;
    }
    else if (event.kind === "request_usage_changed" && sessionId && validRequestUsage(event.usage)) {
      const session = this.value.sessions[sessionId] ??= emptySession(sessionId);
      const index = (session.requestUsage ??= []).findIndex((item) => item.requestId === event.usage.requestId);
      if (index < 0) session.requestUsage.push(event.usage);
      else session.requestUsage[index] = event.usage;
      if (event.usage.responseVerified || ["failed", "cancelled"].includes(event.usage.state ?? "")) session.needsResync = true;
    }
    else if (event.kind === "context_usage_changed" && sessionId) {
      (this.value.sessions[sessionId] ??= emptySession(sessionId)).contextUsage = validContextUsage(event.usage);
    }
  }

  /** Record that state differs from the cached view without publishing. */
  private touch(sessions?: readonly string[]): void {
    this.viewDirty = true;
    if (!sessions) { this.stale = null; this.pending = null; return; }
    for (const id of sessions) { this.stale?.add(id); this.pending?.add(id); }
  }

  /**
   * Publish a change. Bursts in one turn of the event loop become one
   * emission, delivered before any promise continuation queued after them.
   * Omit `sessions` when any session may have changed.
   */
  private changed(sessions?: readonly string[]): void {
    this.touch(sessions);
    if (this.emitScheduled) return;
    this.emitScheduled = true;
    queueMicrotask(() => this.flush());
  }
}

function validRequestUsage(usage: RequestUsage): boolean {
  const decimal = (value: unknown) => value == null || (typeof value === "string" && /^\d{1,20}$/.test(value) && BigInt(value) <= 18446744073709551615n);
  return !!usage && typeof usage.requestId === "string" && /^[a-f0-9]{32}$/.test(usage.requestId)
    && [usage.inputTokens, usage.cachedInputTokens, usage.outputTokens, usage.reasoningTokens, usage.costMicrousd].every(decimal)
    && !(usage.cachedInputTokens != null && usage.inputTokens != null && BigInt(usage.cachedInputTokens) > BigInt(usage.inputTokens))
    && !(usage.reasoningTokens != null && usage.outputTokens != null && BigInt(usage.reasoningTokens) > BigInt(usage.outputTokens));
}

function validContextUsage(usage: ContextUsage | null | undefined): ContextUsage | null {
  if (!usage || !Number.isSafeInteger(usage.inputTokens) || usage.inputTokens < 0
    || !Number.isSafeInteger(usage.outputTokens) || usage.outputTokens < 0
    || !Number.isSafeInteger(usage.inputTokens + usage.outputTokens)
    || typeof usage.modelId !== "string" || !usage.modelId.trim()
    || typeof usage.reportedAt !== "string" || !Number.isFinite(Date.parse(usage.reportedAt))) return null;
  const validLimit = (value: number | null | undefined) => value == null
    || (Number.isSafeInteger(value) && value > 0);
  if (!validLimit(usage.contextWindowTokens) || !validLimit(usage.autoCompactThresholdTokens)
    || (usage.contextWindowTokens != null && usage.autoCompactThresholdTokens != null
      && usage.autoCompactThresholdTokens > usage.contextWindowTokens)) return null;
  return usage;
}
