import assert from "node:assert/strict";
import test from "node:test";
import { AttachmentDraftWrites } from "../src/renderer/src/attachmentDraftWrites";
import type { PayloadStore, PromptPayload } from "@axiom/chat-core/localPayloads";
const files = (name: string) => [{ kind: "file" as const, name, file: { name, mimeType: "text/plain", data: "eA==" } }];

test("dirty attachment writes retry when the owning account returns and preserve the latest array", async () => {
  let owner = "alice", fail = true;
  const saved = new Map<string, PromptPayload>();
  const store: PayloadStore = {
    get: async () => undefined, remove: async () => {},
    put: async (account, id, value) => { if (fail || account !== owner) throw Error("not saved"); saved.set(id, value); },
  };
  const writes = new AttachmentDraftWrites(store);
  await assert.rejects(writes.write("alice", "draft", files("first.txt")));
  owner = "bob"; fail = false;
  await assert.rejects(writes.retry("alice", "draft"));
  await assert.rejects(writes.write("alice", "draft", files("latest.txt")));
  owner = "alice";
  await writes.retry("alice", "draft");
  assert.equal(saved.get("draft")?.attachments[0]?.name, "latest.txt");
});

test("an old attachment acknowledgement cannot clear a newer failed edit", async () => {
  let complete!: () => void;
  let first = true, retry = false;
  const saved: PromptPayload[] = [];
  const writes = new AttachmentDraftWrites({ get: async () => undefined, remove: async () => {},
    put: async (_, __, value) => {
      if (first) { first = false; await new Promise<void>(resolve => { complete = resolve; }); }
      else if (!retry) throw Error("latest edit failed");
      saved.push(value);
    },
  });
  const old = writes.write("alice", "draft", files("old.txt"));
  await assert.rejects(writes.write("alice", "draft", files("new.txt")));
  complete(); await old;
  retry = true; await writes.retry("alice", "draft");
  assert.equal(saved.at(-1)?.attachments[0]?.name, "new.txt");
});

test("account transition flushes only its current owner and retains older dirty attachments for that owner's return", async () => {
  let owner = "bob", enabled = false;
  const saved: string[] = [];
  const writes = new AttachmentDraftWrites({ get: async () => undefined, remove: async () => {},
    put: async (account) => { if (!enabled || account !== owner) throw Error("owner unavailable"); saved.push(account); },
  });
  await assert.rejects(writes.write("alice", "draft", files("alice.txt")));
  await assert.rejects(writes.write("bob", "draft", files("bob.txt")));
  enabled = true;
  await writes.flush("bob");
  assert.deepEqual(saved, ["bob"]);
  await assert.rejects(writes.flush(), /owner unavailable/);
  owner = "alice"; await writes.retry("alice", "draft");
  assert.deepEqual(saved, ["bob", "alice"]);
});

test("retry after a lost acknowledgement preserves order, duplicate pastes and new native files", async () => {
  const earlier = files("same.txt");
  const edits = [...earlier, ...files("middle.txt"), ...earlier];
  let current: PromptPayload["attachments"] = [...earlier, ...files("newer.txt")];
  let reject = true;
  const writes = new AttachmentDraftWrites({
    get: async () => ({ text: "", attachments: current }), remove: async () => {},
    put: async (_, __, value) => {
      if (reject) throw Error("offline");
      current = value.attachments;
    },
  });
  await assert.rejects(writes.write("alice", "draft", edits, earlier));
  reject = false;
  await writes.retry("alice", "draft");
  assert.deepEqual(current.map(item => item.name), ["same.txt", "newer.txt", "middle.txt", "same.txt"]);
  reject = true;
  await assert.rejects(writes.write("alice", "draft", edits, earlier));
  reject = false;
  await writes.flush();
  assert.deepEqual(current.map(item => item.name), ["same.txt", "newer.txt", "middle.txt", "same.txt"]);
});

test("retry removes only the requested number of identical copies", async () => {
  const earlier = files("same.txt");
  let current: PromptPayload["attachments"] = [...earlier, ...earlier];
  let fail = true;
  const writes = new AttachmentDraftWrites({
    get: async () => ({ text: "", attachments: current }), remove: async () => {},
    put: async (_, __, value) => {
      if (fail) throw Error("offline");
      current = value.attachments;
    },
  });
  await assert.rejects(writes.write("alice", "draft", [], earlier));
  fail = false;
  await writes.flush();
  assert.deepEqual(current, earlier);
});

test("a completed earlier write becomes the baseline when its removal fails", async () => {
  let release!: () => void;
  let fail = true;
  let current: PromptPayload["attachments"] = files("old.txt");
  const added = [...current, ...files("added.txt")];
  const writes = new AttachmentDraftWrites({
    get: async () => ({ text: "", attachments: current }), remove: async () => {},
    put: async (_, __, value) => {
      if (value.attachments === added) await new Promise<void>(resolve => { release = resolve; });
      else if (fail) throw Error("offline");
      current = value.attachments;
    },
  });
  const first = writes.write("alice", "draft", added, current);
  await assert.rejects(writes.write("alice", "draft", current, added));
  release(); await first;
  fail = false;
  await writes.flush();
  assert.deepEqual(current, files("old.txt"));
});

test("a concurrent close observes the same failed retry and never overwrites a draft past the count limit", async () => {
  let reads = 0, puts = 0;
  const saved = Array.from({ length: 10 }, (_, index) => files(index + ".txt")[0]!);
  const writes = new AttachmentDraftWrites({
    get: async () => { reads++; return { text: "", attachments: saved }; }, remove: async () => {},
    put: async () => { puts++; throw Error("offline"); },
  });
  await assert.rejects(writes.write("alice", "draft", files("extra.txt"), []));
  const restoring = writes.retry("alice", "draft");
  const closing = writes.flush();
  await Promise.all([restoring, closing].map(result => assert.rejects(result, /at most 10/)));
  assert.deepEqual([reads, puts], [1, 1]);
});
