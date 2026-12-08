/** @jsxRuntime automatic */
import { Check } from "lucide-react";
import type { KeyboardEvent, ReactNode } from "react";
import { useChatLocale } from "./ChatLocale";

/** One settings row: title and optional help on the left, its control on the right (or below when stacked). */
export function SettingsRow({ title, description, stacked = false, children }: {
  title: ReactNode; description?: ReactNode; stacked?: boolean; children?: ReactNode;
}) {
  return <div className="settings-row" data-stacked={stacked || undefined}>
    <div className="settings-row-text">
      <h3 className="settings-row-title">{title}</h3>
      {description ? <p className="settings-row-description">{description}</p> : null}
    </div>
    {children ? <div className="settings-row-control">{children}</div> : null}
  </div>;
}

export type ThemeChoice = "light" | "dark" | "system";
const THEME_CHOICES: readonly ThemeChoice[] = ["light", "dark", "system"];

/** A small sketch of the chat in one look; purely decorative. */
function ThemeSketch({ look }: { look: "light" | "dark" }) {
  return <span className="theme-sketch" data-look={look}>
    <span className="theme-sketch-side"><i /><i /><i /></span>
    <span className="theme-sketch-main">
      <i className="theme-sketch-bubble" />
      <i className="theme-sketch-line" />
      <i className="theme-sketch-line" data-short />
      <i className="theme-sketch-composer"><b /></i>
    </span>
  </span>;
}

/** Light, Dark or System as previews of the chat, one radio group with arrow-key selection. */
export function ThemePicker({ value, onChange }: { value: ThemeChoice; onChange(choice: ThemeChoice): void }) {
  const { t } = useChatLocale();
  const move = (event: KeyboardEvent<HTMLDivElement>) => {
    const current = THEME_CHOICES.indexOf(value);
    const step = event.key === "ArrowRight" || event.key === "ArrowDown" ? 1 : event.key === "ArrowLeft" || event.key === "ArrowUp" ? -1 : 0;
    const target = event.key === "Home" ? 0 : event.key === "End" ? THEME_CHOICES.length - 1
      : step ? (current + step + THEME_CHOICES.length) % THEME_CHOICES.length : -1;
    const next = THEME_CHOICES[target];
    if (!next) return;
    event.preventDefault();
    onChange(next);
    (event.currentTarget.children[target] as HTMLElement | undefined)?.focus();
  };
  return <div className="theme-picker" role="radiogroup" aria-label={t("theme.label")} onKeyDown={move}>
    {THEME_CHOICES.map((choice) => <button key={choice} type="button" role="radio" className="theme-choice" data-choice={choice}
      aria-checked={value === choice} tabIndex={value === choice ? 0 : -1} onClick={() => onChange(choice)}>
      <span className="theme-preview" aria-hidden="true">
        {choice === "system" ? <><ThemeSketch look="light" /><ThemeSketch look="dark" /></> : <ThemeSketch look={choice} />}
      </span>
      <span className="theme-choice-label">
        <span>{t(`theme.${choice}`)}</span>
        {value === choice ? <Check size={14} strokeWidth={2.4} aria-hidden="true" /> : null}
      </span>
    </button>)}
  </div>;
}
