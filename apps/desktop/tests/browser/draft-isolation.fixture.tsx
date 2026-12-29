import "@axiom/chat-ui/styles.css";
import { Profiler, useCallback, useMemo, useReducer, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import type { ClientSessionState } from "@axiom/chat-core/viewTypes";
import type { ProviderModel } from "@axiom/chat-core/types";
import { ChatHostProvider, ChatLocaleProvider, ChatView, ComposerModeView, ContextUsageIndicator, Sidebar, WelcomeView, type DraftChannel } from "@axiom/chat-ui";

export interface DraftIsolationProbe {
  ready: boolean;
  renders: Record<string, number>;
  drafts: Record<string, string>;
  submitted: string[];
  setMode: (mode: "chat" | "welcome") => void;
  setThread: (id: string) => void;
  setExternalDraft: (id: string, value: string) => void;
  resetCounts: () => void;
}

declare global {
  interface Window {
    draftIsolationProbe: DraftIsolationProbe;
  }
}

const MODELS: ProviderModel[] = [
  {
    id: "near:deepseek",
    label: "DeepSeek · NEAR",
    shortLabel: "DeepSeek",
    providerId: "near",
    providerLabel: "NEAR",
    model: "deepseek",
    supportedReasoningEfforts: ["low", "medium", "high"],
    inputPriceMicrousdPerMillionTokens: null,
    outputPriceMicrousdPerMillionTokens: null,
    supportsImages: true,
    contextWindowTokens: 128_000,
    autoCompactThresholdTokens: 100_000,
  },
];

const SESSION_A: ClientSessionState = {
  sessionId: "thread-a",
  title: "Thread A",
  cwd: "",
  settings: null,
  security: { state: "verified" },
  modes: [],
  currentModeId: null,
  configOptions: [],
  timeline: [
    { id: "u1", turnId: "t1", kind: "user", text: "Hello there", status: "completed" },
    { id: "a1", turnId: "t1", kind: "assistant", text: "Hi! How can I help?", status: "completed", terminalVerified: true },
  ],
  interactions: [],
  running: false,
  needsResync: false,
  threadRevision: 1,
  lastTimelineSequence: 2,
  contextUsage: {
    inputTokens: 1200,
    outputTokens: 300,
    modelId: "near:deepseek",
    reportedAt: "2026-12-29T00:00:00Z",
    contextWindowTokens: 128_000,
    autoCompactThresholdTokens: 100_000,
  },
  requestUsage: [
    {
      requestId: "r1",
      modelId: "near:deepseek",
      providerId: "near",
      turnId: "t1",
      purpose: "conversation",
      state: "completed",
      completeness: "final",
      inputTokens: "1200",
      outputTokens: "300",
      costMicrousd: "100",
      settled: true,
      startedAtMs: "1000",
      finishedAtMs: "2000",
    },
  ],
};

const SESSION_B: ClientSessionState = {
  ...SESSION_A,
  sessionId: "thread-b",
  title: "Thread B",
};

const THREADS = [
  { id: "thread-a", title: "Thread A", folderId: null, status: "idle" as const, updatedAt: "2026-12-29T00:00:00Z", messages: [] },
  { id: "thread-b", title: "Thread B", folderId: null, status: "idle" as const, updatedAt: "2026-12-29T00:00:00Z", messages: [] },
];
const FOLDERS: never[] = [];
const ACCOUNT = { kind: "valid" as const, title: "Tester", detail: "" };
const HOST = {};
const COMPOSER_SUPPORTED = { image: true, video: true };
const COMPOSER_RATIOS = { video: ["16:9"] as const };
const COMPOSER_PRICES = { image: "$0.02" };
const EMPTY_HISTORY: never[] = [];

function Harness() {
  const [mode, setMode] = useState<"chat" | "welcome">("chat");
  const [threadId, setThreadId] = useState("thread-a");
  const [revision, bumpRevision] = useReducer((v: number) => v + 1, 0);
  const draftsRef = useRef<Record<string, string>>({ "thread-a": "", "thread-b": "Saved draft B", home: "" });
  const submittedRef = useRef<string[]>([]);
  const rendersRef = useRef<Record<string, number>>({});

  const bumpCount = useCallback((id: string) => {
    rendersRef.current[id] = (rendersRef.current[id] ?? 0) + 1;
  }, []);
  bumpCount("root");

  const activeScope = mode === "welcome" ? "home" : threadId;
  const draftChannel = useMemo<DraftChannel>(() => ({
    scope: activeScope,
    revision,
    read: () => draftsRef.current[activeScope] ?? "",
    write: (value: string) => {
      draftsRef.current[activeScope] = value;
    },
  }), [activeScope, revision]);

  const noop = useCallback(() => {}, []);
  const noopAsync = useCallback(async () => {}, []);
  const onSubmit = useCallback(() => {
    const value = draftsRef.current[activeScope] ?? "";
    submittedRef.current.push(value);
    draftsRef.current[activeScope] = "";
    bumpRevision();
  }, [activeScope]);

  const onRevise = useCallback(async (_id: string, text: string) => {
    submittedRef.current.push(`revise:${text}`);
  }, []);

  window.draftIsolationProbe = {
    ready: true,
    renders: rendersRef.current,
    drafts: draftsRef.current,
    submitted: submittedRef.current,
    setMode,
    setThread: setThreadId,
    setExternalDraft: (id, value) => {
      draftsRef.current[id] = value;
      bumpRevision();
    },
    resetCounts: () => {
      rendersRef.current = {};
      window.draftIsolationProbe.renders = rendersRef.current;
    },
  };

  const session = threadId === "thread-a" ? SESSION_A : SESSION_B;

  return (
    <ChatLocaleProvider locale="en" onChange={noop}>
      <ChatHostProvider host={HOST}>
        <div className="relative flex h-screen w-screen overflow-hidden">
          <div className="fixed inset-y-0 left-0 w-[260px] -translate-x-[105%]" inert aria-hidden="true">
            <Profiler id="sidebar" onRender={bumpCount}>
              <Sidebar
                folders={FOLDERS}
                threads={THREADS}
                activeThreadId={mode === "chat" ? threadId : null}
                welcomeActive={mode === "welcome"}
                onNewChat={noop}
                onSelectThread={setThreadId}
                onCreateFolder={noop}
                onToggleFolder={noop}
                onRenameFolder={noop}
                onRenameThread={noop}
                onDeleteFolder={noop}
                onDeleteThread={noop}
                onMoveThread={noop}
                account={ACCOUNT}
                onSignIn={noop}
                onLogout={noop}
                onOpenSettings={noop}
                onOpenBalance={noop}
                onRefreshBalance={noopAsync}
                billing={null}
                accountId="acct-1"
                connected
              />
            </Profiler>
          </div>
          <div className="hidden" hidden aria-hidden="true">
            <Profiler id="composerMode" onRender={bumpCount}>
              <ComposerModeView
                models={MODELS}
                history={EMPTY_HISTORY}
                visible={false}
                supportedKinds={COMPOSER_SUPPORTED}
                aspectRatios={COMPOSER_RATIOS}
                priceLabels={COMPOSER_PRICES}
              />
            </Profiler>
          </div>
          <div className="min-w-0 flex-1">
            {mode === "chat" ? (
              <>
                <Profiler id="usageIndicator" onRender={bumpCount}>
                  <div className="hidden">
                    <ContextUsageIndicator
                      usage={session.contextUsage}
                      requestUsage={session.requestUsage}
                      activeTurnId="t1"
                      selectedModelId="near:deepseek"
                      contextWindowTokens={128_000}
                      autoCompactThresholdTokens={100_000}
                    />
                  </div>
                </Profiler>
                <ChatView
                  session={session}
                  draft=""
                  onDraftChange={noop}
                  draftChannel={draftChannel}
                  onSubmit={onSubmit}
                  onStop={noop}
                  onRevise={onRevise}
                  isStreaming={false}
                  models={MODELS}
                  selectedModelId="near:deepseek"
                  modelStatusLabel="DeepSeek"
                  onModelChange={noop}
                  requiresSignIn={false}
                  onSignIn={noop}
                  reasoningEffort="medium"
                  onReasoningEffortChange={noop}
                  webEnabled={false}
                  webDisabled={false}
                  onWebToggle={noop}
                />
              </>
            ) : (
              <WelcomeView
                draft=""
                onDraftChange={noop}
                draftChannel={draftChannel}
                onSubmit={onSubmit}
                models={MODELS}
                selectedModelId="near:deepseek"
                modelStatusLabel="DeepSeek"
                onModelChange={noop}
                account={ACCOUNT}
                onSignIn={noop}
                onRefreshAccount={noop}
                reasoningEffort="medium"
                onReasoningEffortChange={noop}
                webEnabled={false}
                webDisabled={false}
                onWebToggle={noop}
              />
            )}
          </div>
        </div>
      </ChatHostProvider>
    </ChatLocaleProvider>
  );
}

createRoot(document.getElementById("root")!).render(<Harness />);
