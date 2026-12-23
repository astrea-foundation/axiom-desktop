import { useChatLocale } from '@axiom/chat-ui/ChatLocale';
import type { UpdateState } from '../../../shared/updates';
import { updateMessages } from '../lib/updateMessages';

export function UpdateError({ error }: { error: UpdateState['error'] }) {
  const { locale } = useChatLocale();
  if (!error) return null;
  const copy = updateMessages[locale];
  return <div className="mt-4 break-words text-[12px] leading-5">
    <p role="alert" className="text-[var(--color-danger-strong)]">
      {typeof error === 'string' ? error : error.dns ? copy.dns : copy.unavailable}
    </p>
    {typeof error !== 'string' && <details className="mt-2 text-[var(--color-text-secondary)]">
      <summary className="cursor-pointer">{copy.details}</summary>
      <p className="mt-2 select-text whitespace-pre-wrap [overflow-wrap:anywhere]">{error.details}</p>
    </details>}
  </div>;
}
