/** @jsxRuntime automatic */
import { ArrowRight, Hourglass, Sparkles, X } from "lucide-react";
import { useChatLocale } from "./ChatLocale";

/**
 * Free-trial milestones. "trial-early" is the gentle hint after some use;
 * "trial-low" says the trial is nearly used up. The host decides which one
 * applies and remembers dismissals; this component only presents it.
 */
export type UsageNudgeMilestone = "trial-early" | "trial-low";

export interface UsageNudgeProps {
  milestone: UsageNudgeMilestone;
  /** Dollars left in the free trial, already formatted ("$0.19"). The trial is dollars, never credits. */
  trialRemaining?: string;
  /** Cheapest plan price per month, already formatted ("$2.50"). Omitted when the catalog is unavailable. */
  planFrom?: string;
  onSeePlans: () => void;
  onDismiss: () => void;
}

/** Sits on the composer's top edge so it reads as part of the composer, not a banner over the chat. */
export function UsageNudge({ milestone, trialRemaining, planFrom, onSeePlans, onDismiss }: UsageNudgeProps) {
  const { t } = useChatLocale();
  const low = milestone === "trial-low";
  const Icon = low ? Hourglass : Sparkles;
  const message = low
    ? trialRemaining ? t("nudge.trialLow", { amount: trialRemaining }) : t("nudge.trialLowNoAmount")
    : planFrom ? t("nudge.trialEarly", { price: planFrom }) : t("nudge.trialEarlyNoPrice");
  // Phones get a shorter line so the tab stays at most two lines tall; the button carries the ask.
  const short = low
    ? trialRemaining ? t("nudge.trialLowShort", { amount: trialRemaining }) : t("nudge.trialLowShortNoAmount")
    : planFrom ? t("nudge.trialEarlyShort", { price: planFrom }) : t("nudge.trialEarlyShortNoPrice");
  return <div role="status" data-usage-nudge={milestone} className="usage-nudge">
    <Icon size={14} strokeWidth={2} aria-hidden="true" className="usage-nudge-icon" />
    <p className="usage-nudge-text"><span className="usage-nudge-long">{message}</span><span className="usage-nudge-short">{short}</span></p>
    <button type="button" className="usage-nudge-action" onClick={onSeePlans}>
      {t("nudge.seePlans")}{low ? null : <ArrowRight size={13} aria-hidden="true" />}
    </button>
    <button type="button" className="usage-nudge-close" aria-label={t("notice.dismiss")} title={t("notice.dismiss")} onClick={onDismiss}>
      <X size={14} aria-hidden="true" />
    </button>
  </div>;
}
