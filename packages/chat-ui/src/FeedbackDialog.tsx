/** @jsxRuntime automatic */
import { useId, useLayoutEffect, useRef, useState } from "react";
import { CheckCircle2 } from "lucide-react";
import { useChatLocale } from "./ChatLocale";

export type FeedbackCategory = "bug" | "broken_feature" | "performance" | "ui_ux" | "other";

// This allowlist drives both the displayed values and the submission. Never
// spread arbitrary host state or error text into the feedback payload.
const DIAGNOSTIC_FIELDS = [
  ["appVersion", "feedback.field.version", 40],
  ["os", "feedback.field.os", 40],
  ["arch", "feedback.field.arch", 40],
  ["browserFamily", "feedback.field.browser", 40],
  ["locale", "language.label", 20],
  ["modelId", "privacy.fact.model", 120],
  ["surfaceContext", "feedback.field.context", 80],
  ["errorCode", "feedback.field.errorCode", 80],
] as const;
type DiagnosticFields = Partial<Record<(typeof DIAGNOSTIC_FIELDS)[number][0], string>>;

export type FeedbackSubmitPayload = {
  category: FeedbackCategory;
  title?: string;
  description: string;
} & (
  | { includeDiagnostics: false; diagnostics?: never }
  | { includeDiagnostics: true; diagnostics: DiagnosticFields }
);

export type FeedbackSubmitResult =
  | { ok: true; id: string; status: string }
  | {
      ok: false;
      code: "rate_limited" | "unauthenticated" | "validation" | "unavailable";
      message?: string;
      retryAfterSeconds?: number;
    };

export interface FeedbackDialogProps {
  initialCategory?: FeedbackCategory;
  diagnostics: DiagnosticFields;
  onCancel: () => void;
  onSubmit: (payload: FeedbackSubmitPayload) => Promise<FeedbackSubmitResult>;
}

const CATEGORIES: readonly FeedbackCategory[] = [
  "bug",
  "broken_feature",
  "performance",
  "ui_ux",
  "other",
];

const DESCRIPTION_MIN_LENGTH = 10;
const DESCRIPTION_MAX_LENGTH = 4000;
const TITLE_MAX_LENGTH = 120;

export function FeedbackDialog({
  initialCategory = "bug",
  diagnostics,
  onCancel,
  onSubmit,
}: FeedbackDialogProps) {
  const { t } = useChatLocale();
  const ref = useRef<HTMLDialogElement>(null);
  const selectRef = useRef<HTMLSelectElement>(null);
  const mounted = useRef(false);
  const submittingRef = useRef(false);

  const [category, setCategory] = useState<FeedbackCategory>(initialCategory);
  const [title, setTitle] = useState("");
  const [description, setDescription] = useState("");
  // Privacy invariant: optional diagnostics must default to unchecked.
  const [includeDiagnostics, setIncludeDiagnostics] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [submitted, setSubmitted] = useState<{ id: string; status: string } | null>(null);

  const diagnosticsPreview = DIAGNOSTIC_FIELDS.flatMap(([key, label, limit]) => {
    const value = diagnostics[key]?.trim();
    return value && value.length <= limit && !/[\u0000-\u001f\u007f-\u009f]/u.test(value)
      ? [{ key, label: t(label), value }]
      : [];
  });
  const titleId = useId();
  const errorId = useId();

  useLayoutEffect(() => {
    mounted.current = true;
    const dialog = ref.current!;
    dialog.showModal();
    selectRef.current?.focus({ preventScroll: true });
    return () => {
      mounted.current = false;
      if (dialog.open) dialog.close();
    };
  }, []);

  const finish = () => {
    ref.current?.close();
    onCancel();
  };

  const trimmedDescription = description.trim();
  const length = Array.from(trimmedDescription).length;
  const descriptionTooShort = length > 0 && length < DESCRIPTION_MIN_LENGTH;
  const canSubmit = !submitting && length >= DESCRIPTION_MIN_LENGTH && length <= DESCRIPTION_MAX_LENGTH;

  const formatRateLimitWait = (seconds?: number): string => {
    const safeSeconds = Math.max(1, Math.ceil(seconds ?? 60));
    if (safeSeconds >= 60) {
      return t("feedback.waitMinutes", { count: Math.ceil(safeSeconds / 60) });
    }
    return t("feedback.waitSeconds", { count: safeSeconds });
  };

  const mapSubmitError = (result: Extract<FeedbackSubmitResult, { ok: false }>): string => {
    if (result.code === "rate_limited") {
      return t("feedback.rateLimited", { wait: formatRateLimitWait(result.retryAfterSeconds) });
    }
    if (result.code === "unauthenticated") {
      return t("feedback.unauthenticated");
    }
    return t(result.code === "validation" ? "feedback.validation" : "feedback.failed");
  };

  return (
    <dialog
      ref={ref}
      aria-modal="true"
      aria-labelledby={titleId}
      onCancel={(event) => {
        event.preventDefault();
        if (!submittingRef.current) finish();
      }}
      onKeyDown={(event) => {
        if (event.key !== "Tab") return;
        const controls = ref.current?.querySelectorAll<HTMLElement>(
          "select:not(:disabled), input:not(:disabled), textarea:not(:disabled), button:not(:disabled)",
        );
        const first = controls?.[0];
        const last = controls?.[controls.length - 1];
        if (event.shiftKey && document.activeElement === first) {
          event.preventDefault();
          last?.focus();
        } else if (!event.shiftKey && document.activeElement === last) {
          event.preventDefault();
          first?.focus();
        }
      }}
      className="no-drag glass-panel-solid shadow-glass-pop m-auto w-[500px] max-w-[calc(100%_-_40px)] rounded-[22px] border-0 p-7 text-[var(--color-text-primary)] backdrop:bg-[var(--surface-scrim)]"
    >
      {submitted ? (
        <div className="space-y-4">
          <div className="flex items-center gap-2.5">
            <CheckCircle2 size={20} className="shrink-0 text-[var(--color-cherry)]" aria-hidden="true" />
            <h2 id={titleId} className="text-[20px] font-medium tracking-tight">{t("feedback.sentTitle")}</h2>
          </div>
          <p className="text-[13.5px] leading-relaxed text-[var(--color-text-secondary)]">
            {t("feedback.sentBody", { id: submitted.id })}
          </p>
          <div className="mt-6 flex justify-end">
            <button
              type="button"
              autoFocus
              onClick={finish}
              className="rounded-lg bg-[var(--color-cherry)] px-4 py-2 text-[13px] font-medium text-on-accent hover:bg-[var(--color-cherry-bright)]"
            >
              {t("feedback.close")}
            </button>
          </div>
        </div>
      ) : (
        <form
          onSubmit={async (event) => {
            event.preventDefault();
            if (submittingRef.current) return;
            if (!canSubmit) {
              setError(t("feedback.descriptionHint"));
              return;
            }
            submittingRef.current = true;
            setSubmitting(true);
            setError(null);
            try {
              const trimmedTitle = title.trim();
              const result = await onSubmit({
                category,
                ...(trimmedTitle ? { title: trimmedTitle } : {}),
                description: trimmedDescription,
                ...(includeDiagnostics ? {
                  includeDiagnostics: true,
                  diagnostics: Object.fromEntries(diagnosticsPreview.map(({ key, value }) => [key, value])),
                } : { includeDiagnostics: false }),
              });
              if (!mounted.current) return;
              if (result.ok) {
                setSubmitted({ id: result.id, status: result.status });
              } else {
                setError(mapSubmitError(result));
              }
            } catch {
              if (mounted.current) setError(t("feedback.failed"));
            } finally {
              submittingRef.current = false;
              if (mounted.current) setSubmitting(false);
            }
          }}
        >
          <h2 id={titleId} className="text-[20px] font-medium tracking-tight">{t("feedback.title")}</h2>
          <p className="mt-1.5 text-[13px] text-[var(--color-text-secondary)]">{t("feedback.subtitle")}</p>

          <label className="mt-4 block text-[13px] text-[var(--color-text-secondary)]">
            {t("feedback.categoryLabel")}
            <select
              ref={selectRef}
              value={category}
              disabled={submitting}
              onChange={(event) => {
                const next = CATEGORIES.find(item => item === event.target.value);
                if (next) setCategory(next);
              }}
              className="mt-1.5 block w-full rounded-lg border border-[var(--color-border-default)] bg-[var(--wash-chip)] px-3 py-2 text-[13.5px] text-[var(--color-text-primary)] outline-none focus:ring-1 focus:ring-[var(--color-text-tertiary)]"
            >
              {CATEGORIES.map((item) => (
                <option key={item} value={item}>
                  {t(`feedback.category.${item}`)}
                </option>
              ))}
            </select>
          </label>

          <label className="mt-3.5 block text-[13px] text-[var(--color-text-secondary)]">
            {t("feedback.summaryLabel")}
            <input
              type="text"
              value={title}
              maxLength={TITLE_MAX_LENGTH}
              disabled={submitting}
              placeholder={t("feedback.summaryPlaceholder")}
              onChange={(event) => {
                setTitle(event.target.value);
                setError(null);
              }}
              className="mt-1.5 block w-full rounded-lg border border-[var(--color-border-default)] bg-[var(--wash-chip)] px-3 py-2 text-[13.5px] text-[var(--color-text-primary)] outline-none focus:ring-1 focus:ring-[var(--color-text-tertiary)]"
            />
          </label>

          <label className="mt-3.5 block text-[13px] text-[var(--color-text-secondary)]">
            {t("feedback.descriptionLabel")}
            <textarea
              required
              rows={4}
              value={description}
              minLength={DESCRIPTION_MIN_LENGTH}
              maxLength={DESCRIPTION_MAX_LENGTH}
              disabled={submitting}
              placeholder={t("feedback.descriptionPlaceholder")}
              aria-invalid={descriptionTooShort || !!error}
              aria-describedby={descriptionTooShort || error ? errorId : undefined}
              onChange={(event) => {
                setDescription(event.target.value);
                setError(null);
              }}
              className="mt-1.5 block w-full resize-y rounded-lg border border-[var(--color-border-default)] bg-[var(--wash-chip)] px-3 py-2 text-[13.5px] leading-relaxed text-[var(--color-text-primary)] outline-none focus:ring-1 focus:ring-[var(--color-text-tertiary)]"
            />
          </label>

          {descriptionTooShort ? (
            <p id={errorId} className="mt-1.5 text-[12px] text-[var(--color-text-tertiary)]">
              {t("feedback.descriptionHint")}
            </p>
          ) : null}

          <div className="mt-4 rounded-xl bg-[var(--wash-row)] p-3">
            <label className="flex cursor-pointer items-start gap-2.5 text-[13px] text-[var(--color-text-primary)]">
              <input
                type="checkbox"
                checked={includeDiagnostics}
                disabled={submitting}
                onChange={(event) => setIncludeDiagnostics(event.target.checked)}
                className="mt-0.5 h-4 w-4 shrink-0 accent-[var(--color-cherry)]"
              />
              <span className="min-w-0">
                <span className="block font-medium">{t("feedback.diagnosticsLabel")}</span>
                <span className="mt-1 block text-[12px] leading-relaxed text-[var(--color-text-tertiary)]">
                  {t("feedback.diagnosticsPrivacy")}
                </span>
              </span>
            </label>
            {includeDiagnostics ? (
              <dl className="mt-2 space-y-1 pl-6 text-[12px] text-[var(--color-text-tertiary)]">
                {diagnosticsPreview.map((entry) => (
                  <div key={entry.key} className="flex gap-2">
                    <dt className="shrink-0 font-medium text-[var(--color-text-secondary)]">{entry.label}:</dt>
                    <dd className="min-w-0 break-all font-mono text-[11.5px]">{entry.value}</dd>
                  </div>
                ))}
              </dl>
            ) : null}
          </div>

          {error && !descriptionTooShort ? (
            <p id={errorId} role="alert" className="mt-3 text-[13px] text-[var(--color-danger-strong)]">
              {error}
            </p>
          ) : null}

          <div className="mt-6 flex justify-end gap-2">
            <button
              type="button"
              disabled={submitting}
              onClick={finish}
              className="rounded-lg bg-[var(--wash-chip)] px-4 py-2 text-[13px] hover:bg-[var(--wash-chip-hover)] disabled:opacity-50"
            >
              {t("action.cancel")}
            </button>
            <button
              type="submit"
              disabled={!canSubmit}
              className="rounded-lg bg-[var(--color-cherry)] px-4 py-2 text-[13px] font-medium text-on-accent hover:bg-[var(--color-cherry-bright)] disabled:opacity-50"
            >
              {submitting ? t("feedback.submitting") : t("feedback.submit")}
            </button>
          </div>
        </form>
      )}
    </dialog>
  );
}
