/** @jsxRuntime automatic */
import { AlertTriangle, CheckCircle2, ListChecks, LoaderCircle } from "lucide-react";
import { memo, useMemo } from "react";
import type { ClientSessionState, ClientTimelineItem } from "@axiom/chat-core/viewTypes";
import type { PendingUserMessage } from "@axiom/chat-core/types";
import { parseFreeTierLimitError, replyErrorPresentation, trialCapacityMessage } from "@axiom/chat-core/replyErrors";
import { AttachmentCards, StoredAttachments, attachmentSummaries } from "./Attachments";
import type { AttachmentPreviews } from "@axiom/chat-core/attachmentPreviews";
import { MessageBubble } from "./MessageBubble";
import { ToolCallCard } from "./ToolCallCard";
import { InteractionCard } from "./InteractionCard";
import { DismissibleNotice } from "./DismissibleNotice";
import { useChatLocale } from "./ChatLocale";
import { FreeLimitHistory } from "./FreeLimitNotice";
import { hasActiveResponse, messageRevisionSources, presentTimeline, resolveTimelineErrorCode } from "./timelinePresentation";

export interface TimelineRevisionCutoff {
  userItemId: string;
  hideTargetUserMessage: boolean;
}

type Interruption = "unknown" | "pending" | "charged" | "waived" | "blocked";
export type ReplyRecovery =
  | { kind: "limit"; turnId: string; action: "short" | "spent" | "switch" | "hide" }
  | { kind: "interruption"; itemId: string; state: Interruption }
  | { kind: "disabled"; itemId: string };

const interruptionMessages = {
  unknown: "timeline.interruptedUnknown", pending: "timeline.interruptedPending",
  charged: "timeline.interruptedCharged", waived: "timeline.interruptedWaived",
  blocked: "timeline.interruptedBlocked",
} as const;

const ActivityRow = memo(function ActivityRow({ item, interruption, requestUsage, onRetry, onUpgrade, onReportProblem, hidden = false }: {
  item: ClientTimelineItem;
  interruption?: Interruption;
  requestUsage?: ClientSessionState["requestUsage"];
  onRetry?: () => Promise<void>;
  onUpgrade?: () => void;
  onReportProblem?: (context: { errorCode?: string; itemId: string }) => void;
  hidden?: boolean;
}) {
  const { t } = useChatLocale();
  const error = item.kind === "error";
  const rawCode = error && item.raw && typeof item.raw === "object"
    && "metadata" in item.raw && item.raw.metadata && typeof item.raw.metadata === "object"
    && "code" in item.raw.metadata && typeof item.raw.metadata.code === "string"
    ? { code: item.raw.metadata.code }
    : null;
  const freeLimit = error ? parseFreeTierLimitError(item.text) ?? parseFreeTierLimitError(rawCode) : null;
  if (freeLimit) return <div hidden={hidden} aria-hidden={hidden || undefined}><FreeLimitHistory limit={freeLimit} /></div>;
  const capacity = error ? trialCapacityMessage(item.text) : null;
  // Plans and paid credit are not limited by the shared free-trial window.
  if (capacity) return <DismissibleNotice hidden={hidden} aria-hidden={hidden || undefined} data-timeline-kind="activity" role="alert" className="flex items-start gap-2 rounded-lg bg-[var(--color-danger-soft)] px-3 py-2 text-[12.5px] text-[var(--color-danger-strong)]">
    <AlertTriangle size={14} aria-hidden="true" className="mt-0.5 shrink-0" />
    <div className="min-w-0">
      <p className="break-words">{capacity}</p>
      {onUpgrade ? <p className="mt-1 text-[var(--color-text-secondary)]">{t("timeline.paidCreditUnaffected")}</p> : null}
      {onUpgrade || onRetry ? <div className="mt-2 flex flex-wrap gap-2">
        {onUpgrade ? <button type="button" data-preserve-follow className="rounded-lg bg-[var(--color-cherry)] px-2.5 py-1 font-medium text-on-accent hover:bg-[var(--color-cherry-bright)]" onClick={onUpgrade}>{t("timeline.upgradePlan")}</button> : null}
        {onRetry ? <button type="button" data-preserve-follow className="rounded px-2 py-1 text-[var(--color-cherry)] hover:bg-[var(--wash-row)]" onClick={() => void onRetry().catch(() => {})}>{t("timeline.retry")}</button> : null}
      </div> : null}
    </div>
  </DismissibleNotice>;
  if (error && item.text.includes("Intel TDX environment is OutOfDate")) return <div hidden={hidden} aria-hidden={hidden || undefined} role="status" data-timeline-kind="activity"
    className="flex items-start gap-2 rounded-lg bg-amber-500/10 px-3 py-2 text-[12.5px] text-[var(--color-warning)]">
    <AlertTriangle size={14} aria-hidden="true" className="mt-0.5 shrink-0" />
    <span>{t("timeline.tdxOutdated")}</span>
  </div>;
  const failure = error ? replyErrorPresentation(item.text) : null;
  const errorCode = error ? resolveTimelineErrorCode(item, requestUsage, failure) : undefined;
  if (interruption) return (
    <div hidden={hidden} role="status" data-timeline-kind="activity" className="rounded-lg bg-[var(--wash-row)] px-3 py-2 text-[13px] leading-5 text-[var(--color-text-secondary)]">
      <p>{t(interruptionMessages[interruption])}</p>
      <div className="mt-1 flex flex-wrap gap-2">
        {onRetry && interruption !== "blocked" && interruption !== "charged" ? <button type="button" className="min-h-9 rounded-md border border-current px-3 py-1 font-medium text-[var(--color-text-primary)] hover:bg-[var(--wash-row)]" onClick={() => void onRetry().catch(() => {})}>
          {t(interruption === "waived" ? "timeline.freshText" : "timeline.checkCharge")}
        </button> : null}
        {onReportProblem ? <button type="button" className="rounded px-2 py-1" onClick={() => onReportProblem({ errorCode, itemId: item.id })}>{t("feedback.reportError")}</button> : null}
      </div>
    </div>
  );
  if (failure) return (
    <DismissibleNotice hidden={hidden} aria-hidden={hidden || undefined} data-timeline-kind="activity" role={failure.interrupted ? "status" : "alert"} className={`flex items-start gap-2 rounded-lg px-3 py-2 text-[12.5px] ${failure.interrupted ? "bg-[var(--wash-row)] text-[var(--color-text-secondary)]" : "bg-[var(--color-danger-soft)] text-[var(--color-danger-strong)]"}`}>
      <AlertTriangle size={14} aria-hidden="true" className="mt-0.5 shrink-0" />
      <div className="min-w-0">
        <p>{failure.message}</p>
        {onRetry || onReportProblem ? (
          <div className="mt-2 flex flex-wrap gap-2">
            {onRetry ? <button type="button" data-preserve-follow className="rounded px-2 py-1 text-[var(--color-cherry)] hover:bg-[var(--wash-row)]" onClick={() => void onRetry().catch(() => {})}>{t("timeline.retry")}</button> : null}
            {onReportProblem ? <button type="button" data-preserve-follow data-error-code={errorCode} className="rounded px-2 py-1 text-[var(--color-text-secondary)] hover:bg-[var(--wash-row)] hover:text-[var(--color-text-primary)]" onClick={() => onReportProblem({ errorCode, itemId: item.id })}>{t("feedback.reportError")}</button> : null}
          </div>
        ) : null}
        <details data-preserve-follow className="mt-1 text-[12px] text-[var(--color-text-tertiary)]">
          <summary className="w-fit cursor-pointer rounded-sm hover:text-[var(--color-text-secondary)]">{t("action.details")}</summary>
          <p className="mt-1 break-words">{item.text}</p>
        </details>
      </div>
    </DismissibleNotice>
  );
  if (error) return <DismissibleNotice hidden={hidden} aria-hidden={hidden || undefined} data-timeline-kind="activity" className="flex items-start gap-2 rounded-lg bg-[var(--color-danger-soft)] px-3 py-2 text-[12.5px] text-[var(--color-danger-strong)]">
    <AlertTriangle size={14} aria-hidden="true" className="mt-0.5 shrink-0" />
    <span className="min-w-0 break-words">
      <span>{item.text}</span>
      {onRetry ? <button type="button" data-preserve-follow className="ml-3 rounded px-2 py-1 text-[var(--color-cherry)]" onClick={() => void onRetry().catch(() => {})}>{t("timeline.retry")}</button> : null}
      {onReportProblem ? <button type="button" data-preserve-follow data-error-code={errorCode} className="ml-2 rounded px-2 py-1 text-[var(--color-text-secondary)] hover:text-[var(--color-text-primary)]" onClick={() => onReportProblem({ errorCode, itemId: item.id })}>{t("feedback.reportError")}</button> : null}
    </span>
  </DismissibleNotice>;
  return (
    <div hidden={hidden} aria-hidden={hidden || undefined} role="status" data-timeline-kind="activity" className="flex items-start gap-2 rounded-lg bg-[var(--wash-row)] px-3 py-2 text-[12.5px] text-[var(--color-text-tertiary)]">
      {item.status === "in_progress" ? <LoaderCircle size={14} className="mt-0.5 shrink-0 animate-spin motion-reduce:animate-none" /> : item.kind === "plan" ? <ListChecks size={14} className="mt-0.5 shrink-0" /> : <CheckCircle2 size={14} className="mt-0.5 shrink-0" />}
      <span>{item.text}</span>
    </div>
  );
});

export const TimelineView = memo(function TimelineView({
  session,
  activeLimitId,
  isStopping = false,
  pendingUserMessage,
  onEditMessage,
  onRegenerateMessage,
  revisionCutoff = null,
  revisionBusy = false,
  recovery,
  onContinue,
  onUpgrade,
  onReportProblem,
  attachmentPreviews,
}: {
  session: ClientSessionState;
  activeLimitId?: string;
  isStopping?: boolean;
  pendingUserMessage?: PendingUserMessage | null;
  onEditMessage?: (userItemId: string) => void;
  onRegenerateMessage?: (userItemId: string) => void;
  revisionCutoff?: TimelineRevisionCutoff | null;
  revisionBusy?: boolean;
  recovery?: ReplyRecovery;
  onContinue?: () => Promise<void>;
  /** Opens the host's plans or billing screen from a free-trial capacity notice. */
  onUpgrade?: () => void;
  onReportProblem?: (context: { errorCode?: string; itemId: string }) => void;
  attachmentPreviews?: AttachmentPreviews;
}) {
  const { locale, t } = useChatLocale();
  const {
    presentation,
    sources,
    turnsByItem,
    latestUser,
    latestReplyTurn,
    latestResult,
    turnReplies,
    turnsWithErrors,
  } = useMemo(() => {
    const nextPresentation = presentTimeline(session.timeline);
    const nextSources = messageRevisionSources(session.timeline);
    const nextTurnsByItem = new Map(session.timeline.map((item) => [item.id, item.turnId]));
    let nextLatestUser: ClientTimelineItem | undefined;
    let nextLatestReplyTurn: string | undefined;
    let nextLatestResult: ClientTimelineItem | undefined;
    for (const item of session.timeline) {
      if (item.kind === "user") nextLatestUser = item;
      // Keep a terminal empty success or Stop authoritative even when its
      // placeholder disappears during presentation.
      if (item.kind === "assistant" || item.kind === "tool" || item.kind === "error"
          || item.kind === "user" || item.status === "cancelled") nextLatestResult = item;
      if (item.turnId && ["user", "assistant", "reasoning", "tool", "error"].includes(item.kind)) nextLatestReplyTurn = item.turnId;
    }
    // A turn split by tool calls renders several assistant segments; the final
    // segment's Copy action copies the reply body of the whole turn.
    const nextTurnReplies = new Map<string, string[]>();
    for (const row of nextPresentation) {
      if (row.kind !== "message" || row.message.role !== "assistant" || !row.message.content.trim()) continue;
      if (["failed", "interrupted", "cancelled"].includes(row.message.status)) continue;
      const turnId = nextTurnsByItem.get(row.message.id);
      if (turnId) {
        const list = nextTurnReplies.get(turnId);
        if (list) list.push(row.message.content.trim());
        else nextTurnReplies.set(turnId, [row.message.content.trim()]);
      }
    }
    const nextTurnsWithErrors = new Set(
      session.timeline.filter((item) => item.kind === "error" && item.turnId).map((item) => item.turnId),
    );
    return {
      presentation: nextPresentation,
      sources: nextSources,
      turnsByItem: nextTurnsByItem,
      latestUser: nextLatestUser,
      latestReplyTurn: nextLatestReplyTurn,
      latestResult: nextLatestResult,
      turnReplies: nextTurnReplies,
      turnsWithErrors: nextTurnsWithErrors,
    };
  }, [session.timeline]);
  const activeTurnId = session.activeTurnId ?? latestUser?.turnId;
  const responseActive = session.running || isStopping;
  const showPendingUser = Boolean(
    pendingUserMessage
      && pendingUserMessage.sessionId === session.sessionId
      && !session.timeline.some((item) => item.clientItemId === pendingUserMessage.id),
  );
  // The validated tool row takes over as soon as the call arrives.
  const draftingToolCall = !showPendingUser && session.running && Boolean(session.toolCallDraftTurnId)
    && (!session.activeTurnId || session.activeTurnId === session.toolCallDraftTurnId);

  // Locate the visual rewind point without unmounting rows after it so
  // cancelling an edit or regeneration restores images and DOM instantaneously.
  const targetRowIndex = revisionCutoff
    ? presentation.findIndex((row) => row.kind === "message" && row.message.role === "user" && row.message.id === revisionCutoff.userItemId)
    : -1;
  const isRewound = targetRowIndex >= 0;
  const editingFirstMessage = isRewound && Boolean(revisionCutoff?.hideTargetUserMessage) && targetRowIndex === 0;

  let hasThinking = false;
  const rows = presentation.map((row, rowIndex) => {
    const isHidden = isRewound && (revisionCutoff!.hideTargetUserMessage ? rowIndex >= targetRowIndex : rowIndex > targetRowIndex);
    if (row.kind === "message") {
      if ((session.compaction || isStopping) && row.message.role === "assistant" && !row.message.content && !row.message.reasoningContent) return null;
      const source = sources.get(row.message.id);
      const turnId = turnsByItem.get(row.message.id);
      const summaries = attachmentSummaries(source?.raw);
      const rowResponseActive = responseActive && (turnId && activeTurnId
        ? turnId === activeTurnId : !source || source.id === latestUser?.id);
      const showGenerationIndicator = rowResponseActive && !isStopping && !session.compaction && !draftingToolCall;
      const isThinking = showGenerationIndicator && Boolean(row.message.reasoningStreaming && row.message.reasoningContent?.trim())
        && !row.message.content.trim() && !row.message.continues;
      hasThinking ||= isThinking;
      return <div key={row.key} data-timeline-kind={row.message.role} hidden={isHidden} aria-hidden={isHidden || undefined}>
        {row.message.role === "user" ? <StoredAttachments key={`${session.sessionId}:${row.message.id}`} threadId={session.sessionId} userItemId={row.message.id} summaries={summaries}
          initialFiles={attachmentPreviews?.get(source?.clientItemId)} /> : null}
        <MessageBubble message={row.message}
          revisionSourceId={source?.id}
          onEdit={onEditMessage}
          onRegenerate={onRegenerateMessage}
          revisionDisabled={revisionBusy}
          suppressRegenerate={Boolean(recovery && turnId === latestReplyTurn)}
          limitAction={turnId !== latestReplyTurn || row.message.id !== latestResult?.id ? "hide"
            : recovery?.kind === "limit" && recovery.turnId === turnId ? recovery.action : undefined}
          onContinue={!responseActive && !isRewound && turnId === latestReplyTurn ? onContinue : undefined}
          responseActive={rowResponseActive}
          isThinking={isThinking}
          showGenerationIndicator={showGenerationIndicator}
          showFailureNotice={!turnId || !turnsWithErrors.has(turnId)}
          copyContent={turnId && row.message.role === "assistant" && !["failed", "interrupted", "cancelled"].includes(row.message.status) ? turnReplies.get(turnId)?.join("\n\n") : undefined} /></div>;
    }
    if (row.kind === "tool" && row.item.tool) {
      return <div key={row.item.tool.callId} data-timeline-kind="tool" hidden={isHidden} aria-hidden={isHidden || undefined}><ToolCallCard tool={row.item.tool} threadId={session.sessionId} responseActive={responseActive} /></div>;
    }
    if (row.item.kind === "error" && row.item.id === activeLimitId) return null;
    return <ActivityRow key={JSON.stringify([session.sessionId, row.key, row.item.text])} item={row.item}
      hidden={isHidden}
      requestUsage={session.requestUsage}
      interruption={recovery?.kind === "interruption" && recovery.itemId === row.item.id ? recovery.state : undefined}
      onRetry={!responseActive && !isRewound && row.item.kind === "error" && row.item.turnId === latestReplyTurn
        && row.item === latestResult && !(recovery?.kind === "disabled" && recovery.itemId === row.item.id) ? onContinue : undefined}
      onUpgrade={onUpgrade}
      onReportProblem={row.item.kind === "error" ? onReportProblem : undefined} />;
  });
  if (showPendingUser && pendingUserMessage) {
    rows.push(
      <div key={pendingUserMessage.id} data-timeline-kind="user" hidden={isRewound} aria-hidden={isRewound || undefined}><AttachmentCards files={pendingUserMessage.attachments ?? []} /><MessageBubble
        message={{
          id: pendingUserMessage.id,
          role: "user",
          status: "pending",
          content: pendingUserMessage.text,
        }}
      /></div>,
    );
  }
  const lastAlreadyShowsGeneration = !showPendingUser
    && (hasThinking || hasActiveResponse(presentation, activeTurnId, turnsByItem));

  return (
    <div className="chat-timeline">
      {rows}
      {editingFirstMessage ? (
        <div
          data-editing-first-message
          role="status"
          className="my-12 rounded-2xl border border-[var(--color-border)] bg-[var(--wash-row)] px-5 py-4 text-center text-[13px] leading-5 text-[var(--color-text-secondary)]"
        >
          {t("message.editingFirstEmpty")}
        </div>
      ) : null}
      {!isRewound && isStopping ? (
        <div role="status" aria-live="polite" aria-atomic="true" data-timeline-kind="stopping"
          className="flex items-center gap-2 px-1 py-3 text-[13px] text-[var(--color-text-secondary)]">
          <LoaderCircle aria-hidden="true" size={14} className="shrink-0 animate-spin motion-reduce:animate-none" />
          <span>{t("timeline.stopping")}</span>
        </div>
      ) : !isRewound && session.compaction ? (
        <div role="status" aria-live="polite" aria-atomic="true" data-timeline-kind="compaction"
          className="flex items-center gap-2 px-1 py-3 text-[12.5px] text-[var(--color-text-secondary)]">
          <LoaderCircle aria-hidden="true" size={15} className="shrink-0 animate-spin motion-reduce:animate-none" />
          <span className="tabular-nums">{t("timeline.compacting")}
            {session.compaction.total > 1 ? t("timeline.compactingPass", { current: Math.min(session.compaction.completed + 1, session.compaction.total), total: session.compaction.total }) : session.compaction.total === 0 ? t("timeline.compactingPreparing") : ""}
            {t("timeline.compactingTokens", { prefix: session.compaction.estimated ? "~" : "", count: new Intl.NumberFormat(locale).format(session.compaction.generatedTokens) })}
          </span>
        </div>
      ) : null}
      {!isRewound && !isStopping && draftingToolCall && !session.compaction ? (
        <div data-timeline-kind="tool" data-tool-call-draft role="status" className="min-w-0 text-[13px]">
          <div className="flex min-h-8 max-w-full items-center gap-2 rounded-md px-1.5 py-1 leading-5 text-[var(--color-text-secondary)]">
            <span className="shrink-0 text-[var(--color-text-tertiary)]" aria-hidden="true"><LoaderCircle size={14} className="animate-spin motion-reduce:animate-none" /></span>
            <span className="min-w-0 truncate">{t("timeline.writingTool")}</span>
          </div>
        </div>
      ) : !isRewound && !isStopping && session.running && !session.compaction && !lastAlreadyShowsGeneration ? (
        <div data-timeline-kind="assistant"><MessageBubble
          responseActive
          message={{ id: "active-generation", role: "assistant", status: "streaming", content: "" }}
        /></div>
      ) : null}
      {!isRewound ? session.interactions.map((interaction) => (
        <div key={interaction.id} data-timeline-kind="interaction" data-preserve-follow><InteractionCard interaction={interaction} /></div>
      )) : null}
    </div>
  );
});
