/** @jsxRuntime automatic */
import { isTemporaryThread } from "@axiom/chat-core/temporaryChat";
import { TemporaryChatIntro } from "./TemporaryChat";
import { useChatLocale } from "./ChatLocale";
import { useChatHost } from "./ChatHost";
import { ArrowDown, LoaderCircle, Pencil, RotateCcw, X } from "lucide-react";
import { useCallback, useEffect, useImperativeHandle, useLayoutEffect, useMemo, useRef, useState, type ReactNode, type Ref } from "react";
import { acceptsAttachment, readAttachment } from "@axiom/chat-core/attachments";
import { MAX_ATTACHMENTS, validatePrompt } from "@axiom/chat-core/attachmentValidation";
import type { ClientSessionState, ClientTimelineItem, PromptAttachment } from "@axiom/chat-core/viewTypes";
import type { AttachmentPreviews } from "@axiom/chat-core/attachmentPreviews";
import type { PendingUserMessage, ProviderModel, ReasoningEffort } from "@axiom/chat-core/types";
import { attachmentSummaries, type AttachmentControl } from "./Attachments";
import { ChatComposer, type ChatComposerHandle, type DraftChannel } from "./ChatComposer";
import type { AgentControlOptions } from "./AgentModeControl";
import { TimelineView, type TimelineRevisionCutoff, type ReplyRecovery } from "./TimelineView";
import { PreparingThreadView } from "./PreparingThreadView";
import { useChatAutoScroll } from "./useChatAutoScroll";
import { OutdatedTeeNotice } from "./OutdatedTeeNotice";
import { outdatedTeeState } from "./privacyProof";

export interface ChatViewHandle {
  /** Route window-level file drops into the active edit composer when editing. */
  addFiles(files: File[]): void;
}

type RevisionState =
  | {
      kind: "edit";
      sessionId: string;
      userItemId: string;
      text: string;
      attachments: PromptAttachment[];
      hasOriginalAttachments: boolean;
      attachmentsModified: boolean;
      loadingAttachments: boolean;
      attachmentError: string | null;
      submitting: boolean;
      hasReply: boolean;
      hasLaterTurns: boolean;
      savedScrollTop: number;
      wasFollowing: boolean;
    }
  | {
      kind: "regenerate";
      sessionId: string;
      userItemId: string;
      originalText: string;
      submitting: boolean;
      hasLaterTurns: boolean;
      savedScrollTop: number;
      wasFollowing: boolean;
    };

function analyzeTurnTail(timeline: ClientTimelineItem[], userIndex: number): { hasReply: boolean; hasLaterTurns: boolean } {
  let hasReply = false;
  let hasLaterTurns = false;
  for (let i = userIndex + 1; i < timeline.length; i++) {
    const item = timeline[i]!;
    if (item.kind === "user") {
      const metadata = (item.raw as { metadata?: { steering?: boolean } } | undefined)?.metadata;
      if (!metadata?.steering) hasLaterTurns = true;
    } else if (item.kind === "assistant" || item.kind === "reasoning" || item.kind === "tool" || item.kind === "error") {
      hasReply = true;
    }
  }
  return { hasReply, hasLaterTurns };
}

interface ChatViewProps {
  attachments?: AttachmentControl;
  agentControl?: AgentControlOptions;
  queue?: ReactNode;
  /** A usage nudge (UsageNudge) shown on the composer's top edge. */
  usageNotice?: ReactNode;
  composerFooter?: ReactNode;
  /** The error already shown above the composer. */
  activeLimitId?: string;
  session: ClientSessionState | null;
  preparation?: { id: string; text: string; attachments: PromptAttachment[] } | null;
  attachmentPreviews?: AttachmentPreviews;
  draft: string;
  onDraftChange: (value: string) => void;
  draftChannel?: DraftChannel;
  onSubmit: () => void;
  onStop: () => void;
  onRevise?: (userItemId: string, text: string, attachments?: PromptAttachment[]) => Promise<void>;
  recovery?: ReplyRecovery;
  onContinue?: () => Promise<void>;
  /** Opens plans or billing from a free-trial capacity notice. */
  onUpgrade?: () => void;
  onReportProblem?: (context: { errorCode?: string; modelId?: string; itemId: string }) => void;
  isStreaming: boolean;
  isStopping?: boolean;
  models: ProviderModel[];
  unavailableModels?: ProviderModel[];
  selectedModelId: string;
  modelStatusLabel: string;
  onModelChange: (modelId: string) => void;
  requiresSignIn: boolean;
  onSignIn: () => void;
  reasoningEffort: ReasoningEffort;
  onReasoningEffortChange: (effort: ReasoningEffort) => void;
  pendingUserMessage?: PendingUserMessage | null;
  onAcceptOutdatedTee?: () => Promise<void>;
  securityScope?: string;
  securityRefreshDisabledReason?: string;
  webEnabled: boolean;
  webDisabled: boolean;
  onWebToggle: () => void;
  controlRef?: Ref<ChatViewHandle>;
}

export function ChatView({
  attachments,
  agentControl,
  queue,
  usageNotice,
  composerFooter,
  activeLimitId,
  session,
  preparation,
  attachmentPreviews,
  draft,
  onDraftChange,
  draftChannel,
  onSubmit,
  onStop,
  onRevise,
  recovery,
  onContinue,
  onUpgrade,
  onReportProblem,
  isStreaming,
  isStopping = false,
  models,
  unavailableModels,
  selectedModelId,
  modelStatusLabel,
  onModelChange,
  requiresSignIn,
  onSignIn,
  reasoningEffort,
  onReasoningEffortChange,
  pendingUserMessage,
  onAcceptOutdatedTee,
  securityScope,
  securityRefreshDisabledReason,
  webEnabled,
  webDisabled,
  onWebToggle,
  controlRef,
}: ChatViewProps) {
  const { t } = useChatLocale();
  const host = useChatHost();
  const autoScroll = useChatAutoScroll(preparation?.id ?? session?.sessionId ?? "");
  const composerRef = useRef<ChatComposerHandle>(null);
  const regenerateConfirmRef = useRef<HTMLButtonElement>(null);
  const [revision, setRevision] = useState<RevisionState | null>(null);
  const [editFilesBusy, setEditFilesBusy] = useState(false);
  const [editFileError, setEditFileError] = useState<string | null>(null);
  const revisionTokenRef = useRef(0);
  const pendingScrollRestore = useRef<{ scrollTop: number; wasFollowing: boolean } | null>(null);

  const selectedModel = useMemo(
    () => models.find((model) => model.id === selectedModelId) ?? (selectedModelId ? undefined : models[0]),
    [models, selectedModelId],
  );

  // Keep latest values in a ref so callbacks passed to memo(TimelineView) stay
  // referentially stable across draft keystrokes.
  const latestRef = useRef({
    session,
    onRevise,
    onContinue,
    onUpgrade,
    onReportProblem,
    selectedModelId,
    selectedModel,
    attachmentPreviews,
    host,
    isStreaming,
    isStopping,
    preparation,
    attachments,
    revision,
    editFilesBusy,
    t,
  });
  latestRef.current = {
    session,
    onRevise,
    onContinue,
    onUpgrade,
    onReportProblem,
    selectedModelId,
    selectedModel,
    attachmentPreviews,
    host,
    isStreaming,
    isStopping,
    preparation,
    attachments,
    revision,
    editFilesBusy,
    t,
  };

  // Clear ephemeral revision state on thread/account switch or when the target disappears.
  const sessionId = session?.sessionId ?? null;
  useEffect(() => {
    revisionTokenRef.current += 1;
    pendingScrollRestore.current = null;
    setRevision(null);
    setEditFilesBusy(false);
    setEditFileError(null);
  }, [sessionId, securityScope]);

  useEffect(() => {
    if (!revision) return;
    if (preparation) {
      revisionTokenRef.current += 1;
      pendingScrollRestore.current = null;
      setRevision(null);
      setEditFilesBusy(false);
      setEditFileError(null);
      return;
    }
    if (isStreaming || isStopping) {
      revisionTokenRef.current += 1;
      pendingScrollRestore.current = null;
      setRevision(null);
      setEditFilesBusy(false);
      setEditFileError(null);
      return;
    }
    if (!session || !session.timeline.some((item) => item.id === revision.userItemId && item.kind === "user")) {
      revisionTokenRef.current += 1;
      pendingScrollRestore.current = null;
      setRevision(null);
      setEditFilesBusy(false);
      setEditFileError(null);
    }
  }, [revision, preparation, isStreaming, isStopping, session]);

  const cancelRevision = useCallback(() => {
    const current = latestRef.current.revision;
    if (!current || current.submitting) return;
    revisionTokenRef.current += 1;
    pendingScrollRestore.current = {
      scrollTop: current.savedScrollTop,
      wasFollowing: current.wasFollowing,
    };
    setRevision(null);
    setEditFilesBusy(false);
    setEditFileError(null);
  }, []);

  // Scroll cleanly to the rewound prefix on enter, and restore the exact
  // pre-revision scroll position immediately on cancel (before paint).
  const revisionKey = revision ? `${revision.kind}:${revision.userItemId}` : null;
  useLayoutEffect(() => {
    if (revisionKey) {
      autoScroll.scrollToBottom();
      return;
    }
    const restore = pendingScrollRestore.current;
    if (restore) {
      pendingScrollRestore.current = null;
      autoScroll.restoreScroll(restore.scrollTop, restore.wasFollowing);
    }
  }, [revisionKey, autoScroll.scrollToBottom, autoScroll.restoreScroll]);

  // Focus the composer on Edit, or the Regenerate confirm button on Regenerate.
  useEffect(() => {
    if (!revisionKey) return;
    const current = latestRef.current.revision;
    if (!current) return;
    if (current.kind === "edit") {
      composerRef.current?.focus();
    } else {
      regenerateConfirmRef.current?.focus();
    }
  }, [revisionKey]);

  // Escape cancels Regenerate confirmation from anywhere in the view.
  useEffect(() => {
    if (revision?.kind !== "regenerate") return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        cancelRevision();
      }
    };
    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, [revision?.kind, cancelRevision]);

  const handleStartEdit = useCallback((userItemId: string) => {
    const {
      session: currentSession,
      onRevise: reviseFn,
      isStreaming: streaming,
      isStopping: stopping,
      preparation: prep,
      attachmentPreviews: previews,
      host: chatHost,
      revision: existing,
      t: translate,
    } = latestRef.current;
    if (!reviseFn || !currentSession || streaming || stopping || prep || existing?.submitting) return;
    if (existing?.kind === "edit" && existing.userItemId === userItemId) {
      composerRef.current?.focus();
      return;
    }
    const userIndex = currentSession.timeline.findIndex((item) => item.id === userItemId && item.kind === "user");
    if (userIndex < 0) return;
    const userItem = currentSession.timeline[userIndex]!;
    const { hasReply, hasLaterTurns } = analyzeTurnTail(currentSession.timeline, userIndex);
    const savedScrollTop = existing ? existing.savedScrollTop : (autoScroll.viewportRef.current?.scrollTop ?? 0);
    const wasFollowing = existing ? existing.wasFollowing : autoScroll.isFollowing();
    const summaries = attachmentSummaries(userItem.raw);
    const cached = summaries.length
      ? (previews?.get(userItem.clientItemId) ?? previews?.get(userItem.id))
      : undefined;
    const needsLoad = summaries.length > 0 && (!cached || cached.length !== summaries.length);
    const token = ++revisionTokenRef.current;
    pendingScrollRestore.current = null;
    setEditFilesBusy(false);
    setEditFileError(null);
    setRevision({
      kind: "edit",
      sessionId: currentSession.sessionId,
      userItemId,
      text: userItem.text,
      attachments: cached && !needsLoad ? [...cached] : [],
      hasOriginalAttachments: summaries.length > 0,
      attachmentsModified: false,
      loadingAttachments: needsLoad && Boolean(chatHost.getAttachments),
      attachmentError: needsLoad && !chatHost.getAttachments ? translate("message.editingAttachmentsUnavailable") : null,
      submitting: false,
      hasReply,
      hasLaterTurns,
      savedScrollTop,
      wasFollowing,
    });
    if (needsLoad && chatHost.getAttachments) {
      void chatHost.getAttachments(currentSession.sessionId, userItemId).then((result) => {
        if (revisionTokenRef.current !== token) return;
        const loaded = Array.isArray(result) ? result : result?.attachments;
        if (!Array.isArray(loaded) || loaded.length < summaries.length) {
          setRevision((prev) => prev?.kind === "edit" && prev.userItemId === userItemId
            ? { ...prev, loadingAttachments: false, attachmentError: translate("message.editingAttachmentsUnavailable") }
            : prev);
          return;
        }
        latestRef.current.attachmentPreviews?.remember(userItem.clientItemId ?? userItem.id, loaded);
        setRevision((prev) => prev?.kind === "edit" && prev.userItemId === userItemId
          ? { ...prev, attachments: [...loaded], loadingAttachments: false, attachmentError: null }
          : prev);
      }).catch(() => {
        if (revisionTokenRef.current !== token) return;
        setRevision((prev) => prev?.kind === "edit" && prev.userItemId === userItemId
          ? { ...prev, loadingAttachments: false, attachmentError: translate("message.editingAttachmentsUnavailable") }
          : prev);
      });
    }
  }, [autoScroll.viewportRef, autoScroll.isFollowing]);

  const handleStartRegenerate = useCallback((userItemId: string) => {
    const {
      session: currentSession,
      onRevise: reviseFn,
      isStreaming: streaming,
      isStopping: stopping,
      preparation: prep,
      revision: existing,
    } = latestRef.current;
    if (!reviseFn || !currentSession || streaming || stopping || prep || existing?.submitting) return;
    if (existing?.kind === "regenerate" && existing.userItemId === userItemId) {
      regenerateConfirmRef.current?.focus();
      return;
    }
    const userIndex = currentSession.timeline.findIndex((item) => item.id === userItemId && item.kind === "user");
    if (userIndex < 0) return;
    const userItem = currentSession.timeline[userIndex]!;
    const { hasLaterTurns } = analyzeTurnTail(currentSession.timeline, userIndex);
    const savedScrollTop = existing ? existing.savedScrollTop : (autoScroll.viewportRef.current?.scrollTop ?? 0);
    const wasFollowing = existing ? existing.wasFollowing : autoScroll.isFollowing();
    revisionTokenRef.current += 1;
    pendingScrollRestore.current = null;
    setEditFilesBusy(false);
    setEditFileError(null);
    setRevision({
      kind: "regenerate",
      sessionId: currentSession.sessionId,
      userItemId,
      originalText: userItem.text,
      submitting: false,
      hasLaterTurns,
      savedScrollTop,
      wasFollowing,
    });
  }, [autoScroll.viewportRef, autoScroll.isFollowing]);

  const addEditFiles = useCallback(async (incoming: File[]) => {
    const current = latestRef.current.revision;
    if (!current || current.kind !== "edit" || current.loadingAttachments || current.attachmentError || current.submitting || !incoming.length) return;
    const token = revisionTokenRef.current;
    if (current.attachments.length + incoming.length > MAX_ATTACHMENTS) {
      setEditFileError("Attach at most 10 files per message.");
      return;
    }
    setEditFilesBusy(true);
    setEditFileError(null);
    try {
      const added: PromptAttachment[] = [];
      const model = latestRef.current.selectedModel;
      for (const file of incoming) {
        const item = await readAttachment(file);
        if (revisionTokenRef.current !== token) return;
        if (model && !acceptsAttachment(model, item)) {
          throw new Error(`${model.shortLabel} doesn’t support this attachment.`);
        }
        added.push(item);
      }
      const latest = latestRef.current.revision;
      if (revisionTokenRef.current !== token || latest?.kind !== "edit") return;
      const next = [...latest.attachments, ...added];
      validatePrompt(latest.text, next, true);
      setRevision((prev) => prev?.kind === "edit" && revisionTokenRef.current === token
        ? { ...prev, attachments: [...prev.attachments, ...added], attachmentsModified: true }
        : prev);
    } catch (error) {
      if (revisionTokenRef.current === token) {
        setEditFileError(error instanceof Error ? error.message : "Couldn’t read this file");
      }
    } finally {
      if (revisionTokenRef.current === token) setEditFilesBusy(false);
    }
  }, []);

  const removeEditAttachment = useCallback((index: number) => {
    setEditFileError(null);
    setRevision((prev) => {
      if (!prev || prev.kind !== "edit" || prev.submitting || prev.loadingAttachments || prev.attachmentError) return prev;
      return {
        ...prev,
        attachments: prev.attachments.filter((_, i) => i !== index),
        attachmentsModified: true,
      };
    });
  }, []);

  const setEditText = useCallback((value: string) => {
    setRevision((prev) => (prev?.kind === "edit" ? { ...prev, text: value } : prev));
  }, []);

  useImperativeHandle(controlRef, () => ({
    addFiles(files: File[]) {
      const current = latestRef.current.revision;
      if (current?.kind === "edit") {
        void addEditFiles(files);
      } else if (current?.kind === "regenerate") {
        // Ignore file drops while confirming a regeneration.
      } else {
        latestRef.current.attachments?.onAddFiles(files);
      }
    },
  }), [addEditFiles]);

  const submitEdit = useCallback(() => {
    const { revision: current, onRevise: reviseFn, editFilesBusy: busy } = latestRef.current;
    if (!current || current.kind !== "edit" || current.submitting || current.loadingAttachments || busy || !reviseFn) return;
    if (current.attachmentError && current.attachmentsModified) return;
    const hasFiles = current.attachmentsModified ? current.attachments.length > 0 : (current.attachments.length > 0 || current.hasOriginalAttachments);
    if (!current.text.trim() && !hasFiles) return;
    const token = revisionTokenRef.current;
    const targetId = current.userItemId;
    const nextText = current.text;
    const nextAttachments = current.attachmentsModified ? current.attachments : undefined;
    setEditFileError(null);
    setRevision((prev) => (prev?.kind === "edit" && prev.userItemId === targetId ? { ...prev, submitting: true } : prev));
    autoScroll.resume();
    void reviseFn(targetId, nextText, nextAttachments).then(() => {
      if (revisionTokenRef.current !== token) return;
      pendingScrollRestore.current = null;
      setRevision(null);
      setEditFilesBusy(false);
      setEditFileError(null);
    }).catch(() => {
      if (revisionTokenRef.current !== token) return;
      setRevision((prev) => (prev?.kind === "edit" && prev.userItemId === targetId ? { ...prev, submitting: false } : prev));
    });
  }, [autoScroll.resume]);

  const confirmRegenerate = useCallback(() => {
    const { revision: current, onRevise: reviseFn } = latestRef.current;
    if (!current || current.kind !== "regenerate" || current.submitting || !reviseFn) return;
    const token = revisionTokenRef.current;
    const targetId = current.userItemId;
    const originalText = current.originalText;
    setRevision((prev) => (prev?.kind === "regenerate" && prev.userItemId === targetId ? { ...prev, submitting: true } : prev));
    autoScroll.resume();
    void reviseFn(targetId, originalText).then(() => {
      if (revisionTokenRef.current !== token) return;
      pendingScrollRestore.current = null;
      setRevision(null);
    }).catch(() => {
      if (revisionTokenRef.current !== token) return;
      setRevision((prev) => (prev?.kind === "regenerate" && prev.userItemId === targetId ? { ...prev, submitting: false } : prev));
    });
  }, [autoScroll.resume]);

  const handleSubmit = useCallback(() => {
    if (latestRef.current.revision?.kind === "edit") {
      submitEdit();
      return;
    }
    autoScroll.resume();
    onSubmit();
  }, [autoScroll.resume, onSubmit, submitEdit]);

  const handleContinue = useMemo(
    () => (onContinue
      ? async () => {
          autoScroll.resume();
          await latestRef.current.onContinue?.();
        }
      : undefined),
    [Boolean(onContinue), autoScroll.resume],
  );

  const handleUpgrade = useMemo(
    () => (onUpgrade ? () => { latestRef.current.onUpgrade?.(); } : undefined),
    [Boolean(onUpgrade)],
  );

  const handleReportProblem = useMemo(
    () => (onReportProblem
      ? (ctx: { errorCode?: string; itemId: string }) => {
          latestRef.current.onReportProblem?.({ ...ctx, modelId: latestRef.current.selectedModelId || undefined });
        }
      : undefined),
    [Boolean(onReportProblem)],
  );

  const canRevise = Boolean(onRevise && !isStreaming && !isStopping);
  const revisionCutoff = useMemo<TimelineRevisionCutoff | null>(
    () => (revision
      ? { userItemId: revision.userItemId, hideTargetUserMessage: revision.kind === "edit" }
      : null),
    [revision?.userItemId, revision?.kind],
  );

  const editAttachmentsControl = useMemo<AttachmentControl | undefined>(() => {
    if (!attachments || revision?.kind !== "edit" || revision.attachmentError) return undefined;
    return {
      items: revision.attachments,
      busy: revision.loadingAttachments || editFilesBusy,
      busyLabel: revision.loadingAttachments ? t("message.editingLoadingAttachments") : undefined,
      onAddFiles: (files: File[]) => void addEditFiles(files),
      onRemove: removeEditAttachment,
    };
  }, [attachments, revision?.kind === "edit" ? revision.attachments : null, revision?.kind === "edit" ? revision.loadingAttachments : false, revision?.kind === "edit" ? revision.attachmentError : null, editFilesBusy, addEditFiles, removeEditAttachment, t]);

  const activeAttachments = revision?.kind === "edit" ? editAttachmentsControl : attachments;
  const agentFilesNote = agentControl ? t("message.editingAgentFilesNote") : "";

  const editBannerDetail = revision?.kind === "edit"
    ? [
        revision.hasLaterTurns
          ? t("message.editingReplacesLater")
          : revision.hasReply
            ? t("message.editingReplacesReply")
            : "",
        agentFilesNote,
      ].filter(Boolean).join(" ")
    : "";

  const regenerateBannerDetail = revision?.kind === "regenerate"
    ? [
        t(revision.hasLaterTurns ? "message.regenerateReplacesLater" : "message.regenerateReplacesReply"),
        agentFilesNote,
      ].filter(Boolean).join(" ")
    : "";

  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="relative min-h-0 min-w-0 flex-1 overflow-hidden">
      {preparation ? <PreparingThreadView {...preparation} /> : session ? <>
      <div
        ref={autoScroll.viewportRef}
        data-chat-scroll
        role="region"
        aria-label={t("chat.messages")}
        tabIndex={0}
        className="title-fade h-full overflow-y-auto px-4 sm:px-6"
        style={{ overflowAnchor: "none" }}
        {...autoScroll.handlers}
      >
        <div ref={autoScroll.contentRef} className={`mx-auto flex w-full max-w-[760px] flex-col pb-8 pt-[88px] ${isTemporaryThread(session.sessionId) && !session.timeline.length ? "min-h-full" : ""}`}>
          {isTemporaryThread(session.sessionId) && !session.timeline.length && !pendingUserMessage && !isStreaming && <TemporaryChatIntro />}
          <TimelineView
            key={securityScope}
            session={session}
            activeLimitId={activeLimitId}
            isStopping={isStopping}
            pendingUserMessage={pendingUserMessage}
            onEditMessage={canRevise ? handleStartEdit : undefined}
            onRegenerateMessage={canRevise ? handleStartRegenerate : undefined}
            revisionCutoff={revisionCutoff}
            revisionBusy={Boolean(revision?.submitting)}
            recovery={recovery}
            onContinue={handleContinue}
            onUpgrade={handleUpgrade}
            onReportProblem={handleReportProblem}
            attachmentPreviews={attachmentPreviews}
          />
        </div>
      </div>

      {autoScroll.showJump && !revision ? (
        <button
          type="button"
          onClick={autoScroll.resume}
          onWheel={autoScroll.onOverlayWheel}
          aria-label={t("chat.scrollToLatest")}
          className="shadow-glass-pop animate-fade-in absolute bottom-3 left-1/2 z-10 flex h-9 w-9 -translate-x-1/2 items-center justify-center rounded-full bg-[var(--surface-float)] text-[var(--color-text-secondary)] transition-[transform,color] hover:text-[var(--color-text-primary)] active:scale-90"
        >
          <ArrowDown size={16} />
        </button>
      ) : null}
      </> : null}
      </div>

      <div className="shrink-0 px-3 pb-3 pt-2 sm:px-6 sm:pb-5">
        <div className="mx-auto w-full max-w-[760px]">
          {!preparation && !revision && onAcceptOutdatedTee ? <OutdatedTeeNotice key={`${securityScope}:${session?.sessionId}:${selectedModelId}`} state={outdatedTeeState(session, selectedModelId)}
            disabled={isStreaming || isStopping || !!securityRefreshDisabledReason} onContinue={onAcceptOutdatedTee} /> : null}
          {!preparation && queue}
          {!preparation && !revision && usageNotice}
          {!preparation && revision?.kind === "edit" ? (
            <div
              data-revision-banner="edit"
              role="status"
              className="revision-banner mb-2 flex items-start justify-between gap-3 rounded-[16px] px-3.5 py-2.5 text-[12.5px]"
            >
              <div className="flex min-w-0 items-start gap-2.5">
                <span className="mt-0.5 flex h-5 w-5 shrink-0 items-center justify-center rounded-md bg-[var(--wash-chip)] text-[var(--color-brand)]" aria-hidden="true">
                  <Pencil size={12} />
                </span>
                <div className="min-w-0">
                  <div className="font-medium text-[var(--color-text-primary)]">{t("message.editingTitle")}</div>
                  {editBannerDetail ? <p className="mt-0.5 text-[12px] leading-4 text-[var(--color-text-secondary)]">{editBannerDetail}</p> : null}
                  {revision.attachmentError ? <p role="alert" className="mt-1 text-[12px] text-[var(--color-danger-strong)]">{revision.attachmentError}</p> : null}
                  {editFileError ? <p role="alert" className="mt-1 text-[12px] text-[var(--color-danger-strong)]">{editFileError}</p> : null}
                </div>
              </div>
              <button
                type="button"
                disabled={revision.submitting}
                onClick={cancelRevision}
                className="inline-flex shrink-0 items-center gap-1 rounded-lg px-2.5 py-1 text-[12px] font-medium text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--wash-chip-hover)] hover:text-[var(--color-text-primary)] disabled:opacity-40"
              >
                <X size={13} aria-hidden="true" />
                <span>{t("action.cancel")}</span>
              </button>
            </div>
          ) : null}
          {!preparation && revision?.kind === "regenerate" ? (
            <div
              data-revision-banner="regenerate"
              role="region"
              aria-label={t(revision.hasLaterTurns ? "message.regenerateFromHereTitle" : "message.regenerateReplyTitle")}
              className="revision-banner mb-2 flex flex-wrap items-center justify-between gap-3 rounded-[16px] px-3.5 py-2.5 text-[12.5px]"
            >
              <div className="flex min-w-0 flex-1 items-start gap-2.5">
                <span className="mt-0.5 flex h-5 w-5 shrink-0 items-center justify-center rounded-md bg-[var(--wash-chip)] text-[var(--color-brand)]" aria-hidden="true">
                  <RotateCcw size={12} />
                </span>
                <div className="min-w-0">
                  <div className="font-medium text-[var(--color-text-primary)]">
                    {t(revision.hasLaterTurns ? "message.regenerateFromHereTitle" : "message.regenerateReplyTitle")}
                  </div>
                  <p className="mt-0.5 text-[12px] leading-4 text-[var(--color-text-secondary)]">{regenerateBannerDetail}</p>
                </div>
              </div>
              <div className="flex shrink-0 items-center gap-2">
                <button
                  type="button"
                  disabled={revision.submitting}
                  onClick={cancelRevision}
                  className="rounded-lg px-3 py-1.5 text-[12px] font-medium text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--wash-chip-hover)] hover:text-[var(--color-text-primary)] disabled:opacity-40"
                >
                  {t("action.cancel")}
                </button>
                <button
                  ref={regenerateConfirmRef}
                  type="button"
                  disabled={revision.submitting}
                  onClick={confirmRegenerate}
                  className="inline-flex items-center gap-1.5 rounded-lg bg-[var(--color-cherry)] px-3 py-1.5 text-[12px] font-medium text-on-accent transition-colors hover:bg-[var(--color-cherry-bright)] disabled:opacity-50"
                >
                  {revision.submitting ? <LoaderCircle size={13} className="animate-spin motion-reduce:animate-none" aria-hidden="true" /> : <RotateCcw size={12} aria-hidden="true" />}
                  <span>{t(revision.submitting ? "message.regenerating" : "message.regenerateFromHere")}</span>
                </button>
              </div>
            </div>
          ) : null}
          <ChatComposer
            controlRef={composerRef}
            preparing={!!preparation}
            editing={revision?.kind === "edit"}
            disabled={revision?.kind === "regenerate"}
            submitting={Boolean(revision?.submitting)}
            onCancelEdit={cancelRevision}
            attachments={activeAttachments}
            agentControl={agentControl}
            webEnabled={webEnabled}
            webDisabled={webDisabled}
            onWebToggle={onWebToggle}
            value={revision?.kind === "edit" ? revision.text : draft}
            onChange={revision?.kind === "edit" ? setEditText : onDraftChange}
            draftChannel={revision?.kind === "edit" ? undefined : draftChannel}
            onSubmit={handleSubmit}
            onStop={onStop}
            isStreaming={isStreaming}
            isStopping={isStopping}
            models={models}
            unavailableModels={unavailableModels}
            selectedModelId={selectedModelId}
            modelStatusLabel={modelStatusLabel}
            onModelChange={onModelChange}
            requiresSignIn={requiresSignIn}
            onSignIn={onSignIn}
            reasoningEffort={reasoningEffort}
            onReasoningEffortChange={onReasoningEffortChange}
            contextUsage={revision ? null : (session?.contextUsage ?? null)}
            requestUsage={session?.requestUsage}
            activeTurnId={session?.activeTurnId}
          />
          {composerFooter}
        </div>
      </div>
    </div>
  );
}
