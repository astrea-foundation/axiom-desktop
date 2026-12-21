import type { PromptAttachment } from "@axiom/chat-core/viewTypes";
import { promptPayload } from "./local-payload";

export type DraftRecovery =
  | { kind: "text"; text: string; loaded: boolean; adoption?: { text: string; attempted?: string } }
  | { kind: "files"; attachments: PromptAttachment[]; previous?: PromptAttachment[] };

export function validDraftId(account: string, id: string) {
  return !!account && account !== "anonymous" && account.length <= 512 && id.length <= 2048 &&
    (id.startsWith("axiom.draft.v1:" + encodeURIComponent(account) + ":") || id.startsWith("draft-attachments:"));
}

function record(value: unknown): value is Record<string, unknown> {
  return !!value && typeof value === "object" && !Array.isArray(value);
}

export function validateDraft(account: string, id: string, value: unknown): DraftRecovery {
  if (!validDraftId(account, id) || !record(value)) throw new Error("Invalid draft owner");
  if (value.kind === "text" && id.startsWith("axiom.draft.v1:") && typeof value.loaded === "boolean") {
    const { text } = promptPayload({ text: value.text, attachments: [] });
    const draft: DraftRecovery = { kind: "text", text, loaded: value.loaded };
    if (value.adoption !== undefined) {
      if (!record(value.adoption) || value.loaded) throw new Error("Invalid early draft");
      draft.adoption = { text: promptPayload({ text: value.adoption.text, attachments: [] }).text };
      if (value.adoption.attempted !== undefined) {
        draft.adoption.attempted = promptPayload({ text: value.adoption.attempted, attachments: [] }).text;
      }
    }
    return draft;
  }
  if (value.kind === "files" && id.startsWith("draft-attachments:")) {
    const { attachments } = promptPayload({ text: "", attachments: value.attachments });
    const previous = value.previous === undefined ? undefined : promptPayload({ text: "", attachments: value.previous }).attachments;
    return { kind: "files", attachments, previous };
  }
  throw new Error("Invalid draft recovery");
}
