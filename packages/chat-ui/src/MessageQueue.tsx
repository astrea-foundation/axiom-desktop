/** @jsxRuntime automatic */
import { ArrowUp, LoaderCircle, X } from "lucide-react";
import type { QueuedMessage } from "@axiom/chat-core/messageQueue";
import { parseFreeTierLimitError, type FreeTierLimitKind } from "@axiom/chat-core/replyErrors";
import { useChatLocale } from "./ChatLocale";
import { AttachmentCards } from "./Attachments";

export function MessageQueue({ messages, paused, canSend, coveredLimitKind, onSendNow, onRemove, onResume }: {
  messages: QueuedMessage[]; paused: boolean; canSend: boolean;
  coveredLimitKind?: FreeTierLimitKind;
  onSendNow: (id: string) => void; onRemove: (id: string) => void; onResume?: () => void;
}) {
  const { t } = useChatLocale();
  if (!messages.length) return null;
  function status(message: QueuedMessage) {
    if (message.error) {
      if (coveredLimitKind && !message.preparing && parseFreeTierLimitError(message.error)?.kind === coveredLimitKind) {
        return t("queue.unconfirmed");
      }
      return message.error;
    }
    if (message.status === "stopping") return t("timeline.stopping");
    if (message.status === "sending") return t("message.sendingText");
    return t(paused ? "queue.statusPaused" : "queue.statusAfter");
  }
  return <section aria-label={t("queue.label")} className="mb-2 max-h-48 overflow-y-auto rounded-xl bg-[var(--wash-chip)] px-3 py-2 text-[12px]">
    <div className="mb-1 flex items-center gap-2 text-[var(--color-text-tertiary)]">
      <span>{t(paused ? "queue.paused" : "queue.queued")}</span>
      <span>{messages.length}</span>
      {paused && canSend && onResume ? (
        <button type="button" onClick={onResume} className="ml-auto rounded-md px-2 py-0.5 text-[var(--color-text-secondary)] hover:bg-[var(--wash-chip-hover)]">{t("queue.resume")}</button>
      ) : null}
    </div>
    {messages.map((message) => <div key={message.id} data-queued-message={message.id} className="flex items-start gap-2 py-1.5">
      <div className="min-w-0 flex-1">
        <p className="line-clamp-2 whitespace-pre-wrap break-words text-[var(--color-text-secondary)]">{message.text}</p>
        <AttachmentCards files={message.attachments ?? []} compact />
        <p className="mt-0.5 flex flex-wrap gap-x-3 text-[11px] text-[var(--color-text-tertiary)]"><span>{status(message)}</span>{message.webEnabled ? <span>{t("queue.webOn")}</span> : null}</p>
      </div>
      {message.status === "queued"
        ? <button type="button" onClick={() => onSendNow(message.id)} disabled={!canSend} className="flex shrink-0 items-center gap-1 rounded-md px-2 py-1 hover:bg-[var(--wash-chip-hover)] disabled:opacity-40" title={t(message.preparing ? "queue.reviewTitle" : "queue.sendNowTitle")}><ArrowUp size={12} />{t(message.preparing ? "queue.reviewDraft" : "queue.sendNow")}</button>
        : <LoaderCircle size={14} className="mt-1 shrink-0 animate-spin text-[var(--color-text-tertiary)]" aria-label={t("queue.pending")} />}
      {message.status !== "sending" ? <button type="button" onClick={() => onRemove(message.id)} aria-label={t("queue.cancelQueued")} title={t("queue.cancelQueued")} className="shrink-0 rounded-md p-1.5 hover:bg-[var(--wash-chip-hover)]"><X size={13} /></button> : null}
    </div>)}
  </section>;
}
