import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import { readFileSync } from "node:fs";
import test from "node:test";
import { runInNewContext } from "node:vm";
import ts from "typescript";
import {
  canSendToWindow,
  createSignalShutdown,
  ignoreBrokenStdio,
  installSignalShutdown,
  sendToWindow,
} from "../src/main/process-shutdown";

function deferred() {
  let resolve!: () => void;
  const promise = new Promise<void>((res) => { resolve = res; });
  return { promise, resolve };
}

test("ignoreBrokenStdio swallows EIO and EPIPE while rethrowing unexpected stream errors", () => {
  const stream = new EventEmitter();
  ignoreBrokenStdio(stream);

  const eio: NodeJS.ErrnoException = Object.assign(new Error("write EIO"), { code: "EIO" });
  const epipe: NodeJS.ErrnoException = Object.assign(new Error("write EPIPE"), { code: "EPIPE" });
  const other: NodeJS.ErrnoException = Object.assign(new Error("disk full"), { code: "ENOSPC" });

  assert.doesNotThrow(() => stream.emit("error", eio));
  assert.doesNotThrow(() => stream.emit("error", epipe));
  assert.throws(() => stream.emit("error", other), /disk full/);
});

test("sendToWindow skips destroyed or crashed windows and delivers to live windows", () => {
  const sent: unknown[][] = [];
  const makeWindow = (opts: { destroyed?: boolean; contentsDestroyed?: boolean; crashed?: boolean }) => ({
    isDestroyed: () => Boolean(opts.destroyed),
    webContents: {
      isDestroyed: () => Boolean(opts.contentsDestroyed),
      isCrashed: () => Boolean(opts.crashed),
      send: (...args: unknown[]) => { sent.push(args); },
    },
  });

  const destroyedWindow = makeWindow({ destroyed: true });
  const destroyedContents = makeWindow({ contentsDestroyed: true });
  const crashedContents = makeWindow({ crashed: true });
  const healthy = makeWindow({});

  assert.equal(canSendToWindow(destroyedWindow), false);
  assert.equal(canSendToWindow(destroyedContents), false);
  assert.equal(canSendToWindow(crashedContents), false);
  assert.equal(canSendToWindow(healthy), true);

  assert.equal(sendToWindow(destroyedWindow, "ch", 1), false);
  assert.equal(sendToWindow(destroyedContents, "ch", 2), false);
  assert.equal(sendToWindow(crashedContents, "ch", 3), false);
  assert.equal(sendToWindow(healthy, "ch", 4), true);
  assert.deepEqual(sent, [["ch", 4]]);
});

test("createSignalShutdown marks shutdown, stops children, and exits cleanly", async () => {
  const gate = deferred();
  const calls: string[] = [];
  const onSignal = createSignalShutdown({
    onStart: () => calls.push("start"),
    stop: async () => { calls.push("stop:begin"); await gate.promise; calls.push("stop:end"); },
    exit: (code) => calls.push(`exit:${code}`),
    timeoutMs: 1_000,
  });

  onSignal();
  assert.deepEqual(calls, ["start"]);
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(calls, ["start", "stop:begin"]);
  gate.resolve();
  await new Promise((resolve) => setTimeout(resolve, 10));
  assert.deepEqual(calls, ["start", "stop:begin", "stop:end", "exit:0"]);
});

test("createSignalShutdown enforces its timeout and exits immediately on a second signal", async () => {
  const stalled = deferred();
  const timeoutCalls: string[] = [];
  const onTimeoutSignal = createSignalShutdown({
    onStart: () => timeoutCalls.push("start"),
    stop: () => stalled.promise,
    exit: (code) => timeoutCalls.push(`exit:${code}`),
    timeoutMs: 25,
  });
  onTimeoutSignal();
  await new Promise((resolve) => setTimeout(resolve, 60));
  assert.deepEqual(timeoutCalls, ["start", "exit:0"]);

  const immediateCalls: string[] = [];
  const onRepeatedSignal = createSignalShutdown({
    onStart: () => immediateCalls.push("start"),
    stop: () => new Promise<void>(() => {}),
    exit: (code) => immediateCalls.push(`exit:${code}`),
    timeoutMs: 5_000,
  });
  onRepeatedSignal();
  onRepeatedSignal();
  onRepeatedSignal();
  assert.deepEqual(immediateCalls, ["start", "exit:0"]);
});

test("installSignalShutdown registers SIGINT, SIGTERM, and POSIX SIGHUP", () => {
  const posixSignals: string[] = [];
  installSignalShutdown(
    { platform: "darwin", on: (signal) => posixSignals.push(signal) },
    () => {},
  );
  assert.deepEqual(posixSignals, ["SIGINT", "SIGTERM", "SIGHUP"]);

  const winSignals: string[] = [];
  installSignalShutdown(
    { platform: "win32", on: (signal) => winSignals.push(signal) },
    () => {},
  );
  assert.deepEqual(winSignals, ["SIGINT", "SIGTERM"]);
});

test("update-lifecycle fails fast without calling send when a registered renderer crashed", async () => {
  const ipc = new EventEmitter();
  const sent: unknown[][] = [];
  const frame = {};
  let crashed = false;
  const contents = {
    mainFrame: frame,
    isDestroyed: () => false,
    isCrashed: () => crashed,
    send: (...args: unknown[]) => sent.push(args),
  };
  const exports: any = {};
  const source = ts.transpileModule(
    readFileSync(new URL("../src/main/update-lifecycle.ts", import.meta.url), "utf8"),
    { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 } },
  ).outputText;
  runInNewContext(source, {
    exports,
    require: (name: string) => name === "node:crypto"
      ? { randomUUID: () => "token" }
      : { ipcMain: ipc, BrowserWindow: { getAllWindows: () => [{ webContents: contents, isDestroyed: () => false }] } },
    setTimeout,
    clearTimeout,
  });

  ipc.emit("local-state:ready", { sender: contents, senderFrame: frame });
  crashed = true;
  await assert.rejects(exports.prepareLocalState(), /drafts or queued messages could not be saved/);
  exports.releaseLocalState();
  assert.deepEqual(sent, [], "crashed renderers must never receive webContents.send()");
});

test("update-lifecycle fails fast when render-process-gone fires mid-flush and cleans up listeners", async () => {
  const ipc = new EventEmitter();
  const webEvents = new EventEmitter();
  const sent: unknown[][] = [];
  const frame = {};
  const contents = Object.assign(webEvents, {
    mainFrame: frame,
    isDestroyed: () => false,
    isCrashed: () => false,
    send: (...args: unknown[]) => sent.push(args),
  });
  const exports: any = {};
  const source = ts.transpileModule(
    readFileSync(new URL("../src/main/update-lifecycle.ts", import.meta.url), "utf8"),
    { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 } },
  ).outputText;
  runInNewContext(source, {
    exports,
    require: (name: string) => name === "node:crypto"
      ? { randomUUID: () => "token" }
      : { ipcMain: ipc, BrowserWindow: { getAllWindows: () => [{ webContents: contents, isDestroyed: () => false }] } },
    setTimeout,
    clearTimeout,
  });

  ipc.emit("local-state:ready", { sender: contents, senderFrame: frame });
  const pending = exports.prepareLocalState();
  assert.equal(sent.length, 1);
  webEvents.emit("render-process-gone", {}, { reason: "killed", exitCode: 15 });
  await assert.rejects(pending, /drafts or queued messages could not be saved/);
  assert.equal(ipc.listenerCount("local-state:flushed"), 0);
  assert.equal(webEvents.listenerCount("render-process-gone"), 0);
});
