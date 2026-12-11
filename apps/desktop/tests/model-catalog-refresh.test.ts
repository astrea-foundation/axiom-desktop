import assert from "node:assert/strict";
import test from "node:test";
import type { ProviderModel } from "../src/renderer/src/types";
import { resolveCatalogRefreshFailure, subscribeCatalogRefreshTriggers } from "../src/renderer/src/useModelCatalog";

const sampleModel: ProviderModel = {
  id: "test-model",
  model: "test-model",
  label: "Test Model",
  shortLabel: "Test Model",
  providerId: "near",
  providerLabel: "NEAR",
  supportsImages: false,
  fileMimeTypes: [],
  tags: [],
};

test("transient catalog refresh failure retains loaded models within the same scope", () => {
  const result = resolveCatalogRefreshFailure(
    { loadedScope: "rt-1:acct-1", models: [sampleModel], unavailableModels: [] },
    "rt-1:acct-1",
    "timeout",
  );
  assert.deepEqual(result.models, [sampleModel]);
  assert.equal(result.loadedScope, "rt-1:acct-1");
  assert.equal(result.error, null);
});

test("catalog failure on unpopulated or changed scope clears models and reports an error", () => {
  const result = resolveCatalogRefreshFailure(
    { loadedScope: "rt-1:acct-1", models: [sampleModel], unavailableModels: [] },
    "rt-1:acct-2",
    "network offline",
  );
  assert.deepEqual(result.models, []);
  assert.deepEqual(result.unavailableModels, []);
  assert.equal(result.loadedScope, "");
  assert.match(result.error ?? "", /network offline/);
});

test("catalog refresh triggers fire on online and focus recovery when visible and clean up on unmount", () => {
  const listeners = new Map<string, Set<() => void>>();
  const target = {
    addEventListener(type: string, fn: EventListenerOrEventListenerObject) {
      if (typeof fn !== "function") return;
      const set = listeners.get(type) ?? new Set<() => void>();
      set.add(fn as () => void);
      listeners.set(type, set);
    },
    removeEventListener(type: string, fn: EventListenerOrEventListenerObject) {
      if (typeof fn !== "function") return;
      listeners.get(type)?.delete(fn as () => void);
    },
  };
  let hidden = false;
  let count = 0;
  const unsubscribe = subscribeCatalogRefreshTriggers(target, () => hidden, () => { count += 1; }, 60_000);
  for (const fn of listeners.get("online") ?? []) fn();
  assert.equal(count, 1);
  for (const fn of listeners.get("focus") ?? []) fn();
  assert.equal(count, 2);
  hidden = true;
  for (const fn of listeners.get("online") ?? []) fn();
  assert.equal(count, 2);
  unsubscribe();
  assert.equal(listeners.get("online")?.size ?? 0, 0);
  assert.equal(listeners.get("focus")?.size ?? 0, 0);
});
