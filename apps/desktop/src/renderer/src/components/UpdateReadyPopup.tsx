import { Check, LoaderCircle, RotateCw, X } from 'lucide-react';
import type { UpdateState } from '../../../shared/updates';

/** Non-blocking update prompt shown once an update is verified and staged for restart. */
export function UpdateReadyPopup({
  state,
  error,
  onRestart,
  onCancel,
  onDismiss,
}: {
  state: UpdateState;
  error?: string | null;
  onRestart: () => void;
  onCancel: () => void;
  onDismiss: () => void;
}) {
  if (!state.release || !['ready', 'waiting', 'installing'].includes(state.status)) return null;
  const ready = state.status === 'ready';
  const waiting = state.status === 'waiting';
  const installing = state.status === 'installing';
  const heading = ready
    ? `AstreaAI updated to ${state.release.version}`
    : waiting
      ? 'Waiting to restart'
      : 'Restarting AstreaAI…';
  const body = ready
    ? 'Restart AstreaAI to use the new version.'
    : waiting
      ? 'Finish active chats and stop the local proxy. AstreaAI will then restart.'
      : 'AstreaAI will reopen in a moment. Your chats and settings are kept.';
  const detailError = error ?? state.error;

  return (
    <aside
      role="region"
      aria-label="Update ready"
      data-update-ready-popup
      className="no-drag glass-panel-solid shadow-glass-pop absolute right-3 top-12 z-40 w-[340px] max-w-[calc(100%-24px)] rounded-[16px] border border-[var(--color-border-strong)] p-4 text-[var(--color-text-primary)]"
    >
      <div className="flex items-start gap-3">
        <span
          aria-hidden="true"
          className={[
            'flex h-8 w-8 shrink-0 items-center justify-center rounded-full',
            ready
              ? 'bg-[var(--color-success-glow)] text-[var(--color-success)]'
              : 'bg-[var(--wash-chip)] text-[var(--color-text-secondary)]',
          ].join(' ')}
        >
          {ready ? (
            <Check size={15} strokeWidth={2.4} />
          ) : (
            <LoaderCircle size={15} className="animate-spin motion-reduce:animate-none" />
          )}
        </span>
        <div className="min-w-0 flex-1">
          <h3 className="text-[13.5px] font-medium leading-5 text-[var(--color-text-primary)]">{heading}</h3>
          <p className="mt-0.5 text-[12.5px] leading-[18px] text-[var(--color-text-secondary)]">{body}</p>
        </div>
        {!installing ? (
          <button
            type="button"
            onClick={onDismiss}
            aria-label="Close update notification"
            title="Close"
            className="-mr-1 -mt-1 shrink-0 rounded-md p-1 text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--wash-hover)] hover:text-[var(--color-text-primary)]"
          >
            <X size={14} aria-hidden="true" />
          </button>
        ) : null}
      </div>
      {detailError ? (
        <p role="alert" className="mt-2.5 text-[12px] leading-5 text-[var(--color-danger-strong)]">{detailError}</p>
      ) : null}
      {ready || waiting ? (
        <div className="mt-3.5 flex items-center justify-end gap-2">
          {ready ? (
            <>
              <button
                type="button"
                onClick={onDismiss}
                className="rounded-lg border border-[var(--color-border)] bg-[var(--surface-button-secondary)] px-3 py-1.5 text-[12.5px] font-medium text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--surface-button-secondary-hover)] hover:text-[var(--color-text-primary)]"
              >
                Later
              </button>
              <button
                type="button"
                onClick={onRestart}
                className="inline-flex items-center gap-1.5 rounded-lg bg-[var(--color-cherry)] px-3 py-1.5 text-[12.5px] font-medium text-[var(--color-on-accent)] transition-colors hover:bg-[var(--color-cherry-bright)]"
              >
                <RotateCw size={13} aria-hidden="true" />
                Restart now
              </button>
            </>
          ) : (
            <button
              type="button"
              onClick={onCancel}
              className="rounded-lg border border-[var(--color-border)] bg-[var(--surface-button-secondary)] px-3 py-1.5 text-[12.5px] font-medium text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--surface-button-secondary-hover)] hover:text-[var(--color-text-primary)]"
            >
              Cancel
            </button>
          )}
        </div>
      ) : null}
    </aside>
  );
}
