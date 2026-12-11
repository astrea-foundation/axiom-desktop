/** @jsxRuntime automatic */
import { AlertTriangle, ChevronDown, LoaderCircle, Pencil, RotateCcw } from "lucide-react";
import { useLayoutEffect, useState } from "react";
import type { Message } from "@axiom/chat-core/types";
import { useChatLocale } from "./ChatLocale";
import type { ChatTranslator } from "./messages";
import { ChatMarkdown } from "./ChatMarkdown";
import { CopyButton } from "./CopyButton";
import { DismissibleNotice } from "./DismissibleNotice";
import { splitStarterAction } from "./starterActions";
import { StarterPill } from "./StarterPill";

const actionClass = "message-action rounded-md p-1.5 text-[var(--color-text-secondary)] transition-colors enabled:hover:bg-[var(--color-bg-surface-hover)] enabled:hover:text-[var(--color-text-primary)] disabled:cursor-not-allowed disabled:opacity-35";

function thoughtLabel(t: ChatTranslator, durationMs?: number): string {
  if (durationMs === undefined || !Number.isFinite(durationMs) || durationMs < 0) return t("message.thought");
  const seconds = Math.max(1, Math.round(durationMs / 1000));
  return t(seconds === 1 ? "message.thoughtOne" : "message.thoughtMany", { seconds });
}

export function MessageBubble({ message, onRevise, onContinue, revisionText, revisionHasAttachments = false, showFailureNotice = true, responseActive = false, isThinking = false, showGenerationIndicator = true, copyContent }: {
  message: Message; onRevise?: (text: string) => Promise<void>; revisionText?: string; revisionHasAttachments?: boolean;
  onContinue?: () => Promise<void>;
  showFailureNotice?: boolean;
  responseActive?: boolean;
  isThinking?: boolean;
  showGenerationIndicator?: boolean;
  /** Whole reply body for the turn when it was split by tool calls. */
  copyContent?: string;
}) {
  const { t } = useChatLocale();
  const [revisionMode, setRevisionMode] = useState<"edit" | "regenerate" | null>(null);
  const [revisionDraft, setRevisionDraft] = useState("");
  const [revising, setRevising] = useState(false);
  const originalText = revisionText ?? (message.role === "user" ? message.content : "");
  const revisionControls = revisionMode ? <div data-preserve-follow className="my-2 rounded-lg border border-[var(--color-border)] p-3 text-[12px]">
    {revisionMode === "edit" ? <textarea aria-label={t("message.editedLabel")} value={revisionDraft} onChange={(event) => setRevisionDraft(event.target.value)}
      className="mb-2 min-h-24 w-full rounded bg-[var(--color-bg-surface)] p-2 text-[14px]" /> : null}
    <p>{t("message.reviseWarning")}</p>
    <div className="mt-2 flex gap-3"><button type="button" disabled={!onRevise || revising || (!revisionHasAttachments && !(revisionMode === "edit" ? revisionDraft : originalText).trim())}
      onClick={() => { setRevising(true); void onRevise?.(revisionMode === "edit" ? revisionDraft : originalText)
        .then(() => setRevisionMode(null)).catch(() => {}).finally(() => setRevising(false)); }}
      className="rounded bg-[var(--color-cherry)] px-3 py-1.5 text-on-accent disabled:opacity-40">{t(revisionMode === "edit" ? "message.saveAndSend" : "message.regenerateFromHere")}</button>
    <button type="button" disabled={revising} onClick={() => setRevisionMode(null)}>{t("action.cancel")}</button></div>
  </div> : null;
  const reasoning = message.reasoningContent?.trim();
  const thinking = isThinking && Boolean(reasoning);
  const [reasoningOpen, setReasoningOpen] = useState(thinking);
  useLayoutEffect(() => setReasoningOpen(thinking), [thinking]);
  const isStreaming = message.status === "streaming" || message.status === "pending";
  // Stopping a reply is not a presentation error: keep its text and allow
  // copying, without changing its stored status or claiming a final receipt.
  const terminalFailure = message.status === "failed";
  const replyBody = copyContent?.trim() ? copyContent : message.content;

  if (message.role === "user") {
    // A starter's prompt shows as the same pill the composer showed.
    const starter = splitStarterAction(message.content);
    return (
      <div className={`group flex min-w-0 justify-end${message.status === "pending" ? "" : " animate-fade-in-up"}`}>
        <div className="flex min-w-0 max-w-[min(80%,48rem)] flex-col items-end gap-1">
          {message.content ? <div className="user-bubble shadow-glass-tile min-w-0 max-w-full overflow-hidden rounded-[19px] rounded-br-[8px] bg-[var(--surface-bubble-user)] px-4 py-2.5 text-[15px] leading-6 text-[var(--color-text-primary)]">
            {starter ? <StarterPill action={starter.action} /> : null}
            {starter ? starter.rest.trim() ? <ChatMarkdown text={starter.rest} /> : null : <ChatMarkdown text={message.content} />}
          </div> : null}
          {message.status === "pending" ? (
            <div role="status" aria-label={t("message.sending")} className="flex items-center gap-1.5 px-1 py-1 text-[11px] text-[var(--color-text-tertiary)]">
              <LoaderCircle size={12} className="animate-spin motion-reduce:animate-none" aria-hidden="true" />
              {t("message.sendingText")}
            </div>
          ) : <div className="flex items-center gap-0.5">
            <button
              type="button"
              data-preserve-follow
              className={actionClass}
              aria-label={t("message.edit")}
              disabled={!onRevise || revising}
              onClick={() => { setRevisionDraft(message.content); setRevisionMode("edit"); }}
              title={t("message.editTitle")}
            >
              <Pencil size={13} />
            </button>
            <button
              type="button"
              data-preserve-follow
              className={actionClass}
              aria-label={t("message.regenerateUser")}
              disabled={!onRevise || revising}
              onClick={() => setRevisionMode("regenerate")}
              title={t("message.regenerateTitle")}
            >
              <RotateCcw size={13} />
            </button>
            <CopyButton text={message.content} label={t("message.copyMessage")} disabled={!message.content} className={actionClass} />
          </div>}
          {revisionControls}
        </div>
      </div>
    );
  }

  return (
    <div className="group flex min-w-0 w-full max-w-full flex-col gap-1 animate-fade-in-up">
      {reasoning ? (
        <div className="w-full min-w-0 self-start text-[13px] leading-6 text-[var(--color-text-secondary)]">
          <button
            type="button"
            onClick={() => setReasoningOpen((open) => !open)}
            className="inline-flex items-center gap-1.5 rounded-md px-1.5 py-1 text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-surface-hover)] hover:text-[var(--color-text-secondary)]"
            aria-expanded={reasoningOpen}
          >
            <ChevronDown
              size={14}
              className={`transition-transform ${reasoningOpen ? "rotate-0" : "-rotate-90"}`}
            />
            <span>{thinking ? t("message.thinking") : thoughtLabel(t, message.reasoningDurationMs)}</span>
          </button>
          {reasoningOpen ? (
            <div className="selectable mt-1.5 rounded-[10px] bg-[var(--wash-row)] px-3.5 py-2.5 text-[var(--color-text-secondary)]">
              <ChatMarkdown text={reasoning} />
            </div>
          ) : null}
        </div>
      ) : null}
      {message.content || isStreaming || terminalFailure ? (
      <div className="w-full min-w-0 max-w-full self-start px-1.5 py-1 text-[15px] leading-7 text-[var(--color-text-primary)]">
        <div className="min-w-0 max-w-full">
          {message.content ? message.status === "interrupted" ? <details data-preserve-follow>
            <summary className="cursor-pointer text-[12px] text-[var(--color-text-tertiary)]">{t("message.interruptedPartial")}</summary>
            <ChatMarkdown text={message.content} />
          </details> : <ChatMarkdown text={message.content} /> : null}
          {showGenerationIndicator && !thinking && isStreaming && !message.content && !message.continues ? (
            <div className="flex items-center gap-2 py-1 text-[13px] text-[var(--color-text-tertiary)]">
              <span className="flex items-center gap-1">
                <span className="h-1.5 w-1.5 rounded-full bg-[var(--color-text-tertiary)] dot-bounce" />
                <span
                  className="h-1.5 w-1.5 rounded-full bg-[var(--color-text-tertiary)] dot-bounce"
                  style={{ animationDelay: "0.16s" }}
                />
                <span
                  className="h-1.5 w-1.5 rounded-full bg-[var(--color-text-tertiary)] dot-bounce"
                  style={{ animationDelay: "0.32s" }}
                />
              </span>
              <span>{t("message.generating")}</span>
            </div>
          ) : null}
          {message.finishReason === "length" && message.status === "complete" && !message.continues && !responseActive ? <div className="mt-2 flex items-center gap-3 text-[12px] text-[var(--color-text-tertiary)]">
            <span>{t("message.lengthLimit")}</span>
            {onContinue ? <button type="button" data-preserve-follow disabled={revising} className="rounded px-2 py-1 text-[var(--color-cherry)] hover:bg-[var(--wash-row)]" onClick={() => {
              setRevising(true); void onContinue().catch(() => {}).finally(() => setRevising(false));
            }}>{t("message.continue")}</button> : <span>{t("message.askContinue")}</span>}
          </div> : null}
          {terminalFailure && showFailureNotice ? (
            <DismissibleNotice key={message.id} className="mt-3 flex items-center gap-2 rounded-[8px] border border-[var(--color-danger-border)] bg-[var(--color-danger-soft)] px-3 py-2 text-[12px] leading-5 text-[var(--color-danger-strong)]">
              <AlertTriangle size={13} className="shrink-0 text-[var(--color-danger)]" />
              <span className="min-w-0">{t("message.failedNotice")}</span>
            </DismissibleNotice>
          ) : null}
        </div>
      </div>
      ) : null}
      {/* Completed replies keep their actions visible, not hover-only, so the
          whole reply can always be copied once the request finishes. */}
      {!message.continues && !isStreaming && !responseActive ? <div className="flex max-w-full items-center gap-1.5 self-start">
          <div className="flex items-center gap-0.5">
            <CopyButton
              text={replyBody}
              label={t("action.copy")}
              disabled={!replyBody || Boolean(terminalFailure)}
              className={actionClass}
            />
            <button
              type="button"
              data-preserve-follow
              disabled={!onRevise || isStreaming || revising}
              onClick={() => setRevisionMode("regenerate")}
              title={t("message.regenerateTitle")}
              className={actionClass}
              aria-label={t("message.regenerate")}
            >
              <RotateCcw size={13} />
            </button>
          </div>
      </div> : null}
      {revisionControls}
    </div>
  );
}
