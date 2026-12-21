import type { DraftRecovery } from "../../shared/draft-recovery";
import type { PayloadStore } from "@axiom/chat-core/localPayloads";
import { validatePrompt, type PromptAttachment } from "@axiom/axiom-acp-client/attachments";

interface PendingAttachments {
  account: string;
  id: string;
  attachments: PromptAttachment[];
  previous?: PromptAttachment[];
  retry?: Promise<void>;
}

function sameFile(a: PromptAttachment, b: PromptAttachment) {
  if (a.name !== b.name || a.kind !== b.kind) return false;
  if (a.kind === "text") return b.kind === "text" && a.text === b.text;
  if (a.kind === "file") return b.kind === "file" && a.file.mimeType === b.file.mimeType && a.file.data === b.file.data;
  return b.kind === "image" && a.image.mimeType === b.image.mimeType && a.image.data === b.image.data;
}

// Only additions and removals relative to the last known draft belong to
// this window. Count equal copies so a lost acknowledgement cannot duplicate
// a paste, and preserve the order of the current native files.
export function reconcile(previous: PromptAttachment[], edited: PromptAttachment[], saved: PromptAttachment[]) {
  const count = (items: PromptAttachment[], file: PromptAttachment) =>
    items.filter(item => sameFile(item, file)).length;
  const result = saved.filter((file, index) => {
    const occurrence = count(saved.slice(0, index + 1), file);
    return occurrence <= count(edited, file) || occurrence > count(previous, file);
  });
  for (const [index, file] of edited.entries()) {
    const occurrence = count(edited.slice(0, index + 1), file);
    if (occurrence > Math.max(count(saved, file), count(previous, file))) result.push(file);
  }
  return result;
}

// Show the unsaved combination so the user can choose which files to
// remove. Neither the encrypted draft nor a close can commit it as-is.
export class AttachmentDraftConflict extends Error {
  constructor(readonly attachments: PromptAttachment[], reason: string) {
    super(reason + " Remove files from the combined draft before closing.");
  }
}

/** A failed or stale-account write keeps the latest array until its owner can
 * retry. An older completion cannot acknowledge a newer edit. */
export class AttachmentDraftWrites {
  private pending = new Map<string, PendingAttachments>();
  constructor(private store: PayloadStore) {}
  private key(account: string, id: string) { return JSON.stringify([account, id]); }
  private async commit(value: PendingAttachments): Promise<void> {
    const key = this.key(value.account, value.id);
    try { validatePrompt("", value.attachments, true); }
    catch (error) {
      throw new AttachmentDraftConflict(value.attachments, error instanceof Error ? error.message : "The combined draft is too large.");
    }
    await this.store.put(value.account, value.id, { text: "", attachments: value.attachments });
    const next = this.pending.get(key);
    if (next === value) this.pending.delete(key);
    else if (next && next.previous === value.previous) next.previous = value.attachments;
  }
  write(account: string, id: string, attachments: PromptAttachment[], previous?: PromptAttachment[]): Promise<void> {
    const key = this.key(account, id);
    const value = { account, id, attachments, previous: this.pending.get(key)?.previous ?? previous };
    this.pending.set(key, value);
    return this.commit(value);
  }
  async retry(account: string, id: string): Promise<void> {
    const key = this.key(account, id);
    const value = this.pending.get(key);
    if (!value) return;
    if (value.retry) return value.retry;
    const retry = async () => {
      if (value.previous) {
        const saved = (await this.store.get(account, id))?.attachments ?? [];
        if (this.pending.get(key) !== value) return;
        value.attachments = reconcile(value.previous, value.attachments, saved);
        value.previous = saved;
      }
      await this.commit(value);
    };
    // A close concurrent with reconnect must wait for the very same result.
    value.retry = retry();
    try { await value.retry; }
    finally { value.retry = undefined; }
  }
  async preserveInactive(account: string, preserve: (account: string, id: string, draft: DraftRecovery) => Promise<void>) {
    for (const value of this.pending.values()) {
      if (value.account === account || value.account === "anonymous") continue;
      await preserve(value.account, value.id, { kind: "files", attachments: value.attachments, previous: value.previous });
    }
  }
  async flush(account?: string): Promise<void> {
    const drafts = [...this.pending.values()].filter(value => account === undefined || value.account === account);
    await Promise.all(drafts.map(value => this.retry(value.account, value.id)));
  }
}
