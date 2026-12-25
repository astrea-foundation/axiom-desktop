import { isTemporaryThread } from "@axiom/chat-core/temporaryChat";
import { AttachmentDraftConflict, AttachmentDraftWrites } from "./attachmentDraftWrites";
import { registerUpdateFlush, updateRestartPending } from "./updateFlush";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { MAX_ATTACHMENTS, validatePrompt, type PromptAttachment } from "@axiom/axiom-acp-client/attachments";
import { readAttachment } from "./attachments";
import { localPayloads } from "./localPayloads";

const loadError = "Saved attachments could not be loaded. Paste the files again or reconnect to retry.";

export function useAttachmentDraft(accountId: string | null, threadId: string | null, report: (error: string | null) => void, connectionRevision = 0) {
  const temporary = isTemporaryThread(threadId);
  const account = accountId ?? "anonymous";
  const id = `draft-attachments:${threadId ?? "new"}`;
  const scope = JSON.stringify([account, id]);
  const context = JSON.stringify([scope, connectionRevision]);
  const current = useRef({ account, connectionRevision, context, report });
  current.current = { account, connectionRevision, context, report };
  // A reconnect can select a different native store for the same account.
  // Only unsaved edits survive the connection change, in the write queue.
  const drafts = useMemo(() => new Map<string, PromptAttachment[]>(), [connectionRevision]);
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
  const saveError = "Attachments are kept in this window, but could not be saved. Keep AstreaAI open.";

  useEffect(() => registerUpdateFlush(async reason => {
    // New inputs are locked by the flusher. Finish files already accepted,
    // including pastes waiting for the first encrypted read.
    await Promise.all(processing.current.values());
    const owner = current.current.account;
    await writes.current!.flush(owner);
    if (reason !== "account") await writes.current!.preserveInactive(owner,
      (account, id, draft) => localPayloads.preserveDraft(account, id, draft));
  }), []);

  const load = useCallback((): Promise<void> => {
    if (drafts.has(scope)) return Promise.resolve();
    if (temporary) {
      drafts.set(scope, []);
      changed(value => value + 1);
      return Promise.resolve();
    }
    const existing = reads.current.get(context);
    if (existing) return existing;
    const read = writes.current!.retry(account, id).then(() => {
      if (!currentOwner()) return;
      return localPayloads.get(account, id);
    }).then(payload => {
      if (!currentOwner()) return;
      const attachments = payload?.attachments ?? [];
      validatePrompt("", attachments, true);
      drafts.set(scope, attachments);
      changed(value => value + 1);
    }).catch(error => {
      if (!(error instanceof AttachmentDraftConflict)) throw error;
      if (!currentOwner()) return;
      drafts.set(scope, error.attachments);
      warn(error.message);
      changed(value => value + 1);
    }).finally(() => { reads.current.delete(context); });
    reads.current.set(context, read);
    return read;
  }, [account, context, currentOwner, drafts, id, scope, temporary, warn]);

  useEffect(() => {
    void load().catch(() => warn(loadError));
  }, [load, warn]);

  const replace = (attachments: PromptAttachment[]) => {
    const previous = drafts.get(scope);
    drafts.set(scope, attachments);
    versions.current.set(scope, (versions.current.get(scope) ?? 0) + 1);
    changed(value => value + 1);
    if (temporary) return;
    void writes.current!.write(account, id, attachments, previous).catch(error =>
      warn(error instanceof AttachmentDraftConflict ? error.message : saveError));
  };
  const setAttachments = (attachments: PromptAttachment[]) => {
    if (updateRestartPending() || !currentOwner() || !drafts.has(scope)) return;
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
      const saved = drafts.get(scope);
      if (!saved) return;
      if (saved.length + files.length > MAX_ATTACHMENTS) { warn("Attach at most 10 files per message."); return; }
      const added: PromptAttachment[] = [];
      for (const file of files) {
        added.push(await readAttachment(file));
        if (!currentOwner()) return;
      }
      if (!drafts.has(scope)) return;
      const next = [...(drafts.get(scope) ?? saved), ...added];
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
      processing.current.has(scope) || !drafts.has(scope)) return false;
    const version = versions.current.get(scope) ?? 0;
    if (!temporary) await writes.current!.write(account, id, attachments, drafts.get(scope));
    if (current.current.context !== context || (versions.current.get(scope) ?? 0) !== version) return false;
    drafts.set(scope, attachments);
    versions.current.set(scope, version + 1);
    changed(value => value + 1);
    return true;
  };
  const clearAttachments = (expected: PromptAttachment[]) => {
    if (drafts.get(scope) === expected) setAttachments([]);
  };
  const forgetTemporaryAttachments = (thread: string) => {
    if (isTemporaryThread(thread)) drafts.delete(JSON.stringify([account, `draft-attachments:${thread}`]));
  };
  return { forgetTemporaryAttachments, clearAttachments, setAttachmentsDurable, attachments: drafts.get(scope) ?? [], setAttachments, addFiles,
    attachmentsBusy: processing.current.has(scope) || !drafts.has(scope), attachmentScope: scope };
}
