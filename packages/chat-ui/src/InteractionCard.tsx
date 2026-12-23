/** @jsxRuntime automatic */
import { useChatHost } from "./ChatHost";
import { Check, HelpCircle, ShieldAlert } from "lucide-react";
import { useMemo, useState } from "react";
import type { PendingInteraction } from "@axiom/chat-core/viewTypes";

export type ElicitationOption = {
  value: string;
  label: string;
  description?: string;
};

export type ElicitationField =
  | {
      kind: "single-select";
      id: string;
      title: string;
      description?: string;
      required: boolean;
      options: ElicitationOption[];
      defaultValue?: string;
    }
  | {
      kind: "multi-select";
      id: string;
      title: string;
      description?: string;
      required: boolean;
      options: ElicitationOption[];
      minItems?: number;
      maxItems?: number;
      defaultValue?: string[];
    }
  | {
      kind: "text";
      id: string;
      title: string;
      description?: string;
      required: boolean;
      minLength?: number;
      maxLength?: number;
      defaultValue?: string;
    };

type AnswerMap = Record<string, string | string[]>;

function nonEmptyString(value: unknown): string | undefined {
  return typeof value === "string" && value.trim().length > 0 ? value : undefined;
}

function nonNegativeInt(value: unknown): number | undefined {
  return typeof value === "number" && Number.isFinite(value) && value >= 0
    ? Math.floor(value)
    : undefined;
}

function parsePlainOptions(raw: unknown): ElicitationOption[] {
  if (!Array.isArray(raw)) return [];
  const seen = new Set<string>();
  const options: ElicitationOption[] = [];
  for (const item of raw) {
    if (typeof item !== "string" || seen.has(item)) continue;
    seen.add(item);
    options.push({ value: item, label: item });
  }
  return options;
}

function parseTitledOptions(raw: unknown): ElicitationOption[] {
  if (!Array.isArray(raw)) return [];
  const seen = new Set<string>();
  const options: ElicitationOption[] = [];
  for (const item of raw) {
    if (!item || typeof item !== "object") continue;
    const option = item as Record<string, unknown>;
    if (typeof option.const !== "string" || seen.has(option.const)) continue;
    seen.add(option.const);
    options.push({
      value: option.const,
      label: nonEmptyString(option.title) ?? option.const,
      description: nonEmptyString(option.description),
    });
  }
  return options;
}

function elicitationSchema(payload: unknown): Record<string, unknown> | null {
  if (!payload || typeof payload !== "object") return null;
  const params = payload as Record<string, unknown>;
  if (params.mode === "url") return null;
  if (params.requestedSchema && typeof params.requestedSchema === "object") {
    return params.requestedSchema as Record<string, unknown>;
  }
  const mode = params.mode && typeof params.mode === "object" ? params.mode as Record<string, unknown> : null;
  if (mode?.schema && typeof mode.schema === "object") {
    return mode.schema as Record<string, unknown>;
  }
  return null;
}

export function parseElicitationFields(payload: unknown): ElicitationField[] {
  const schema = elicitationSchema(payload);
  if (!schema) return [];
  const properties = schema.properties && typeof schema.properties === "object" && !Array.isArray(schema.properties)
    ? schema.properties as Record<string, unknown>
    : null;
  if (!properties) return [];
  const requiredSet = new Set(
    Array.isArray(schema.required)
      ? schema.required.filter((entry): entry is string => typeof entry === "string")
      : [],
  );

  const fields: ElicitationField[] = [];
  for (const [id, value] of Object.entries(properties)) {
    const property = value && typeof value === "object" && !Array.isArray(value)
      ? value as Record<string, unknown>
      : {};
    const title = nonEmptyString(property.title) ?? id;
    const description = nonEmptyString(property.description);
    const required = requiredSet.has(id);

    if (property.type === "array") {
      const items = property.items && typeof property.items === "object" && !Array.isArray(property.items)
        ? property.items as Record<string, unknown>
        : null;
      const options = items?.anyOf
        ? parseTitledOptions(items.anyOf)
        : parsePlainOptions(items?.enum);
      if (options.length === 0) continue;
      const validValues = new Set(options.map((option) => option.value));
      const defaultSet = new Set(
        Array.isArray(property.default)
          ? property.default.filter((entry): entry is string => typeof entry === "string" && validValues.has(entry))
          : [],
      );
      const defaultValue = defaultSet.size > 0
        ? options.map((option) => option.value).filter((entry) => defaultSet.has(entry))
        : undefined;
      fields.push({
        kind: "multi-select",
        id,
        title,
        description,
        required,
        options,
        minItems: nonNegativeInt(property.minItems),
        maxItems: nonNegativeInt(property.maxItems),
        defaultValue,
      });
      continue;
    }

    if ((property.type === "string" || property.type === undefined) && (Array.isArray(property.oneOf) || Array.isArray(property.enum))) {
      const options = Array.isArray(property.oneOf)
        ? parseTitledOptions(property.oneOf)
        : parsePlainOptions(property.enum);
      if (options.length > 0) {
        const validValues = new Set(options.map((option) => option.value));
        const defaultValue = typeof property.default === "string" && validValues.has(property.default)
          ? property.default
          : undefined;
        fields.push({
          kind: "single-select",
          id,
          title,
          description,
          required,
          options,
          defaultValue,
        });
        continue;
      }
    }

    fields.push({
      kind: "text",
      id,
      title,
      description,
      required,
      minLength: nonNegativeInt(property.minLength),
      maxLength: nonNegativeInt(property.maxLength),
      defaultValue: typeof property.default === "string" ? property.default : undefined,
    });
  }
  return fields;
}

export function initialElicitationAnswers(fields: ElicitationField[]): AnswerMap {
  const answers: AnswerMap = {};
  for (const field of fields) {
    if (field.defaultValue !== undefined) {
      answers[field.id] = field.defaultValue;
    }
  }
  return answers;
}

function validSelectedValues(field: Extract<ElicitationField, { kind: "multi-select" }>, raw: unknown): string[] {
  if (!Array.isArray(raw)) return [];
  const selected = new Set(raw.filter((entry): entry is string => typeof entry === "string"));
  return field.options.map((option) => option.value).filter((value) => selected.has(value));
}

export function canSubmitElicitation(fields: ElicitationField[], answers: AnswerMap): boolean {
  if (fields.length === 0) return false;
  for (const field of fields) {
    const raw = answers[field.id];
    if (field.kind === "text") {
      const value = typeof raw === "string" ? raw.trim() : "";
      if (field.required && value.length === 0) return false;
      if (value.length > 0 && field.minLength != null && value.length < field.minLength) return false;
      if (value.length > 0 && field.maxLength != null && value.length > field.maxLength) return false;
      continue;
    }
    if (field.kind === "single-select") {
      const value = typeof raw === "string" ? raw : "";
      const valid = field.options.some((option) => option.value === value);
      if (field.required && !valid) return false;
      if (!field.required && value.length > 0 && !valid) return false;
      continue;
    }
    const selected = validSelectedValues(field, raw);
    if (field.required) {
      const min = Math.max(1, field.minItems ?? 1);
      if (selected.length < min) return false;
      if (field.maxItems != null && selected.length > field.maxItems) return false;
    } else if (selected.length > 0) {
      if (field.minItems != null && selected.length < field.minItems) return false;
      if (field.maxItems != null && selected.length > field.maxItems) return false;
    }
  }
  return true;
}

export function buildElicitationContent(fields: ElicitationField[], answers: AnswerMap): AnswerMap {
  const content: AnswerMap = {};
  for (const field of fields) {
    const raw = answers[field.id];
    if (field.kind === "text") {
      const value = typeof raw === "string" ? raw.trim() : "";
      if (value.length > 0) content[field.id] = value;
      continue;
    }
    if (field.kind === "single-select") {
      const value = typeof raw === "string" ? raw : "";
      if (field.options.some((option) => option.value === value)) {
        content[field.id] = value;
      }
      continue;
    }
    const selected = validSelectedValues(field, raw);
    if (selected.length > 0) {
      content[field.id] = selected;
    }
  }
  return content;
}

export function InteractionCard({ interaction }: { interaction: PendingInteraction }) {
  const api = useChatHost();
  const fields = useMemo(() => parseElicitationFields(interaction.payload), [interaction.payload]);
  const [answers, setAnswers] = useState<AnswerMap>(() => initialElicitationAnswers(fields));
  const payload = interaction.payload && typeof interaction.payload === "object"
    ? interaction.payload as Record<string, unknown>
    : {};
  const options = Array.isArray(payload.options) ? payload.options as Array<Record<string, unknown>> : [];
  const toolCall = payload.toolCall && typeof payload.toolCall === "object" ? payload.toolCall as Record<string, unknown> : {};
  const message = nonEmptyString(payload.message);

  if (interaction.kind === "permission") {
    const allowOption = options.find((option) => option.optionId === "allow_once")
      ?? options.find((option) => option.kind === "allow_once" || option.kind === "allow_always");
    const allowId = typeof allowOption?.optionId === "string" ? allowOption.optionId : "";
    const denyOption = options.find((option) => option.optionId === "reject_once")
      ?? options.find((option) => option.kind === "reject_once" || option.kind === "reject_always");
    const denyId = typeof denyOption?.optionId === "string" ? denyOption.optionId : "";
    return (
      <div className="rounded-xl border border-warning-border bg-warning-soft p-3 text-[12.5px]">
        <div className="mb-2 flex items-center gap-2 text-warning-strong"><ShieldAlert size={14} />Permission requested</div>
        {typeof toolCall.title === "string" ? <p className="mb-3 max-h-60 overflow-y-auto whitespace-pre-wrap break-words text-[var(--color-text-primary)]">{toolCall.title}</p> : null}
        <div className="flex flex-wrap gap-2">
          {allowId ? (
            <button type="button" onClick={() => void api.resolvePermission?.(interaction.id, { outcome: "selected", optionId: allowId })} className="shadow-glass-tile rounded-[8px] bg-[var(--surface-tile)] px-3 py-1.5 text-[var(--color-text-primary)] transition-colors hover:bg-[var(--color-bg-surface-hover)]">
              Allow
            </button>
          ) : null}
          <button
            type="button"
            onClick={() => void api.resolvePermission?.(interaction.id, denyId ? { outcome: "selected", optionId: denyId } : { outcome: "cancelled" })}
            className="rounded-lg px-3 py-1.5 text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-surface-hover)] hover:text-[var(--color-text-primary)]"
          >
            Deny
          </button>
        </div>
      </div>
    );
  }

  const canSubmit = canSubmitElicitation(fields, answers);

  return (
    <div className="shadow-glass-card rounded-xl bg-[var(--surface-card)] p-3 text-[12.5px]">
      <div className="mb-2 flex items-center gap-2 text-[var(--color-text-primary)]"><HelpCircle size={14} />AstreaAI needs your input</div>
      {message ? <p className="mb-3 text-[12px] text-[var(--color-text-tertiary)]">{message}</p> : null}
      <div className="flex flex-col gap-3">
        {fields.length === 0 ? (
          <p className="text-[var(--color-text-secondary)]">This input request did not include any form fields.</p>
        ) : fields.map((field) => {
          if (field.kind === "single-select") {
            const selected = typeof answers[field.id] === "string" ? answers[field.id] as string : "";
            return (
              <fieldset key={field.id} className="flex flex-col gap-1.5 text-[var(--color-text-secondary)]">
                <legend className="mb-1 text-[var(--color-text-secondary)]">
                  <span>{field.title}</span>
                  {!field.required ? <span className="ml-1 text-[11.5px] text-[var(--color-text-tertiary)]">(optional)</span> : null}
                </legend>
                {field.description ? <span className="text-[11.5px] text-[var(--color-text-tertiary)]">{field.description}</span> : null}
                <div role="radiogroup" aria-label={field.title} className="flex flex-col gap-1.5">
                  {field.options.map((option) => {
                    const isSelected = selected === option.value;
                    return (
                      <button
                        key={option.value}
                        type="button"
                        role="radio"
                        aria-checked={isSelected}
                        onClick={() => setAnswers((current) => {
                          if (!field.required && current[field.id] === option.value) {
                            const next = { ...current };
                            delete next[field.id];
                            return next;
                          }
                          return { ...current, [field.id]: option.value };
                        })}
                        className={`flex flex-col items-start rounded-[8px] border px-3 py-2 text-left transition-colors ${
                          isSelected
                            ? "border-[var(--color-border-accent)] bg-[var(--color-bg-surface-hover)] text-[var(--color-text-primary)]"
                            : "border-[var(--color-border)] bg-[var(--color-bg-surface)] text-[var(--color-text-secondary)] hover:border-[var(--border-hover)] hover:text-[var(--color-text-primary)]"
                        }`}
                      >
                        <span>{option.label}</span>
                        {option.description ? <span className="mt-0.5 text-[11.5px] text-[var(--color-text-tertiary)]">{option.description}</span> : null}
                      </button>
                    );
                  })}
                </div>
              </fieldset>
            );
          }

          if (field.kind === "multi-select") {
            const selected = validSelectedValues(field, answers[field.id]);
            const selectedSet = new Set(selected);
            const atMax = field.maxItems != null && selected.length >= field.maxItems;
            return (
              <fieldset key={field.id} className="flex flex-col gap-1.5 text-[var(--color-text-secondary)]">
                <legend className="mb-1 text-[var(--color-text-secondary)]">
                  <span>{field.title}</span>
                  {!field.required ? <span className="ml-1 text-[11.5px] text-[var(--color-text-tertiary)]">(optional)</span> : null}
                  {field.maxItems != null && field.maxItems < field.options.length ? (
                    <span className="ml-1 text-[11.5px] text-[var(--color-text-tertiary)]">(up to {field.maxItems})</span>
                  ) : null}
                </legend>
                {field.description ? <span className="text-[11.5px] text-[var(--color-text-tertiary)]">{field.description}</span> : null}
                <div role="group" aria-label={field.title} className="flex flex-col gap-1.5">
                  {field.options.map((option) => {
                    const isChecked = selectedSet.has(option.value);
                    const isDisabled = atMax && !isChecked;
                    return (
                      <button
                        key={option.value}
                        type="button"
                        role="checkbox"
                        aria-checked={isChecked}
                        disabled={isDisabled}
                        onClick={() => setAnswers((current) => {
                          const currentSet = new Set(validSelectedValues(field, current[field.id]));
                          if (currentSet.has(option.value)) {
                            currentSet.delete(option.value);
                          } else if (field.maxItems == null || currentSet.size < field.maxItems) {
                            currentSet.add(option.value);
                          }
                          const nextValues = field.options.map((item) => item.value).filter((value) => currentSet.has(value));
                          if (nextValues.length === 0) {
                            const next = { ...current };
                            delete next[field.id];
                            return next;
                          }
                          return { ...current, [field.id]: nextValues };
                        })}
                        className={`flex items-start gap-2 rounded-[8px] border px-3 py-2 text-left transition-colors disabled:opacity-45 ${
                          isChecked
                            ? "border-[var(--color-border-accent)] bg-[var(--color-bg-surface-hover)] text-[var(--color-text-primary)]"
                            : "border-[var(--color-border)] bg-[var(--color-bg-surface)] text-[var(--color-text-secondary)] hover:border-[var(--border-hover)] hover:text-[var(--color-text-primary)]"
                        }`}
                      >
                        <span
                          aria-hidden="true"
                          className={`mt-0.5 flex h-3.5 w-3.5 shrink-0 items-center justify-center rounded-[4px] border ${
                            isChecked
                              ? "border-[var(--color-border-accent)] bg-[var(--color-cherry)] text-on-accent"
                              : "border-[var(--color-border)] bg-[var(--color-bg-surface)]"
                          }`}
                        >
                          {isChecked ? <Check size={10} strokeWidth={3} /> : null}
                        </span>
                        <span className="flex flex-col items-start">
                          <span>{option.label}</span>
                          {option.description ? <span className="mt-0.5 text-[11.5px] text-[var(--color-text-tertiary)]">{option.description}</span> : null}
                        </span>
                      </button>
                    );
                  })}
                </div>
              </fieldset>
            );
          }

          const value = typeof answers[field.id] === "string" ? answers[field.id] as string : "";
          return (
            <label key={field.id} className="flex flex-col gap-1 text-[var(--color-text-secondary)]">
              <span>
                <span>{field.title}</span>
                {!field.required ? <span className="ml-1 text-[11.5px] text-[var(--color-text-tertiary)]">(optional)</span> : null}
              </span>
              {field.description ? <span className="text-[11.5px] text-[var(--color-text-tertiary)]">{field.description}</span> : null}
              <input
                value={value}
                onChange={(event) => setAnswers((current) => ({ ...current, [field.id]: event.target.value }))}
                className="rounded-[8px] border border-[var(--color-border)] bg-[var(--color-bg-surface)] px-3 py-2 text-[var(--color-text-primary)] outline-none transition-[border-color,box-shadow] hover:border-[var(--border-hover)] focus:border-[var(--color-border-accent)] focus:shadow-[0_0_0_3px_var(--ring-focus-halo)]"
              />
            </label>
          );
        })}
        <div className="mt-1 flex gap-2">
          <button
            type="button"
            disabled={!canSubmit}
            onClick={() => void api.resolveElicitation?.(interaction.id, { action: "accept", content: buildElicitationContent(fields, answers) })}
            className="rounded-[8px] bg-[var(--color-cherry)] px-3 py-1.5 text-on-accent transition-colors hover:bg-[var(--color-cherry-bright)] disabled:opacity-40"
          >
            Continue
          </button>
          <button type="button" onClick={() => void api.resolveElicitation?.(interaction.id, { action: "decline" })} className="rounded-lg px-3 py-1.5 text-[var(--color-text-tertiary)]">Decline</button>
        </div>
      </div>
    </div>
  );
}
