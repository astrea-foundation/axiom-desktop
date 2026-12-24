import { isTemporaryThread } from "@axiom/chat-core/temporaryChat";
import { registerUpdateFlush, updateRestartPending } from "./updateFlush";
import { useCallback, useEffect, useRef, useState, type SetStateAction } from "react";
import { localPayloads } from "./localPayloads";

const key = (account: string | null, thread: string | null) =>
  `axiom.draft.v1:${encodeURIComponent(account ?? "anonymous")}:${encodeURIComponent(thread ?? "new")}`;

interface Draft {
  account: string;
  id: string;
  // Before the first successful read this contains only what the user saw and typed.
  text: string;
  loaded: boolean;
  temporary: boolean;
  revision: number;
  version: number;
  // Claimed by this account, but not visible until encrypted storage confirms it.
  adoption?: { text: string; attempted?: string };
  pending?: { text: string };
  timer?: ReturnType<typeof setTimeout>;
  read?: { revision: number; result: Promise<void> };
}

async function commit(draft: Draft) {
  clearTimeout(draft.timer);
  const pending = draft.pending;
  if (!pending) return;
  if (!draft.loaded) throw new Error("Saved text has not loaded. Keep AstreaAI open and retry.");
  await localPayloads.put(draft.account, draft.id, { text: pending.text, attachments: [] });
  if (draft.pending === pending) draft.pending = undefined;
}

/** Anonymous drafts stay in memory. A close or account transition waits for
 * the original encrypted value before committing any early keystrokes. */
export function useAccountDraft(accountId: string | null, threadId: string | null = null,
  report: (error: string | null) => void = () => {}, connectionRevision = 0) {
  const drafts = useRef(new Map<string, Draft>());
  const current = useRef({ accountId, connectionRevision, report });
  current.current = { accountId, connectionRevision, report };
  const [, changed] = useState(0);
  const draftFor = useCallback((thread: string | null) => {
    const id = key(accountId, thread);
    let draft = drafts.current.get(id);
    // A fresh connection can point to a different native runtime. Re-read
    // clean copies. Dirty edits stay associated with their original owner.
    if (!draft || (draft.revision !== connectionRevision && !draft.pending)) {
      draft = { id, account: accountId ?? "anonymous", text: "", loaded: isTemporaryThread(thread), temporary: isTemporaryThread(thread), version: 0, revision: connectionRevision };
      drafts.current.set(id, draft);
    }
    draft.revision = connectionRevision;
    return draft;
  }, [accountId, connectionRevision]);
  const active = draftFor(threadId);
  const currentOwner = useCallback(() => current.current.accountId === accountId
    && current.current.connectionRevision === connectionRevision, [accountId, connectionRevision]);
  const failed = useCallback(() => {
    if (currentOwner()) current.current.report("Your draft is kept in this window. Edit to retry loading or saving it, or reconnect before closing.");
  }, [currentOwner]);

  const load = useCallback((draft: Draft): Promise<void> => {
    if (draft.loaded) return Promise.resolve();
    if (draft.read?.revision === connectionRevision) return draft.read.result;
    const read = async () => {
      const saved = await localPayloads.get(draft.account, draft.id, !!draft.pending);
      if (!currentOwner()) throw new Error("Draft owner changed during load.");
      const anonymous = drafts.current.get(key(null, null));
      if (accountId && draft.id === key(accountId, null) && !saved?.text && !draft.adoption && anonymous?.text) {
        // Claim this in-memory value for one owner before yielding. A runtime
        // change or lost write acknowledgement must not offer it to a second
        // account. The pending marker keeps it retryable and blocks close.
        draft.adoption = { text: anonymous.text };
        draft.pending ??= { text: draft.text };
        clearTimeout(anonymous.timer);
        anonymous.pending = undefined;
        anonymous.text = "";
        anonymous.version++;
        await localPayloads.remove("anonymous", anonymous.id);
      }
      let prefix = saved?.text ?? "";
      if (draft.adoption) {
        if (!currentOwner()) throw new Error("Draft owner changed during sign-in.");
        // A lost acknowledgement can leave the attempted text already saved.
        // Preserve a distinct draft from a reconnected runtime as well.
        if (prefix !== draft.adoption.attempted && prefix !== draft.adoption.text) {
          prefix = prefix ? prefix + "\n\n" + draft.adoption.text : draft.adoption.text;
          draft.adoption.attempted = prefix;
          await localPayloads.put(draft.account, draft.id, { text: prefix, attachments: [] });
          if (!currentOwner()) throw new Error("Draft owner changed during sign-in.");
        }
        // Only the prefix was saved. Edits during the write still need a flush.
        if (!draft.text) draft.pending = undefined;
      }
      // Merge exactly once. An empty early edit leaves the unseen prefix intact.
      draft.text = prefix + draft.text;
      draft.adoption = undefined;
      draft.loaded = true;
      if (draft.pending) draft.pending = { text: draft.text };
      changed(value => value + 1);
    };
    const result = read().finally(() => {
      if (draft.read?.result === result) draft.read = undefined;
    });
    draft.read = { revision: connectionRevision, result };
    return result;
  }, [accountId, connectionRevision, currentOwner]);

  const flush = useCallback(async (draft: Draft) => {
    clearTimeout(draft.timer);
    if (!draft.loaded) await load(draft);
    if (!currentOwner()) throw new Error("The draft owner changed. Retry saving in the original account.");
    await commit(draft);
  }, [currentOwner, load]);

  useEffect(() => registerUpdateFlush(async reason => {
    const account = accountId ?? "anonymous";
    await Promise.all([...drafts.current.values()].map(async draft => {
      if (accountId && draft.id === key(accountId, null) && drafts.current.get(key(null, null))?.text) {
        await load(draft);
      }
      if (!draft.pending) return;
      if (draft.account === account) await flush(draft);
      else if (draft.account === "anonymous") await commit(draft);
      else if (reason !== "account") await localPayloads.preserveDraft(draft.account, draft.id, {
        kind: "text", text: draft.pending.text, loaded: draft.loaded, adoption: draft.adoption,
      });
    }));
    await localPayloads.flush();
  }), [accountId, flush, load]);

  useEffect(() => {
    // Retry pending edits after reconnect, including threads no longer selected.
    for (const draft of drafts.current.values()) {
      if (draft.account !== active.account) continue;
      if (draft.pending) void flush(draft).catch(failed);
      else if (draft === active) void load(draft).catch(failed);
    }
  }, [active, failed, flush, load]);

  const writeDraft = useCallback((thread: string | null, next: SetStateAction<string>) => {
    if (updateRestartPending() || !currentOwner()) return false;
    const draft = draftFor(thread);
    draft.text = typeof next === "function" ? next(draft.text) : next;
    draft.version++;
    if (draft.temporary) { changed(value => value + 1); return true; }
    draft.pending = { text: draft.text };
    clearTimeout(draft.timer);
    draft.timer = setTimeout(() => {
      if (currentOwner()) void flush(draft).catch(failed);
    }, draft.text ? 250 : 0);
    changed(value => value + 1);
    return true;
  }, [currentOwner, draftFor, failed, flush]);

  const setDraft = useCallback((next: SetStateAction<string>) => writeDraft(threadId, next), [threadId, writeDraft]);
  const writeDraftDurable = useCallback(async (thread: string | null, next: SetStateAction<string>) => {
    if (updateRestartPending() || !currentOwner()) return false;
    const draft = draftFor(thread);
    const version = draft.version;
    if (!draft.loaded) {
      await load(draft);
      if (!currentOwner() || updateRestartPending() || draft.version !== version) return false;
      if (draft.text && typeof next !== "function") return false;
    }
    const text = typeof next === "function" ? next(draft.text) : next;
    if (!draft.temporary) {
      draft.pending = { text };
      await commit(draft);
    }
    if (updateRestartPending() || !currentOwner() || draft.version !== version) return false;
    draft.text = text;
    draft.version++;
    changed(value => value + 1);
    return true;
  }, [currentOwner, draftFor, load]);
  useEffect(() => {
    for (const [id, draft] of drafts.current) {
      if (draft.temporary && (draft.account !== accountId || draft.revision !== connectionRevision)) drafts.current.delete(id);
    }
  }, [accountId, connectionRevision]);
  const forgetTemporaryDraft = (thread: string) => {
    if (isTemporaryThread(thread)) drafts.current.delete(key(accountId, thread));
  };
  return [active.text, setDraft, writeDraft, writeDraftDurable, active.loaded, forgetTemporaryDraft] as const;
}
