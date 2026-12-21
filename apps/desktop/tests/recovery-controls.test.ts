import assert from "node:assert/strict";
import test from "node:test";
import { mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { AcpError } from "@axiom/axiom-acp-client";
import { LocalPayloadStore } from "@axiom/chat-core/localPayloads";
import { vaultRecoveryCode } from "@axiom/chat-ui/VaultScreen";
import { chatTranslator } from "@axiom/chat-ui/messages";
import { DraftJournal } from "../src/main/draft-recovery";
import { strictImageRouting, setStrictImageRouting } from "../src/main/image-routing";
import { snapshotReader } from "../src/preload/snapshot-reader";
import { actionableAcpError, agentFailure } from "../src/main/agent-errors";
import { agentFailureReason, agentFailureMessage } from "../src/shared/agent-failure";

test("billing and vault recovery actions depend on typed codes in both languages", () => {
  for (const locale of ["en", "ja"] as const) {
    const t = chatTranslator(locale);
    for (const [code, key] of [["session_expired", "vault.sessionExpired"], ["unsynced_data", "vault.unsyncedData"]] as const) {
      assert.equal(vaultRecoveryCode(Object.assign(new Error(t(key)), {code})), code);
      assert.equal(vaultRecoveryCode(new Error(t(key))), null);
    }
    for (const [code, reason] of [[-32013, "reauthenticate"], [-32015, "invoice_capacity"], [-32016, "amount_too_small"]] as const) {
      const value = structuredClone(agentFailure(actionableAcpError(new AcpError(code, "private", "detail"))));
      assert.equal(agentFailureReason(value), reason);
      assert.doesNotMatch(agentFailureMessage(value, "fallback", locale), /detail|private|fallback/);
    }
    assert.equal(agentFailureMessage({agentFailure:"unrecognized"}, "fallback", locale), "fallback");
  }
});

test("a burst during a rejected read produces one follow-up, then permits another read", async () => {
  let count = 0, failures = 0, revision = 0, applied = 0;
  let fail!: () => void;
  const request = snapshotReader(async () => {
    count++;
    if (count === 1) await new Promise<void>((_, reject) => { fail = reject; });
    applied = revision;
  }, () => failures++);
  request();
  for (revision = 1; revision < 5; revision++) request();
  assert.equal(count, 1);
  fail();
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual([count, failures, applied], [2, 1, 5]);
  request();
  assert.equal(count, 3);
});

test("IndexedDB concurrent readers share an open and recover from failure and version changes", async () => {
  const original = Object.getOwnPropertyDescriptor(globalThis, "indexedDB");
  const opens: { onerror?: () => void; onsuccess?: () => void; result?: unknown; error?: Error }[] = [];
  let closes = 0;
  function handle() {
    return {
      onversionchange: undefined as undefined | (() => void),
      close() { closes++; },
      transaction() {
        const tx = { objectStore: () => ({ get: () => ({result: undefined}) }), oncomplete: undefined as undefined | (() => void) };
        queueMicrotask(() => tx.oncomplete?.());
        return tx;
      },
    };
  }
  Object.defineProperty(globalThis, "indexedDB", { configurable: true, value: {
    open() { const request = {error:new Error("temporary failure")}; opens.push(request); return request; },
  }});
  try {
    const store = new LocalPayloadStore();
    const first = Promise.allSettled([store.get("a", "x"), store.get("a", "y")]);
    assert.equal(opens.length, 1);
    opens[0]!.onerror!();
    assert.ok((await first).every(result => result.status === "rejected"));
    const next = store.get("b", "x");
    const db = handle();
    opens[1]!.result = db;
    opens[1]!.onsuccess!();
    await next;
    db.onversionchange!();
    const retry = store.get("b", "x");
    opens[2]!.result = handle();
    opens[2]!.onsuccess!();
    await retry;
    assert.equal(closes, 1);
    assert.equal(opens.length, 3);
  } finally {
    if (original) Object.defineProperty(globalThis, "indexedDB", original);
    else Reflect.deleteProperty(globalThis, "indexedDB");
  }
});

test("the image routing preference is profile-local and malformed files fail strict", async t => {
  const dir = mkdtempSync(join(tmpdir(), "image-routing-"));
  t.after(() => rmSync(dir, {recursive:true, force:true}));
  assert.equal(strictImageRouting(dir), false);
  await setStrictImageRouting(dir, true);
  assert.equal(strictImageRouting(dir), true);
  await setStrictImageRouting(dir, false);
  assert.equal(strictImageRouting(dir), false);
  writeFileSync(join(dir, "image-routing.json"), "broken");
  assert.equal(strictImageRouting(dir), true);
  await assert.rejects(setStrictImageRouting(dir, "false"));
});

test("the recovery journal refuses unavailable encryption and binds ciphertext to the owner", async t => {
  const dir = mkdtempSync(join(tmpdir(), "draft-journal-"));
  t.after(() => rmSync(dir, {recursive:true, force:true}));
  const records = new Map<string, string>();
  let available = false;
  const journal = new DraftJournal(dir, {
    isEncryptionAvailable: () => available, getSelectedStorageBackend: () => "gnome_libsecret",
    encryptString(value) { const ticket = String(records.size); records.set(ticket, value); return Buffer.from(ticket); },
    decryptString(bytes) { return records.get(bytes.toString())!; },
  });
  const draft = { kind: "text", loaded: false, text: "local only" } as const;
  const id = "axiom.draft.v1:alice:new";
  await assert.rejects(journal.preserve("alice", id, draft), /secure storage/);
  assert.deepEqual(readdirSync(dir), []);
  available = true;
  await journal.preserve("alice", id, draft);
  assert.equal(readFileSync(join(dir, readdirSync(dir)[0]!), "utf8"), "0");
  await assert.rejects(journal.read("bob", id), /owner/);
  assert.equal(await journal.read("bob", "axiom.draft.v1:bob:new"), null);
  assert.deepEqual(await journal.read("alice", id), draft);
  await journal.remove("alice", id);
  assert.equal(await journal.read("alice", id), null);
});
