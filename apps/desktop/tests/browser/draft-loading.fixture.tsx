import { createRoot } from "react-dom/client";
import { useState } from "react";
import { ChatComposer } from "../../../../packages/chat-ui/src/ChatComposer";
import { useAccountDraft } from "../../src/renderer/src/useAccountDraft";
import { useAttachmentDraft } from "../../src/renderer/src/useAttachmentDraft";
import { localPayloads } from "../../src/renderer/src/localPayloads";
import type { NativeLocalApi } from "../../src/renderer/src/nativePersistence";
import { flushLocalState, releaseLocalStateFlush } from "../../src/renderer/src/updateFlush";

const mode = new URL(location.href).searchParams.get("mode");
const saved = (name: string) => ({ kind: "file", name, file: { name, mimeType: "text/plain", data: "eA==" } });
const initialFiles = mode === "limit" ? Array.from({ length: 10 }, (_, i) => saved(i + ".txt")) : [saved("saved.txt")];
const rows = new Map<string, { text: string; attachments: { name: string }[] }>([
  ["alice/axiom.draft.v1:alice:new", { text: mode === "adoption" ? "" : "EARLIER", attachments: [] }],
  ["alice/draft-attachments:new", { text: "", attachments: initialFiles }],
  ["bob/axiom.draft.v1:bob:new", { text: "OTHER", attachments: [] }],
]);

const probe = {
  blocked: false, fail: false, failWrite: false, loseAck: false, ready: false, writes: 0, files: [] as string[], errors: [] as string[],
  reconnect: () => {}, release: () => {}, change: (_owner: string | null, _thread: string | null) => {}, remount: () => {},
  async flush() {
    try { await flushLocalState("close"); }
    finally { releaseLocalStateFlush(); }
  },
  stored() {
    return {
      text: rows.get("alice/axiom.draft.v1:alice:new")!.text,
      other: rows.get("bob/axiom.draft.v1:bob:new")!.text,
      files: rows.get("alice/draft-attachments:new")!.attachments.map(f => f.name),
    };
  },
};
export type DraftProbe = typeof probe;
const gate = new Promise<void>(resolve => { probe.release = resolve; });
const journal = new Map<string, import("../../src/shared/draft-recovery").DraftRecovery>();
const agent: NativeLocalApi = {
  async preserveDraft(owner, id, draft) { journal.set(owner + "/" + id, structuredClone(draft)); },
  async recoverDraft(owner, id, remove) {
    if (remove) journal.delete(owner + "/" + id);
    return journal.get(owner + "/" + id) ?? null;
  },
  async localPayload({ accountId, id, action }) {
    const key = accountId + "/" + id;
    if (action.kind === "get") {
      const payload = structuredClone(rows.get(key));
      const blocked = mode === "text" ? id === "axiom.draft.v1:alice:new" : id === "draft-attachments:new";
      if (accountId === "alice" && blocked && mode !== "adoption") {
        probe.blocked = true;
        await gate;
        if (probe.fail) throw new Error("fixture read failed");
      }
      return { value: payload && { version: 1, kind: "prompt", payload } };
    }
    if (action.kind === "put" && action.value.kind === "prompt") {
      if (mode === "adoption" && id === "axiom.draft.v1:alice:new") {
        probe.blocked = true;
        await gate;
        if (probe.fail) throw new Error("fixture write failed");
      }
      if (probe.failWrite) throw new Error("fixture write failed");
      rows.set(key, structuredClone(action.value.payload));
      probe.writes++;
      if (probe.loseAck) throw new Error("fixture acknowledgement lost");
    }
    return {};
  },
};
Object.assign(window, { draftProbe: probe, axiomDesktop: { agent } });
const report = (message: string | null) => { if (message) probe.errors.push(message); };
function Composer({ owner, thread, revision }: { owner: string | null; thread: string | null; revision: number }) {
  localPayloads.setContext(owner, "fixture-runtime", revision);
  const [draft, set, , , ready] = useAccountDraft(owner, thread, report, revision);
  const files = useAttachmentDraft(owner, thread, report, revision);
  probe.ready = (ready ?? true) && !files.attachmentsBusy;
  probe.files = files.attachments.map(file => file.name);
  const model = { id: "test", model: "test", providerId: "tinfoil", providerLabel: "Tinfoil",
    label: "Test", shortLabel: "Test", fileMimeTypes: ["text/plain"] };
  return <ChatComposer value={draft} onChange={set} models={[model]} selectedModelId="test" modelStatusLabel=""
    onModelChange={() => {}} onSubmit={() => {}} accountReady reasoningEffort="provider_default"
    onReasoningEffortChange={() => {}} attachments={{ items: files.attachments, busy: !probe.ready,
      onAddFiles: incoming => void files.addFiles(incoming),
      onRemove: index => files.setAttachments(files.attachments.filter((_, i) => i !== index)) }} />;
}

function App() {
  const [owner, setOwner] = useState<string | null>(mode === "adoption" ? null : "alice");
  const [thread, setThread] = useState<string | null>(null);
  const [revision, setRevision] = useState(1);
  const [mount, setMount] = useState(0);
  probe.change = (next, thread) => {
    probe.ready = false;
    if (owner !== next) setRevision(value => value + 1);
    setOwner(next);
    setThread(thread);
  };
  probe.reconnect = () => {
    const attachments = mode === "reconnect-full"
      ? Array.from({ length: 10 }, (_, i) => saved(i + ".txt")) : [saved("newer.txt")];
    rows.set("alice/draft-attachments:new", { text: "", attachments });
    probe.ready = false;
    setRevision(value => value + 1);
  };
  probe.remount = () => { probe.ready = false; setMount(value => value + 1); };
  return <Composer key={mount} owner={owner} thread={thread} revision={revision} />;
}
createRoot(document.getElementById("root")!).render(<App />);
