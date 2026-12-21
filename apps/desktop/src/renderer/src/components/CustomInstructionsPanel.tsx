import { Check, Pencil, X } from "lucide-react";
import { useId, useLayoutEffect, useRef, useState } from "react";
import { useChatLocale } from "@axiom/chat-ui/ChatLocale";
import { desktopMessages } from "../lib/desktopMessages";

export const MAX_CUSTOM_INSTRUCTIONS_CHARS = 8_000;

export interface CustomInstructionsOptions {
  /** Saved instructions for the signed-in account (empty string when unset). */
  value: string;
  /** Why editing is unavailable, such as when signed out or disconnected. */
  unavailableReason?: string;
  /** Saves trimmed instructions (or empty string to clear) and resolves with the saved value. */
  onSave: (instructions: string) => Promise<string>;
}

function charCount(text: string): number {
  let count = 0;
  for (const _ of text) count++;
  return count;
}

export function CustomInstructionsPanel({ value, unavailableReason, onSave }: CustomInstructionsOptions) {
  const { locale } = useChatLocale();
  const copy = desktopMessages[locale];
  const dialog = useRef<HTMLDialogElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const textarea = useRef<HTMLTextAreaElement>(null);
  const backdropDown = useRef(false);
  const [open, setOpen] = useState(false);
  const [draft, setDraft] = useState(value);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [status, setStatus] = useState<string | null>(null);
  const id = useId();

  useLayoutEffect(() => {
    const element = dialog.current;
    if (!element) return;
    if (open) {
      if (!element.open) element.showModal();
      const field = textarea.current;
      if (field) {
        field.focus();
        const end = field.value.length;
        field.setSelectionRange(end, end);
      }
    } else if (element.open) {
      element.close();
    }
  }, [open]);

  const trimmedSaved = value.trim();
  const trimmedDraft = draft.trim();
  const hasSaved = trimmedSaved.length > 0;
  const dirty = trimmedDraft !== trimmedSaved;
  const length = charCount(trimmedDraft);
  const overLimit = length > MAX_CUSTOM_INSTRUCTIONS_CHARS;
  const canSave = !unavailableReason && !saving && dirty && !overLimit;

  function openModal() {
    if (unavailableReason) return;
    setDraft(value);
    setError(null);
    setStatus(null);
    setOpen(true);
  }

  function closeModal() {
    if (saving) return;
    dialog.current?.close();
    setOpen(false);
    setError(null);
    trigger.current?.focus();
  }

  async function commit(next: string) {
    if (unavailableReason || saving) return;
    const normalized = next.trim();
    if (charCount(normalized) > MAX_CUSTOM_INSTRUCTIONS_CHARS) {
      setError(copy.customInstructionsTooLong.replace("{max}", MAX_CUSTOM_INSTRUCTIONS_CHARS.toLocaleString()));
      return;
    }
    setSaving(true);
    setError(null);
    try {
      const saved = await onSave(normalized);
      setDraft(saved);
      setStatus(saved ? copy.customInstructionsSaved : copy.customInstructionsCleared);
      dialog.current?.close();
      setOpen(false);
      trigger.current?.focus();
    } catch (cause) {
      setError(cause instanceof Error && cause.message ? cause.message : copy.customInstructionsSaveFailed);
    } finally {
      setSaving(false);
    }
  }

  return (
    <div>
      <h3 className="text-[13.5px] font-medium text-[var(--color-text-primary)]">
        {copy.customInstructionsTitle}
      </h3>
      <p className="mt-1.5 max-w-[540px] text-[12px] leading-5 text-[var(--color-text-tertiary)]">
        {copy.customInstructionsDescription}
      </p>
      <div className="mt-3.5 flex flex-wrap items-center gap-x-3 gap-y-2">
        <button
          ref={trigger}
          type="button"
          disabled={Boolean(unavailableReason)}
          onClick={openModal}
          className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--color-border-strong)] bg-[var(--surface-button-secondary)] px-3 py-1.5 text-[12.5px] font-medium text-[var(--color-text-primary)] transition-[background-color,border-color,transform] duration-150 enabled:hover:border-[var(--color-border-accent)] enabled:hover:bg-[var(--surface-button-secondary-hover)] enabled:active:scale-[0.98] disabled:opacity-45"
        >
          <Pencil size={13} aria-hidden="true" />
          {hasSaved ? copy.customInstructionsEdit : copy.customInstructionsAdd}
        </button>
        {unavailableReason ? (
          <span role="status" className="text-[12px] text-[var(--color-text-tertiary)]">
            {unavailableReason}
          </span>
        ) : status ? (
          <span role="status" className="inline-flex items-center gap-1.5 text-[12px] text-[var(--color-text-secondary)]">
            <Check size={13} className="text-[var(--color-success)]" aria-hidden="true" />
            {status}
          </span>
        ) : hasSaved ? (
          <span className="inline-flex items-center gap-1.5 text-[12px] text-[var(--color-text-secondary)]">
            <span className="h-1.5 w-1.5 rounded-full bg-[var(--color-success)]" aria-hidden="true" />
            {copy.customInstructionsActive}
          </span>
        ) : null}
      </div>

      <dialog
        ref={dialog}
        aria-modal="true"
        aria-labelledby={`${id}-title`}
        aria-describedby={`${id}-subtitle`}
        style={{ backgroundColor: "var(--color-bg-elevated)" }}
        onMouseDown={(event) => {
          backdropDown.current = event.target === dialog.current;
        }}
        onClick={(event) => {
          if (backdropDown.current && event.target === dialog.current) closeModal();
          backdropDown.current = false;
        }}
        onCancel={(event) => {
          event.preventDefault();
          closeModal();
        }}
        onKeyDown={(event) => {
          if (event.key === "Escape") {
            event.preventDefault();
            event.stopPropagation();
            closeModal();
          }
        }}
        className="no-drag glass-panel-solid shadow-glass-pop m-auto max-h-[calc(100%_-_40px)] w-[520px] max-w-[calc(100%_-_40px)] overflow-y-auto rounded-[22px] border border-[var(--color-border)] p-7 text-[var(--color-text-primary)] backdrop:bg-[var(--surface-scrim)]"
      >
        <div className="flex items-start justify-between gap-4">
          <div>
            <h2 id={`${id}-title`} className="text-[18px] font-medium tracking-tight text-[var(--color-text-primary)]">
              {copy.customInstructionsTitle}
            </h2>
            <p id={`${id}-subtitle`} className="mt-1 text-[12.5px] leading-5 text-[var(--color-text-tertiary)]">
              {copy.customInstructionsModalSubtitle}
            </p>
          </div>
          <button
            type="button"
            disabled={saving}
            onClick={closeModal}
            aria-label={copy.customInstructionsClose}
            className="-mr-1.5 -mt-1 rounded-lg p-1.5 text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--wash-hover)] hover:text-[var(--color-text-primary)] disabled:opacity-40"
          >
            <X size={16} aria-hidden="true" />
          </button>
        </div>

        <div className="mt-5 overflow-hidden rounded-[13px] border border-[var(--color-border)] bg-[var(--color-bg-input)] transition-[border-color,box-shadow] focus-within:border-[var(--color-border-accent)] focus-within:shadow-[0_0_0_3px_var(--ring-focus-halo)]">
          <textarea
            ref={textarea}
            id={`${id}-input`}
            aria-label={copy.customInstructionsTitle}
            aria-invalid={overLimit || Boolean(error)}
            rows={7}
            value={draft}
            disabled={saving}
            placeholder={copy.customInstructionsPlaceholder}
            onChange={(event) => {
              setDraft(event.target.value);
              setError(null);
            }}
            onKeyDown={(event) => {
              if ((event.metaKey || event.ctrlKey) && event.key === "Enter" && canSave) {
                event.preventDefault();
                void commit(draft);
              }
            }}
            className="block min-h-[176px] w-full resize-none bg-transparent px-3.5 py-3 text-[13px] leading-[1.55] text-[var(--color-text-primary)] outline-none placeholder:text-[var(--color-text-muted)] disabled:opacity-50"
          />
          {length > 0 || error ? (
            <div className="flex items-center justify-between gap-3 border-t border-[var(--color-border)] bg-[var(--wash-row)] px-3.5 py-2 text-[11.5px]">
              <span role={error || overLimit ? "alert" : undefined} className="text-[var(--color-danger-strong)]">
                {error ?? (overLimit ? copy.customInstructionsTooLong.replace("{max}", MAX_CUSTOM_INSTRUCTIONS_CHARS.toLocaleString()) : null)}
              </span>
              {length > 0 ? (
                <span className={`ml-auto tabular-nums ${overLimit ? "text-[var(--color-danger-strong)]" : "text-[var(--color-text-muted)]"}`}>
                  {length.toLocaleString()} / {MAX_CUSTOM_INSTRUCTIONS_CHARS.toLocaleString()}
                </span>
              ) : null}
            </div>
          ) : null}
        </div>

        <div className="mt-5 flex items-center justify-between gap-3">
          {trimmedDraft ? (
            <button
              type="button"
              disabled={saving}
              onClick={() => {
                setDraft("");
                setError(null);
                textarea.current?.focus();
              }}
              className="rounded-lg px-2.5 py-2 text-[12.5px] font-medium text-[var(--color-text-tertiary)] transition-colors enabled:hover:bg-[var(--wash-hover)] enabled:hover:text-[var(--color-text-primary)] disabled:opacity-40"
            >
              {copy.customInstructionsClear}
            </button>
          ) : <span />}
          <div className="flex items-center gap-2">
            <button
              type="button"
              disabled={saving}
              onClick={closeModal}
              className="rounded-lg bg-[var(--wash-chip)] px-4 py-2 text-[13px] font-medium text-[var(--color-text-secondary)] transition-colors enabled:hover:bg-[var(--wash-chip-hover)] enabled:hover:text-[var(--color-text-primary)] disabled:opacity-45"
            >
              {copy.customInstructionsCancel}
            </button>
            <button
              type="button"
              disabled={!canSave}
              onClick={() => void commit(draft)}
              className={`rounded-lg px-4 py-2 text-[13px] font-medium transition-[background-color,color,transform] duration-150 ${
                canSave
                  ? "bg-[var(--color-cherry)] text-on-accent shadow-[0_1px_3px_var(--shade-button)] hover:bg-[var(--color-cherry-bright)] active:scale-[0.98]"
                  : "cursor-default bg-[var(--wash-chip)] text-[var(--color-text-muted)]"
              }`}
            >
              {saving ? copy.customInstructionsSaving : copy.customInstructionsSave}
            </button>
          </div>
        </div>
      </dialog>
    </div>
  );
}
