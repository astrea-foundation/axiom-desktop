/** @jsxRuntime automatic */
import { X } from "lucide-react";
import { useChatLocale } from "./ChatLocale";
import type { StarterAction } from "./starterActions";

/** A starter's prompt shown as an attachment-style pill, in the composer and in sent messages. */
export function StarterPill({ action, labelId, onRemove }: { action: StarterAction; labelId?: string; onRemove?: () => void }) {
  const { t } = useChatLocale();
  const Icon = action.icon;
  const label = t(action.label);
  return <span className="starter-pill" data-starter-pill={action.id}>
    <span className="starter-pill-icon" aria-hidden="true"><Icon size={13} strokeWidth={2.1} /></span>
    <span id={labelId} className="starter-pill-label">{label}</span>
    {onRemove ? <button type="button" className="starter-pill-remove" aria-label={t("composer.removeStarter", { action: label })} onClick={onRemove}>
      <X size={12} strokeWidth={2.2} aria-hidden="true" />
    </button> : null}
  </span>;
}
