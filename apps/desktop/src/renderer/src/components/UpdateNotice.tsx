import { ArrowDownToLine, LoaderCircle, RotateCw } from 'lucide-react';
import type { UpdateState } from '../../../shared/updates';

export function UpdateNotice({
  state,
  onOpen,
  onReadyClick,
}: {
  state: UpdateState | null;
  onOpen: (trigger: HTMLButtonElement) => void;
  onReadyClick?: (trigger: HTMLButtonElement) => void;
}) {
  if (!state?.release || !['available', 'downloading', 'ready', 'waiting', 'installing', 'error'].includes(state.status)) return null;
  const ready = state.status === 'ready';
  const waiting = state.status === 'waiting';
  const downloading = state.status === 'downloading';
  const installing = state.status === 'installing';
  const spinning = downloading || waiting || installing;
  const Icon = ready ? RotateCw : spinning ? LoaderCircle : ArrowDownToLine;
  const label = state.status === 'error' ? 'Update failed'
    : ready ? 'Restart to update'
    : waiting ? 'Waiting to restart…'
    : installing ? 'Installing update…'
    : downloading ? 'Downloading update…'
    : `AstreaAI ${state.release.version} is available`;
  const title = ready ? `AstreaAI ${state.release.version} is ready. Restart to update.` : label;
  const ariaLabel = ready ? label : `${label}. View updates`;
  return <button type="button" onClick={event => (ready && onReadyClick ? onReadyClick : onOpen)(event.currentTarget)} title={title} aria-label={ariaLabel}
    className={[
      'no-drag ml-3 inline-flex shrink-0 items-center gap-1.5 rounded-full px-2.5 py-1 text-[11.5px] font-medium transition-colors',
      ready
        ? 'bg-[var(--color-cherry)] text-[var(--color-on-accent)] hover:bg-[var(--color-cherry-bright)]'
        : 'bg-[var(--wash-chip)] text-[var(--color-text-secondary)] hover:bg-[var(--wash-hover)] hover:text-[var(--color-text-primary)]',
    ].join(' ')}>
    <Icon size={13} className={spinning ? 'animate-spin motion-reduce:animate-none' : ''} aria-hidden="true" />
    <span className={ready ? undefined : 'hidden sm:inline'}>{label}</span>
  </button>;
}
