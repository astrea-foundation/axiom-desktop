/** @jsxRuntime automatic */
import { useChatLocale } from "./ChatLocale";
import { ArrowDown } from "lucide-react";
import type { ReactNode } from "react";
import type { ClientSessionState, PromptAttachment } from "@axiom/chat-core/viewTypes";
import type { AttachmentPreviews } from "@axiom/chat-core/attachmentPreviews";
import type { PendingUserMessage, ProviderModel, ReasoningEffort } from "@axiom/chat-core/types";
import type { AttachmentControl } from "./Attachments";
import { ChatComposer } from "./ChatComposer";
import type { AgentControlOptions } from "./AgentModeControl";
import { TimelineView } from "./TimelineView";
import { PreparingThreadView } from "./PreparingThreadView";
import { useChatAutoScroll } from "./useChatAutoScroll";
import { OutdatedTeeNotice } from "./OutdatedTeeNotice";
import { outdatedTeeState } from "./privacyProof";

interface ChatViewProps {
  attachments?: AttachmentControl;
  agentControl?: AgentControlOptions;
  queue?: ReactNode;
  /** A usage nudge (UsageNudge) shown on the composer's top edge. */
  usageNotice?: ReactNode;
  /** The error already shown above the composer. */
  activeLimitId?: string;
  session: ClientSessionState | null;
  preparation?: { id: string; text: string; attachments: PromptAttachment[] } | null;
  attachmentPreviews?: AttachmentPreviews;
  draft: string;
  onDraftChange: (value: string) => void;
  onSubmit: () => void;
  onStop: () => void;
  onRevise?: (userItemId: string, text: string) => Promise<void>;
  onContinue?: () => Promise<void>;
  /** Opens plans or billing from a free-trial capacity notice. */
  onUpgrade?: () => void;
  onReportProblem?: (context: { errorCode?: string; modelId?: string }) => void;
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
}

export function ChatView({
  attachments,
  agentControl,
  queue,
  usageNotice,
  activeLimitId,
  session,
  preparation,
  attachmentPreviews,
  draft,
  onDraftChange,
  onSubmit,
  onStop,
  onRevise,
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
}: ChatViewProps) {
  const { t } = useChatLocale();
  const autoScroll = useChatAutoScroll(preparation?.id ?? session?.sessionId ?? "");
  const handleSubmit = () => {
    autoScroll.resume();
    onSubmit();
  };
  const handleRevise = onRevise
    ? async (userItemId: string, text: string) => {
        autoScroll.resume();
        await onRevise(userItemId, text);
      }
    : undefined;
  const handleContinue = onContinue
    ? async () => {
        autoScroll.resume();
        await onContinue();
      }
    : undefined;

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
        <div ref={autoScroll.contentRef} className="mx-auto flex w-full max-w-[760px] flex-col pb-8 pt-[88px]">
          <TimelineView
            key={securityScope}
            session={session}
            activeLimitId={activeLimitId}
            isStopping={isStopping}
            pendingUserMessage={pendingUserMessage}
            onRevise={handleRevise}
            onContinue={handleContinue}
            onUpgrade={onUpgrade}
            onReportProblem={onReportProblem ? (ctx) => onReportProblem({ ...ctx, modelId: selectedModelId || undefined }) : undefined}
            attachmentPreviews={attachmentPreviews}
          />
        </div>
      </div>

      {autoScroll.showJump ? (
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
          {!preparation && onAcceptOutdatedTee ? <OutdatedTeeNotice key={`${securityScope}:${session?.sessionId}:${selectedModelId}`} state={outdatedTeeState(session, selectedModelId)}
            disabled={isStreaming || isStopping || !!securityRefreshDisabledReason} onContinue={onAcceptOutdatedTee} /> : null}
          {!preparation && queue}
          {!preparation && usageNotice}
          <ChatComposer
            preparing={!!preparation}
            attachments={attachments}
            agentControl={agentControl}
            webEnabled={webEnabled}
            webDisabled={webDisabled}
            onWebToggle={onWebToggle}
            value={draft}
            onChange={onDraftChange}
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
            contextUsage={session?.contextUsage ?? null}
            requestUsage={session?.requestUsage}
            activeTurnId={session?.activeTurnId}
          />
        </div>
      </div>
    </div>
  );
}
