/** @jsxRuntime automatic */
import { LoaderCircle } from "lucide-react";
import { useChatLocale } from "./ChatLocale";
import { classifyQueueWait, formatComposerQueueLabel, type MediaGenerationProgress } from "./queueWait";

export function ComposerPendingStatus({ progress }: { progress?: MediaGenerationProgress }) {
  const { locale, t } = useChatLocale();
  return (
    <div
      className="cm-tile-pending"
      role="status"
      data-queue-state={progress?.stage === "queued" ? classifyQueueWait(progress.queue?.estimatedWaitSeconds).kind : undefined}
    >
      <span className="cm-tile-shimmer" aria-hidden="true" />
      <LoaderCircle size={18} aria-hidden="true" className="animate-spin motion-reduce:animate-none" />
      <span>
        {progress?.stage === "queued"
          ? formatComposerQueueLabel(progress.queue?.estimatedWaitSeconds, locale)
          : progress?.stage === "finishing"
            ? t("composerMode.finishing")
            : progress?.stage === "generating" && progress.percent > 0
              ? t("composerMode.generatingPercent", { percent: progress.percent })
              : t("composerMode.generating")}
      </span>
    </div>
  );
}
