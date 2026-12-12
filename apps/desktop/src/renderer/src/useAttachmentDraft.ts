import { AttachmentDraftWrites } from "./attachmentDraftWrites";
import { registerUpdateFlush, updateRestartPending } from "./updateFlush";
import { useCallback, useEffect, useRef, useState } from "react";
import { MAX_ATTACHMENTS, validatePrompt, type PromptAttachment } from "@axiom/axiom-acp-client/attachments";
import { readAttachment } from "./attachments";
import { localPayloads } from "./localPayloads";

const loadError = "Saved attachments could not be loaded. Paste the files again or reconnect to retry.";

export function useAttachmentDraft(accountId: string | null, threadId: string | null, report: (error: string | null) => void, connectionRevision = 0) {
  const account = accountId ?? "anonymous";
  const id = `draft-attachments:${threadId ?? "new"}`;
  const scope = JSON.stringify([account, id]);
  const context = JSON.stringify([scope, connectionRevision]);
  const current = useRef({ account, connectionRevision, context, report });
  current.current = { account, connectionRevision, context, report };
  const drafts = useRef(new Map<string, PromptAttachment[]>());
  const reads = useRef(new Map<string, Promise<void>>());
  const processing = useRef(new Map<string, Promise<void>>());
  const queued = useRef(new Map<string, number>());
  const versions = useRef(new Map<string, number>());
  const writes = useRef<AttachmentDraftWrites | null>(null);
  if (!writes.current) writes.current = new AttachmentDraftWrites(localPayloads);
  const [, changed] = useState(0);

  const currentOwner = useCallback(() => current.current.account === account &&
    current.current.connectionRevision === connectionRevision, [account, connectionRevision]);
  const warn = useCallback((message: string) => {
    if (current.current.context === context) current.current.report(message);
  }, [context]);
  const saveError = "Attachments are kept in this window, but could not be saved. Keep Axiom open.";

  useEffect(() => registerUpdateFlush(async reason => {
    // New inputs are locked by the flusher. Finish files already accepted,
    // including pastes waiting for the first encrypted read.
    await Promise.all(processing.current.values());
    await writes.current!.flush(reason === "account" ? current.current.account : undefined);
  }), []);

  const load = useCallback((): Promise<void> => {
    if (drafts.current.has(scope)) return Promise.resolve();
    const existing = reads.current.get(context);
    if (existing) return existing;
    const read = localPayloads.get(account, id).then(payload => {
      if (!currentOwner()) return;
      const attachments = payload?.attachments ?? [];
      validatePrompt("", attachments, true);
      drafts.current.set(scope, attachments);
      changed(value => value + 1);
    }).finally(() => { reads.current.delete(context); });
    reads.current.set(context, read);
    return read;
  }, [account, context, currentOwner, id, scope]);

  useEffect(() => {
    void writes.current!.retry(account, id).catch(() => warn(saveError));
    void load().catch(() => warn(loadError));
  }, [account, id, load, warn]);

  const replace = (attachments: PromptAttachment[]) => {
    drafts.current.set(scope, attachments);
    versions.current.set(scope, (versions.current.get(scope) ?? 0) + 1);
    changed(value => value + 1);
    void writes.current!.write(account, id, attachments).catch(() => warn(saveError));
  };
  const setAttachments = (attachments: PromptAttachment[]) => {
    if (updateRestartPending() || !currentOwner() || !drafts.current.has(scope)) return;
    replace(attachments);
  };
  const addFiles = async (files: File[]) => {
    if (updateRestartPending() || !currentOwner() || !files.length) return;
    const count = (queued.current.get(scope) ?? 0) + files.length;
    if (count > MAX_ATTACHMENTS) { warn("Attach at most 10 files per message."); return; }
    queued.current.set(scope, count);
    const previous = processing.current.get(scope);
    const process = async () => {
      await previous?.catch(() => {});
      if (!currentOwner()) return;
      try { await load(); }
      catch { throw new Error(loadError); }
      if (!currentOwner()) return;
      const saved = drafts.current.get(scope);
      if (!saved) return;
      if (saved.length + files.length > MAX_ATTACHMENTS) { warn("Attach at most 10 files per message."); return; }
      const added: PromptAttachment[] = [];
      for (const file of files) {
        added.push(await readAttachment(file));
        if (!currentOwner()) return;
      }
      const next = [...(drafts.current.get(scope) ?? saved), ...added];
      validatePrompt("", next);
      replace(next);
    };
    // The close barrier needs the rejecting operation, even though the
    // interactive caller reports the error locally.
    const operation = process();
    processing.current.set(scope, operation);
    changed(value => value + 1);
    try { await operation; }
    catch (error) { warn(error instanceof Error ? error.message : "The file could not be read."); }
    finally {
      const remaining = (queued.current.get(scope) ?? 0) - files.length;
      if (remaining) queued.current.set(scope, remaining);
      else queued.current.delete(scope);
      if (processing.current.get(scope) === operation) processing.current.delete(scope);
      changed(value => value + 1);
    }
  };
  const setAttachmentsDurable = async (attachments: PromptAttachment[]) => {
    if (updateRestartPending() || current.current.context !== context ||
      processing.current.has(scope) || !drafts.current.has(scope)) return false;
    const version = versions.current.get(scope) ?? 0;
    await writes.current!.write(account, id, attachments);
    if (current.current.context !== context || (versions.current.get(scope) ?? 0) !== version) return false;
    drafts.current.set(scope, attachments);
    versions.current.set(scope, version + 1);
    changed(value => value + 1);
    return true;
  };
  const clearAttachments = (expected: PromptAttachment[]) => {
    if (drafts.current.get(scope) === expected) setAttachments([]);
  };
  return { clearAttachments, setAttachmentsDurable, attachments: drafts.current.get(scope) ?? [], setAttachments, addFiles,
    attachmentsBusy: processing.current.has(scope) || !drafts.current.has(scope), attachmentScope: scope };
}
