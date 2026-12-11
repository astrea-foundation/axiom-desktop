import assert from "node:assert/strict";
import test from "node:test";
import { clearPersistedComposerHistory } from "../src/renderer/src/useComposerMode";

test("clearPersistedComposerHistory paginates through all pages and deletes every persisted item", async () => {
  const remaining = new Map(
    Array.from({ length: 7 }, (_, index) => [`item-${index + 1}`, { id: `item-${index + 1}` }]),
  );
  const deleted: string[] = [];
  const pagesRequested: Array<{ limit?: number; cursor?: string }> = [];

  await clearPersistedComposerHistory({
    pageSize: 3,
    listComposerHistory: async (params) => {
      pagesRequested.push(params ?? {});
      const all = Array.from(remaining.values());
      const start = params?.cursor ? Number(params.cursor) : 0;
      // Simulate keyset pagination where deleting earlier rows leaves later IDs addressable by cursor.
      const slice = all.filter((entry) => Number(entry.id.replace("item-", "")) > start).slice(0, params?.limit ?? 3);
      const last = slice.at(-1);
      const lastNum = last ? Number(last.id.replace("item-", "")) : 0;
      const hasMore = all.some((entry) => Number(entry.id.replace("item-", "")) > lastNum);
      return {
        items: slice,
        nextCursor: hasMore && last ? String(lastNum) : null,
      };
    },
    deleteComposerItem: async (id) => {
      deleted.push(id);
      return { deleted: remaining.delete(id) };
    },
  });

  assert.equal(remaining.size, 0);
  assert.deepEqual(deleted, ["item-1", "item-2", "item-3", "item-4", "item-5", "item-6", "item-7"]);
  assert.equal(pagesRequested.length, 3);
});

test("clearPersistedComposerHistory stops cleanly when a page is empty or makes no progress", async () => {
  let listCalls = 0;
  const deleted: string[] = [];

  await clearPersistedComposerHistory({
    maxPages: 10,
    listComposerHistory: async () => {
      listCalls += 1;
      return {
        items: [{ id: "stuck-1" }],
        nextCursor: "same-cursor",
      };
    },
    deleteComposerItem: async (id) => {
      deleted.push(id);
      return { deleted: false };
    },
  });

  assert.equal(listCalls, 2);
  assert.deepEqual(deleted, ["stuck-1"]);
});

test("clearPersistedComposerHistory stops immediately when shouldContinue returns false", async () => {
  const deleted: string[] = [];
  let active = true;

  await clearPersistedComposerHistory({
    listComposerHistory: async () => ({
      items: [{ id: "a" }, { id: "b" }, { id: "c" }],
      nextCursor: null,
    }),
    deleteComposerItem: async (id) => {
      deleted.push(id);
      active = false;
      return { deleted: true };
    },
    shouldContinue: () => active,
  });

  assert.deepEqual(deleted, ["a"]);
});
