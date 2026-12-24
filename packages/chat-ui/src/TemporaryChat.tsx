/** @jsxRuntime automatic */
import { HatGlasses } from "lucide-react";
import { useChatHost } from "./ChatHost";
import { useChatLocale } from "./ChatLocale";

export function useTemporaryChatLifetime() {
  const { t } = useChatLocale();
  return t(useChatHost().chrome ? "temporary.desktop" : "temporary.web");
}

export function TemporaryChatBadge({ mode, onClick }: { mode: "new" | "active" | "row"; onClick: () => void }) {
  const { t } = useChatLocale();
  const lifetime = useTemporaryChatLifetime();
  const label = t(mode === "new" ? "temporary.new" : "temporary.options");
  const appearance = {
    new: "w-7 rounded-full text-[var(--color-text-secondary)]",
    active: "rounded-full bg-[var(--wash-chip)] px-2.5 text-[var(--color-text-primary)]",
    row: "ml-0.5 w-7 rounded-lg text-[var(--color-text-secondary)]",
  };
  return (
    <button type="button" onClick={onClick} aria-label={label} data-temporary-chat={mode}
      aria-haspopup={mode === "new" ? undefined : "dialog"} title={mode === "new" ? label : lifetime}
      className={`no-drag pointer-events-auto inline-flex h-7 shrink-0 cursor-pointer items-center justify-center gap-1.5 whitespace-nowrap text-[12px] font-medium transition-colors hover:bg-[var(--wash-chip-hover)] hover:text-[var(--color-text-primary)] ${appearance[mode]}`}>
      <HatGlasses size={mode === "new" ? 18 : 16} aria-hidden="true" />
      {mode === "active" && <span>{t("temporary.label")}</span>}
    </button>
  );
}

export function TemporaryChatIntro() {
  const { t } = useChatLocale();
  const lifetime = useTemporaryChatLifetime();
  return (
    <div className="animate-fade-in mx-auto my-auto flex max-w-[380px] flex-col items-center gap-2 px-3 py-6 text-center">
      <div className="mb-2 grid size-14 place-items-center rounded-full bg-[var(--wash-chip)]">
        <HatGlasses size={30} strokeWidth={1.7} aria-hidden="true" />
      </div>
      <h2 className="text-[23px] font-medium tracking-tight">{t("temporary.title")}</h2>
      <p className="text-[14px] leading-[1.55] text-[var(--color-text-secondary)]">{lifetime}</p>
      <p className="text-[13px] leading-5 text-[var(--color-text-tertiary)]">{t("temporary.storage")}</p>
    </div>
  );
}
