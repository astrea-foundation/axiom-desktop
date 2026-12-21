import { snapshotReader } from "../src/preload/snapshot-reader";
import { agentFailureReason } from "../src/shared/agent-failure";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { runInNewContext } from "node:vm";
import ts from "typescript";
import type { AgentApi } from "../src/preload/agent-api";
import { AgentStateImages } from "../src/preload/agent-state-images";

function preload(invoke: (channel: string, ...args: unknown[]) => Promise<unknown>): AgentApi {
  const source = readFileSync(new URL("../src/preload/agent-api.ts", import.meta.url), "utf8");
  const { outputText } = ts.transpileModule(source, {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
  });
  const exports: { agentApi?: AgentApi } = {};
  runInNewContext(outputText, {
    exports,
    window: { addEventListener: () => {} },
    require: (name: string) => {
      if (name === "./snapshot-reader") return { snapshotReader };
      if (name === "../shared/agent-failure") return { agentFailureReason };
      if (name === "./agent-state-images") return { AgentStateImages };
      assert.equal(name, "electron");
      return { ipcRenderer: { invoke, on: () => {}, removeListener: () => {} } };
    },
  });
  return exports.agentApi!;
}

test("preload forwards submitFeedback over dedicated IPC channel and preserves structured errors", async () => {
  const calls: unknown[][] = [];
  const api = preload(async (...args) => {
    calls.push(args);
    return { ok: false, code: "rate_limited", message: "Too many feedback reports sent recently.", retryAfterSeconds: 1800 };
  });
  assert.equal(typeof api.submitFeedback, "function");
  const request = {
    category: "bug" as const,
    title: "Composer button hidden",
    description: "The send button stays disabled after retrying.",
    includeDiagnostics: false,
  };
  const result = await api.submitFeedback!(request, "signed-in-account");
  assert.deepEqual(calls, [["agent:submit-feedback", request, "signed-in-account"]]);
  assert.deepEqual(result, {
    ok: false,
    code: "rate_limited",
    message: "Too many feedback reports sent recently.",
    retryAfterSeconds: 1800,
  });
});
