import {
  AlertTriangle,
  Check,
  ChevronDown,
  Globe2,
  KeyRound,
  LoaderCircle,
  Plug,
  Plus,
  RefreshCw,
  Terminal,
  Trash2,
} from "lucide-react";
import { useEffect, useId, useRef, useState } from "react";
import type { DesktopMcpAction, DesktopMcpResponse, DesktopMcpServer, DesktopMcpServerInput, McpAuthentication } from "@axiom/axiom-acp-client";
import { RemoteMcpNotice, mcpHost } from "@axiom/chat-ui/McpPrivacy";
import {
  parseMcpConfig,
  validateBearerToken,
  validateClientId,
  validateClientMetadataUrl,
  validateDisplayName,
  validateHeaderName,
  validateHeaderValue,
  validateLocalCwd,
  validateRemoteUrl,
  validateTimeoutSecs,
} from "../mcpConfig";

const primaryButton = "inline-flex items-center gap-1.5 rounded-lg bg-[var(--color-cherry)] px-3 py-1.5 text-[12.5px] font-medium text-on-accent shadow-[0_1px_3px_var(--shade-button)] transition-[background-color,transform] duration-150 enabled:hover:bg-[var(--color-cherry-bright)] enabled:active:scale-[0.98] disabled:opacity-45";
const secondaryButton = "inline-flex items-center gap-1.5 rounded-lg border border-[var(--color-border-strong)] bg-[var(--surface-button-secondary)] px-3 py-1.5 text-[12.5px] font-medium text-[var(--color-text-primary)] transition-colors enabled:hover:border-[var(--color-border-accent)] enabled:hover:bg-[var(--surface-button-secondary-hover)] disabled:opacity-45";
const subtleButton = "inline-flex items-center gap-1.5 rounded-lg px-2.5 py-1.5 text-[12.5px] text-[var(--color-text-secondary)] transition-colors enabled:hover:bg-[var(--wash-hover)] enabled:hover:text-[var(--color-text-primary)] disabled:opacity-45";
const dangerSubtleButton = "inline-flex items-center gap-1.5 rounded-lg px-2.5 py-1.5 text-[12.5px] text-[var(--color-text-secondary)] transition-colors enabled:hover:bg-[var(--color-danger-soft)] enabled:hover:text-[var(--color-danger-strong)] disabled:opacity-45";
const input = "w-full rounded-[10px] border border-[var(--color-border)] bg-[var(--wash-row)] px-3 py-2 text-[13px] text-[var(--color-text-primary)] outline-none transition-[border-color,box-shadow] placeholder:text-[var(--color-text-tertiary)] focus:border-[var(--color-border-accent)] focus:shadow-[0_0_0_3px_var(--ring-focus-halo)] disabled:opacity-50";

type Draft = {
  key: string;
  type: "remote" | "local";
  name: string;
  command: string;
  args: string;
  cwd: string;
  enabled: boolean;
  env: Array<{ key: string; value: string }>;
  replaceEnv: boolean;
  editing: boolean;
  url: string;
  auth: McpAuthentication;
  legacySse: boolean;
  httpHeaders: Array<{ key: string; value: string }>;
  secretHeaders: Array<{ key: string; value: string }>;
  replaceSecretHeaders: boolean;
  token: string;
  clearToken: boolean;
  clientId: string;
  clientMetadataUrl: string;
  toolTimeoutSecs: string;
  startupTimeoutSecs: string;
  required: boolean;
};

type BusyAction = {
  kind: DesktopMcpAction["kind"];
  name?: string;
};

const emptyDraft = (): Draft => ({
  key: "",
  type: "remote",
  name: "",
  command: "",
  args: "[]",
  cwd: "",
  enabled: true,
  env: [],
  replaceEnv: false,
  editing: false,
  url: "",
  auth: "oauth",
  legacySse: false,
  httpHeaders: [],
  secretHeaders: [],
  replaceSecretHeaders: false,
  token: "",
  clearToken: false,
  clientId: "",
  clientMetadataUrl: "",
  toolTimeoutSecs: "300",
  startupTimeoutSecs: "15",
  required: false,
});

function safeRemoteDisplay(destination: string): string {
  const host = mcpHost(destination);
  if (!host) return destination;
  try {
    const parsed = new URL(destination);
    const path = parsed.pathname && parsed.pathname !== "/" ? parsed.pathname : "";
    return `${parsed.host}${path}`;
  } catch {
    return host;
  }
}

function authLabel(auth?: McpAuthentication): string {
  if (auth === "oauth") return "OAuth";
  if (auth === "bearer") return "API token";
  return "No auth";
}

function McpSwitch({
  checked,
  disabled,
  onChange,
}: {
  checked: boolean;
  disabled: boolean;
  onChange(checked: boolean): void;
}) {
  return (
    <span className="relative inline-flex h-5 w-9 shrink-0 items-center">
      <input
        type="checkbox"
        checked={checked}
        disabled={disabled}
        onChange={(event) => onChange(event.target.checked)}
        className="peer absolute inset-0 cursor-pointer opacity-0 disabled:cursor-not-allowed"
      />
      <span
        aria-hidden="true"
        className={`flex h-5 w-9 items-center rounded-full border p-0.5 transition-colors peer-focus-visible:ring-2 peer-focus-visible:ring-[var(--ring-focus-visible)] peer-disabled:opacity-50 ${
          checked
            ? "border-brand bg-brand dark:border-[var(--color-cherry)] dark:bg-[var(--color-cherry)]"
            : "border-[var(--color-border-strong)] bg-[var(--surface-track)]"
        }`}
      >
        <span
          className={`h-3.5 w-3.5 rounded-full shadow-xs transition-transform ${
            checked
              ? "translate-x-4 bg-on-brand dark:bg-on-accent"
              : "translate-x-0 bg-[var(--surface-tile)] dark:bg-[var(--color-text-secondary)]"
          }`}
        />
      </span>
    </span>
  );
}

export function McpConnectionsPanel() {
  const [state, setState] = useState<DesktopMcpResponse | null>(null);
  const stateRef = useRef(state);
  const [panelError, setPanelError] = useState<string | null>(null);
  const [formError, setFormError] = useState<string | null>(null);
  const [busyAction, setBusyAction] = useState<BusyAction | null>(null);
  const [connecting, setConnecting] = useState<string | null>(null);
  const [draft, setDraft] = useState<Draft | null>(null);
  const [importText, setImportText] = useState<string | null>(null);
  const [confirmRemove, setConfirmRemove] = useState<string | null>(null);

  const mounted = useRef(true);
  const inFlight = useRef(false);
  const connectingRef = useRef<string | null>(null);
  const formRef = useRef<HTMLFormElement>(null);
  const tokenInputRef = useRef<HTMLInputElement>(null);
  const shouldScrollForm = useRef(false);
  const focusTokenOnOpen = useRef(false);
  const tokenInputId = useId();
  const busy = busyAction !== null;

  const updateConnecting = (value: string | null) => {
    connectingRef.current = value;
    if (mounted.current) setConnecting(value);
  };

  useEffect(() => {
    mounted.current = true;
    void refresh();
    return () => {
      mounted.current = false;
      const active = connectingRef.current;
      if (active) {
        connectingRef.current = null;
        void window.axiomDesktop?.agent.desktopMcp({ action: { kind: "cancel_connect", name: active } }).catch(() => undefined);
      }
    };
  }, []);

  useEffect(() => {
    if (!draft && importText === null) {
      shouldScrollForm.current = false;
      focusTokenOnOpen.current = false;
      return;
    }
    if (shouldScrollForm.current) {
      shouldScrollForm.current = false;
      formRef.current?.scrollIntoView({ behavior: "smooth", block: "nearest" });
    }
    if (focusTokenOnOpen.current && draft?.type === "remote" && draft.auth === "bearer") {
      focusTokenOnOpen.current = false;
      tokenInputRef.current?.focus();
    }
  }, [draft, importText]);

  async function request(action: DesktopMcpAction): Promise<DesktopMcpResponse> {
    const api = window.axiomDesktop?.agent;
    if (!api?.desktopMcp) throw new Error("Restart AstreaAI to load MCP support.");
    const response = await api.desktopMcp({ expectedRevision: stateRef.current?.revision, action });
    if (mounted.current) {
      stateRef.current = response;
      setState(response);
    }
    return response;
  }

  async function perform(
    action: BusyAction,
    work: DesktopMcpAction | (() => Promise<void>),
    options?: { target?: "panel" | "form"; done?: () => void },
  ) {
    if (inFlight.current) return;
    inFlight.current = true;
    setConfirmRemove(null);
    setBusyAction(action);
    setPanelError(null);
    setFormError(null);
    try {
      if (typeof work === "function") await work();
      else await request(work);
      if (mounted.current) options?.done?.();
    } catch (cause) {
      const message = cause instanceof Error ? cause.message : String(cause);
      if (mounted.current) {
        if (options?.target === "form") setFormError(message);
        else setPanelError(message);
      }
    } finally {
      inFlight.current = false;
      updateConnecting(null);
      if (mounted.current) setBusyAction(null);
    }
  }

  async function refresh() {
    await perform({ kind: "list" }, { kind: "list" });
  }

  async function signIn(name: string) {
    updateConnecting(name);
    if (mounted.current) setBusyAction({ kind: "connect", name });
    try {
      await request({ kind: "connect", name });
    } finally {
      updateConnecting(null);
    }
  }

  async function cancelSignIn() {
    const active = connectingRef.current ?? connecting;
    if (!active) return;
    try {
      await window.axiomDesktop?.agent.desktopMcp({ action: { kind: "cancel_connect", name: active } });
    } catch (cause) {
      if (mounted.current) setPanelError(cause instanceof Error ? cause.message : String(cause));
    }
  }

  function openAdd() {
    setImportText(null);
    setPanelError(null);
    setFormError(null);
    setConfirmRemove(null);
    shouldScrollForm.current = true;
    focusTokenOnOpen.current = false;
    setDraft({ ...emptyDraft(), type: state?.remoteSupported ? "remote" : "local" });
  }

  function openImport() {
    setDraft(null);
    setPanelError(null);
    setFormError(null);
    setConfirmRemove(null);
    shouldScrollForm.current = true;
    focusTokenOnOpen.current = false;
    setImportText("");
  }

  function edit(server: DesktopMcpServer, options?: { focusToken?: boolean }) {
    setImportText(null);
    setPanelError(null);
    setFormError(null);
    setConfirmRemove(null);
    shouldScrollForm.current = true;
    focusTokenOnOpen.current = Boolean(options?.focusToken);
    setDraft({
      ...emptyDraft(),
      type: server.remote ? "remote" : "local",
      key: server.name,
      name: server.displayName ?? server.name,
      command: server.command,
      args: JSON.stringify(server.args, null, 2),
      cwd: server.cwd ?? "",
      enabled: server.enabled,
      editing: true,
      url: server.remote?.url ?? "",
      auth: server.remote?.auth ?? "none",
      legacySse: Boolean(server.remote?.legacySse),
      httpHeaders: Object.entries(server.remote?.httpHeaders ?? {}).map(([key, value]) => ({ key, value })),
      clientId: server.remote?.clientId ?? "",
      clientMetadataUrl: server.remote?.clientMetadataUrl ?? "",
      toolTimeoutSecs: String(server.toolTimeoutSecs ?? 300),
      startupTimeoutSecs: String(server.startupTimeoutSecs ?? 15),
      required: Boolean(server.required),
    });
  }

  function updateDraft(updater: (current: Draft) => Draft) {
    setFormError(null);
    setDraft((current) => (current ? updater(current) : current));
  }

  function serverInput(server: DesktopMcpServer): DesktopMcpServerInput {
    return {
      name: server.name,
      displayName: server.displayName,
      command: server.command,
      args: server.args,
      enabled: server.enabled,
      remote: server.remote,
      ...(server.readOnlyTools !== undefined ? { readOnlyTools: server.readOnlyTools } : {}),
      ...(server.toolTimeoutSecs !== undefined ? { toolTimeoutSecs: server.toolTimeoutSecs } : {}),
      ...(server.startupTimeoutSecs !== undefined ? { startupTimeoutSecs: server.startupTimeoutSecs } : {}),
      ...(server.required !== undefined ? { required: server.required } : {}),
      ...(server.cwd ? { cwd: server.cwd } : {}),
    };
  }

  function save() {
    if (!draft) return;
    try {
      const displayName = validateDisplayName(draft.name);
      const baseName = displayName.toLowerCase().replace(/[^a-z0-9_]/g, "_").replace(/^_+|_+$/g, "").slice(0, 40).replace(/_+$/g, "") || "connection";
      let name = draft.editing ? draft.key : baseName;
      let suffix = 2;
      while (!draft.editing && stateRef.current?.servers.some(server => server.name === name)) name = `${baseName}_${suffix++}`;
      const editingServer = draft.editing ? stateRef.current?.servers.find(server => server.name === draft.key) : undefined;
      const toolTimeoutText = draft.toolTimeoutSecs.trim();
      const startupTimeoutText = draft.startupTimeoutSecs.trim();
      const toolTimeoutSecs = toolTimeoutText
        ? validateTimeoutSecs(Number(toolTimeoutText), 1, 86_400, "Tool timeout")
        : 300;
      const startupTimeoutSecs = startupTimeoutText
        ? validateTimeoutSecs(Number(startupTimeoutText), 1, 120, "Startup timeout")
        : 15;
      const sharedAdvanced = {
        ...(toolTimeoutSecs !== 300 || draft.editing ? { toolTimeoutSecs } : {}),
        ...(startupTimeoutSecs !== 15 || draft.editing ? { startupTimeoutSecs } : {}),
        ...(draft.required || draft.editing ? { required: draft.required } : {}),
      };
      let server: DesktopMcpServerInput;
      if (draft.type === "remote") {
        const url = validateRemoteUrl(draft.url);
        const clientIdText = draft.clientId.trim();
        const clientMetadataText = draft.clientMetadataUrl.trim();
        const clientId = draft.auth === "oauth" && clientIdText ? validateClientId(clientIdText) : undefined;
        const clientMetadataUrl = draft.auth === "oauth" && clientMetadataText ? validateClientMetadataUrl(clientMetadataText) : undefined;
        let bearerToken: string | undefined;
        if (draft.auth === "bearer") {
          const existingHasToken = !!(draft.editing && editingServer?.remote?.auth === "bearer" && editingServer.credentialId);
          if (draft.token.length > 0) {
            bearerToken = validateBearerToken(draft.token);
          } else if (draft.clearToken) {
            if (!existingHasToken) throw new Error("Enter an API token for this connection.");
            bearerToken = "";
          } else if (!existingHasToken) {
            throw new Error("Enter an API token for this connection.");
          }
        }
        const httpHeaders: Record<string, string> = Object.create(null);
        let httpHeaderCount = 0;
        const seenLowerHeaders = new Set<string>();
        for (const row of draft.httpHeaders) {
          const headerName = validateHeaderName(row.key);
          const lower = headerName.toLowerCase();
          if (seenLowerHeaders.has(lower)) throw new Error(`Duplicate HTTP header "${headerName}".`);
          seenLowerHeaders.add(lower);
          httpHeaders[headerName] = validateHeaderValue(headerName, row.value);
          httpHeaderCount += 1;
        }
        let secretHeaders: Record<string, string> | undefined;
        if (draft.replaceSecretHeaders) {
          const nextSecret: Record<string, string> = Object.create(null);
          for (const row of draft.secretHeaders) {
            const headerName = validateHeaderName(row.key);
            const lower = headerName.toLowerCase();
            if (seenLowerHeaders.has(lower)) throw new Error(`Duplicate HTTP header "${headerName}".`);
            seenLowerHeaders.add(lower);
            nextSecret[headerName] = validateHeaderValue(headerName, row.value);
          }
          secretHeaders = nextSecret;
        }
        server = {
          name,
          displayName,
          command: "",
          args: [],
          enabled: draft.enabled,
          remote: {
            url,
            auth: draft.auth,
            ...(clientId ? { clientId } : {}),
            ...(clientMetadataUrl ? { clientMetadataUrl } : {}),
            ...(httpHeaderCount > 0 ? { httpHeaders } : {}),
            ...(draft.legacySse ? { legacySse: true } : {}),
          },
          ...(bearerToken !== undefined ? { bearerToken } : {}),
          ...(secretHeaders !== undefined ? { secretHeaders } : {}),
          ...sharedAdvanced,
        };
      } else {
        if (!draft.command.trim()) throw new Error("Enter a command for this local server.");
        const args: unknown = JSON.parse(draft.args);
        if (!Array.isArray(args) || args.some(arg => typeof arg !== "string")) throw new Error("Arguments must be a JSON array of strings.");
        const env: Record<string, string> = Object.create(null);
        for (const row of draft.env) {
          if (!row.key || Object.hasOwn(env, row.key)) throw new Error("Environment variable names must be nonempty and unique.");
          env[row.key] = row.value;
        }
        const cwdText = draft.cwd.trim();
        const cwd = cwdText ? validateLocalCwd(cwdText) : draft.editing && editingServer?.cwd ? "" : undefined;
        server = {
          name,
          displayName,
          command: draft.command,
          args,
          enabled: draft.enabled,
          remote: null,
          ...(draft.replaceEnv ? { env } : {}),
          ...(cwd !== undefined ? { cwd } : {}),
          ...sharedAdvanced,
        };
      }
      const remote = server.remote;
      void perform(
        { kind: "save", name: server.name },
        async () => {
          const saved = await request({ kind: "save", server });
          if (mounted.current) {
            setDraft((current) => (current ? { ...current, editing: true, key: server.name, token: "", clearToken: false } : current));
          }
          if (remote) {
            const connection = saved.servers.find(s => s.name === server.name);
            if (remote.auth === "oauth" && !connection?.credentialId) {
              await signIn(server.name);
              if (mounted.current) setBusyAction({ kind: "test", name: server.name });
              await request({ kind: "test", name: server.name });
            } else if (remote.auth !== "bearer" || !!connection?.credentialId) {
              if (mounted.current) setBusyAction({ kind: "test", name: server.name });
              await request({ kind: "test", name: server.name });
            }
          }
        },
        { target: "form", done: () => setDraft(null) },
      );
    } catch (cause) {
      setFormError(cause instanceof Error ? cause.message : String(cause));
    }
  }

  const connectingDisplayName = connecting ? (state?.servers.find(server => server.name === connecting)?.displayName ?? connecting) : null;
  const editingServer = draft?.editing ? state?.servers.find(server => server.name === draft.key) : undefined;
  const isClearingSavedToken = Boolean(draft?.editing && draft.type === "remote" && draft.auth === "bearer" && draft.clearToken && draft.token.length === 0);
  const submitLabel = busyAction?.kind === "connect" || busyAction?.kind === "test"
    ? "Connecting…"
    : busyAction?.kind === "save"
      ? (draft?.type === "remote" && !isClearingSavedToken ? "Connecting…" : "Saving…")
      : isClearingSavedToken
        ? "Save changes"
        : draft?.type === "remote"
          ? "Connect"
          : "Save connection";

  return (
    <div className="max-w-[640px] space-y-5 text-[13px]">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-2">
          <button type="button" className={primaryButton} disabled={busy || !state} onClick={openAdd}>
            <Plus size={14} aria-hidden="true" />
            Add connection
          </button>
          <button type="button" className={secondaryButton} disabled={busy || !state} onClick={openImport}>
            Import configuration
          </button>
        </div>
        <button
          type="button"
          className={secondaryButton}
          disabled={busy}
          onClick={() => void refresh()}
          aria-label="Refresh MCP connections"
          title="Refresh MCP connections"
        >
          {busyAction?.kind === "list" ? <LoaderCircle size={14} className="animate-spin motion-reduce:animate-none" /> : <RefreshCw size={14} />}
        </button>
      </div>

      {state?.servers.length ? (
        <p className="text-[12.5px] leading-5 text-[var(--color-text-tertiary)]">
          Enable connections here, then choose their tools under Agent in each conversation.
        </p>
      ) : null}

      {panelError ? (
        <div role="alert" className="flex items-start gap-2.5 rounded-[11px] border border-[var(--color-danger-border)] bg-[var(--color-danger-soft)] px-3.5 py-2.5 text-[12.5px] leading-5 text-[var(--color-danger-strong)]">
          <AlertTriangle size={15} className="mt-0.5 shrink-0" aria-hidden="true" />
          <p className="min-w-0 flex-1 break-words">{panelError}</p>
        </div>
      ) : null}

      {connectingDisplayName ? (
        <div role="status" className="flex flex-wrap items-center justify-between gap-3 rounded-[13px] border border-warning-border bg-warning-soft px-4 py-3 text-[12.5px] text-warning-strong">
          <div className="flex min-w-0 items-center gap-2.5">
            <LoaderCircle size={15} className="shrink-0 animate-spin motion-reduce:animate-none" aria-hidden="true" />
            <span>Finish signing in to {connectingDisplayName} in your browser. Sign-in expires after 3 minutes.</span>
          </div>
          <button type="button" className={secondaryButton} onClick={() => void cancelSignIn()}>
            Cancel sign-in
          </button>
        </div>
      ) : null}

      {draft ? (
        <form
          ref={formRef}
          noValidate
          className="space-y-4 rounded-[14px] border border-[var(--color-border-strong)] bg-[var(--wash-row)] p-5"
          onSubmit={(event) => {
            event.preventDefault();
            save();
          }}
        >
          <div className="flex items-center justify-between gap-3">
            <h3 className="text-[15px] font-medium tracking-[-0.01em] text-[var(--color-text-primary)]">
              {draft.editing ? "Edit connection" : "Add connection"}
            </h3>
            {draft.editing && draft.type === "remote" ? (
              <span className="inline-flex items-center gap-1 rounded-full bg-[var(--wash-chip)] px-2 py-0.5 text-[11px] font-medium text-[var(--color-text-secondary)]">
                <Globe2 size={11} aria-hidden="true" />
                Remote
              </span>
            ) : null}
          </div>

          <fieldset disabled={busy || draft.editing} className="grid grid-cols-2 gap-2.5" aria-label="Connection type">
            {([["remote", "Remote service", Globe2], ["local", "Local process", Terminal]] as const).map(([type, label, Icon]) => {
              const selected = draft.type === type;
              const radioDisabled = busy || draft.editing || (type === "remote" && !state?.remoteSupported);
              return (
                <label
                  key={type}
                  className={`relative flex items-center justify-between gap-2 rounded-[11px] border px-3.5 py-3 text-[13px] font-medium transition-colors focus-within:ring-2 focus-within:ring-[var(--ring-focus-visible)] ${
                    radioDisabled ? "cursor-not-allowed opacity-60" : "cursor-pointer hover:bg-[var(--wash-chip-hover)]"
                  } ${
                    selected
                      ? "border-brand bg-brand/10 text-[var(--color-text-primary)] dark:border-[var(--color-border-accent)] dark:bg-[var(--wash-chip)]"
                      : "border-[var(--color-border)] bg-[var(--surface-tile)]/60 text-[var(--color-text-secondary)]"
                  }`}
                >
                  <input
                    type="radio"
                    name="mcp-type"
                    value={type}
                    disabled={type === "remote" && !state?.remoteSupported}
                    checked={selected}
                    onChange={() => updateDraft((current) => ({ ...current, type }))}
                    className="absolute inset-0 cursor-pointer opacity-0 disabled:cursor-not-allowed"
                  />
                  <span className="flex items-center gap-2">
                    <Icon size={15} aria-hidden="true" />
                    {label}
                  </span>
                  <span
                    aria-hidden="true"
                    className={`flex h-3.5 w-3.5 shrink-0 items-center justify-center rounded-full border ${
                      selected
                        ? "border-brand bg-brand dark:border-[var(--color-text-primary)] dark:bg-transparent"
                        : "border-[var(--color-border-strong)]"
                    }`}
                  >
                    {selected ? <span className="h-1.5 w-1.5 rounded-full bg-on-brand dark:bg-[var(--color-text-primary)]" /> : null}
                  </span>
                </label>
              );
            })}
          </fieldset>

          {!state?.remoteSupported ? (
            <p className="text-[12px] text-[var(--color-text-tertiary)]">
              Restart AstreaAI with the updated native app to add remote services.
            </p>
          ) : null}

          <label className="block">
            <span className="text-[12.5px] font-medium text-[var(--color-text-secondary)]">Name</span>
            <input
              aria-label="Name"
              required
              disabled={busy}
              maxLength={128}
              className={`${input} mt-1.5`}
              value={draft.name}
              placeholder={draft.type === "remote" ? "Project tracker" : "Local files"}
              onChange={(event) => updateDraft((current) => ({ ...current, name: event.target.value }))}
            />
          </label>

          {draft.type === "remote" ? (
            <>
              <label className="block">
                <span className="text-[12.5px] font-medium text-[var(--color-text-secondary)]">Service URL</span>
                <input
                  required
                  type="url"
                  disabled={busy}
                  className={`${input} mt-1.5 font-mono text-[12.5px]`}
                  value={draft.url}
                  placeholder="https://mcp.example.com/mcp"
                  onChange={(event) => updateDraft((current) => ({ ...current, url: event.target.value }))}
                />
              </label>

              <label className="block">
                <span className="text-[12.5px] font-medium text-[var(--color-text-secondary)]">Authentication</span>
                <div className="relative mt-1.5">
                  <select
                    aria-label="Authentication"
                    disabled={busy}
                    className={`${input} appearance-none pr-9`}
                    value={draft.auth}
                    onChange={(event) =>
                      updateDraft((current) => ({
                        ...current,
                        auth: event.target.value as McpAuthentication,
                        clearToken: false,
                      }))
                    }
                  >
                    <option value="oauth">Sign in with browser</option>
                    <option value="bearer">API token</option>
                    <option value="none">No authentication</option>
                  </select>
                  <ChevronDown
                    size={14}
                    aria-hidden="true"
                    className="pointer-events-none absolute right-3 top-1/2 -translate-y-1/2 text-[var(--color-text-tertiary)]"
                  />
                </div>
              </label>

              {draft.auth === "bearer" ? (
                <div className="space-y-1.5">
                  <label htmlFor={tokenInputId} className="block text-[12.5px] font-medium text-[var(--color-text-secondary)]">
                    API token
                  </label>
                  <input
                    id={tokenInputId}
                    ref={tokenInputRef}
                    type="password"
                    autoComplete="off"
                    disabled={busy}
                    className={input}
                    value={draft.token}
                    placeholder={draft.editing && editingServer?.credentialId && !draft.clearToken ? "Leave unchanged to keep the saved token" : "Token"}
                    onChange={(event) =>
                      updateDraft((current) => ({
                        ...current,
                        token: event.target.value,
                        clearToken: false,
                      }))
                    }
                  />
                  <div className="flex flex-wrap items-center justify-between gap-2 text-[11.5px] text-[var(--color-text-tertiary)]">
                    <span>Stored in your system credential store. Saved tokens are never shown.</span>
                    {draft.editing && editingServer?.credentialId && !draft.clearToken ? (
                      <button
                        type="button"
                        disabled={busy}
                        className="font-medium text-[var(--color-text-secondary)] underline underline-offset-2 hover:text-[var(--color-text-primary)] disabled:opacity-45"
                        onClick={() => updateDraft((current) => ({ ...current, token: "", clearToken: true }))}
                      >
                        Clear saved token
                      </button>
                    ) : null}
                  </div>
                  {isClearingSavedToken ? (
                    <div role="status" className="flex items-center justify-between gap-2 rounded-lg bg-warning-soft px-3 py-2 text-[12px] text-warning-strong">
                      <span>Saved token will be cleared.</span>
                      <button
                        type="button"
                        disabled={busy}
                        className="font-medium underline underline-offset-2"
                        onClick={() => updateDraft((current) => ({ ...current, clearToken: false }))}
                      >
                        Keep saved token
                      </button>
                    </div>
                  ) : null}
                </div>
              ) : null}

              {draft.auth === "oauth" ? (
                <details className="rounded-[10px] border border-[var(--color-border)] bg-[var(--surface-tile)]/40 px-3.5 py-2.5">
                  <summary className="cursor-pointer text-[12px] font-medium text-[var(--color-text-secondary)]">
                    Advanced sign-in settings
                  </summary>
                  <div className="mt-3 space-y-3">
                    <label className="block">
                      <span className="text-[12px] font-medium text-[var(--color-text-secondary)]">Registered client ID (optional)</span>
                      <input
                        disabled={busy}
                        className={`${input} mt-1`}
                        value={draft.clientId}
                        onChange={(event) => updateDraft((current) => ({ ...current, clientId: event.target.value }))}
                      />
                    </label>
                    <label className="block">
                      <span className="text-[12px] font-medium text-[var(--color-text-secondary)]">Client metadata document URL (optional)</span>
                      <input
                        type="url"
                        disabled={busy}
                        className={`${input} mt-1 font-mono text-[12.5px]`}
                        value={draft.clientMetadataUrl}
                        onChange={(event) => updateDraft((current) => ({ ...current, clientMetadataUrl: event.target.value }))}
                      />
                    </label>
                  </div>
                </details>
              ) : null}

              <RemoteMcpNotice destination={draft.url} />
            </>
          ) : (
            <>
              <label className="block">
                <span className="text-[12.5px] font-medium text-[var(--color-text-secondary)]">Command</span>
                <input
                  required
                  disabled={busy}
                  className={`${input} mt-1.5 font-mono text-[12.5px]`}
                  value={draft.command}
                  placeholder="npx"
                  onChange={(event) => updateDraft((current) => ({ ...current, command: event.target.value }))}
                />
              </label>

              <label className="block">
                <span className="text-[12.5px] font-medium text-[var(--color-text-secondary)]">Arguments (JSON array)</span>
                <textarea
                  disabled={busy}
                  className={`${input} mt-1.5 font-mono text-[12.5px]`}
                  rows={3}
                  value={draft.args}
                  onChange={(event) => updateDraft((current) => ({ ...current, args: event.target.value }))}
                />
              </label>

              <fieldset disabled={busy} className="space-y-2.5">
                <legend className="text-[12.5px] font-medium text-[var(--color-text-secondary)]">Environment variables</legend>
                <p className="text-[11.5px] text-[var(--color-text-tertiary)]">
                  Stored values are never shown. Adding or removing variables replaces the saved environment.
                </p>
                {draft.env.map((row, index) => (
                  <div className="flex gap-2" key={index}>
                    <input
                      aria-label={`Variable ${index + 1} name`}
                      className={`${input} font-mono text-[12.5px]`}
                      placeholder="API_KEY"
                      value={row.key}
                      onChange={(event) =>
                        updateDraft((current) => ({
                          ...current,
                          replaceEnv: true,
                          env: current.env.map((v, i) => (i === index ? { ...v, key: event.target.value } : v)),
                        }))
                      }
                    />
                    <input
                      type="password"
                      autoComplete="off"
                      aria-label={`Variable ${index + 1} value`}
                      className={input}
                      value={row.value}
                      placeholder="Value"
                      onChange={(event) =>
                        updateDraft((current) => ({
                          ...current,
                          replaceEnv: true,
                          env: current.env.map((v, i) => (i === index ? { ...v, value: event.target.value } : v)),
                        }))
                      }
                    />
                    <button
                      type="button"
                      className={dangerSubtleButton}
                      aria-label={`Remove variable ${index + 1}`}
                      onClick={() =>
                        updateDraft((current) => ({
                          ...current,
                          replaceEnv: true,
                          env: current.env.filter((_, i) => i !== index),
                        }))
                      }
                    >
                      <Trash2 size={14} />
                    </button>
                  </div>
                ))}
                <div className="flex flex-wrap gap-2">
                  <button
                    type="button"
                    className={secondaryButton}
                    onClick={() => updateDraft((current) => ({ ...current, replaceEnv: true, env: [...current.env, { key: "", value: "" }] }))}
                  >
                    Add variable
                  </button>
                  {draft.editing ? (
                    <button
                      type="button"
                      className={subtleButton}
                      onClick={() => updateDraft((current) => ({ ...current, replaceEnv: true, env: [] }))}
                    >
                      Clear stored variables
                    </button>
                  ) : null}
                </div>
                {draft.replaceEnv ? (
                  <p role="status" className="text-[12px] text-[var(--color-text-secondary)]">
                    {draft.env.length ? "Saved variables will be replaced." : "Saved variables will be cleared."}
                  </p>
                ) : null}
              </fieldset>

              <p className="rounded-[11px] bg-[var(--wash-chip)] p-3 text-[12px] leading-5 text-[var(--color-text-secondary)]">
                Local processes run with your computer’s permissions and can access files and the network. They run outside the attested model environment. Only add programs you trust.
              </p>
            </>
          )}

          <details className="rounded-[10px] border border-[var(--color-border)] bg-[var(--surface-tile)]/40 px-3.5 py-2.5">
            <summary className="cursor-pointer text-[12px] font-medium text-[var(--color-text-secondary)]">
              Advanced settings
            </summary>
            <div className="mt-3 space-y-3">
              {draft.type === "remote" ? (
                <>
                  <label className="flex cursor-pointer items-start gap-2.5 text-[12px] text-[var(--color-text-primary)]">
                    <input
                      type="checkbox"
                      disabled={busy}
                      checked={draft.legacySse}
                      onChange={(event) => updateDraft((current) => ({ ...current, legacySse: event.target.checked }))}
                      className="mt-0.5 h-3.5 w-3.5 rounded border-[var(--color-border-strong)]"
                    />
                    <span>
                      <span className="font-medium">Prefer legacy HTTP+SSE transport</span>
                      <span className="block text-[11.5px] text-[var(--color-text-tertiary)]">
                        Streamable HTTP automatically falls back to same-origin legacy SSE when a server requires it. Enable this to skip Streamable HTTP probing.
                      </span>
                    </span>
                  </label>

                  <fieldset disabled={busy} className="space-y-2">
                    <legend className="text-[12px] font-medium text-[var(--color-text-secondary)]">Static HTTP headers</legend>
                    <p className="text-[11.5px] text-[var(--color-text-tertiary)]">
                      Non-secret headers (for example tenant or routing headers). Do not put API keys or tokens here.
                    </p>
                    {draft.httpHeaders.map((row, index) => (
                      <div className="flex gap-2" key={index}>
                        <input
                          aria-label={`Static header ${index + 1} name`}
                          className={`${input} font-mono text-[12px]`}
                          placeholder="X-Tenant-Id"
                          value={row.key}
                          onChange={(event) =>
                            updateDraft((current) => ({
                              ...current,
                              httpHeaders: current.httpHeaders.map((h, i) => (i === index ? { ...h, key: event.target.value } : h)),
                            }))
                          }
                        />
                        <input
                          aria-label={`Static header ${index + 1} value`}
                          className={input}
                          placeholder="Value"
                          value={row.value}
                          onChange={(event) =>
                            updateDraft((current) => ({
                              ...current,
                              httpHeaders: current.httpHeaders.map((h, i) => (i === index ? { ...h, value: event.target.value } : h)),
                            }))
                          }
                        />
                        <button
                          type="button"
                          className={dangerSubtleButton}
                          aria-label={`Remove static header ${index + 1}`}
                          onClick={() =>
                            updateDraft((current) => ({
                              ...current,
                              httpHeaders: current.httpHeaders.filter((_, i) => i !== index),
                            }))
                          }
                        >
                          <Trash2 size={14} />
                        </button>
                      </div>
                    ))}
                    <button
                      type="button"
                      className={secondaryButton}
                      onClick={() => updateDraft((current) => ({ ...current, httpHeaders: [...current.httpHeaders, { key: "", value: "" }] }))}
                    >
                      Add static header
                    </button>
                  </fieldset>

                  <fieldset disabled={busy} className="space-y-2">
                    <legend className="text-[12px] font-medium text-[var(--color-text-secondary)]">Secret HTTP headers</legend>
                    <p className="text-[11.5px] text-[var(--color-text-tertiary)]">
                      Stored write-only in your system credential store (for example X-Api-Key). Adding or removing headers replaces saved secret headers.
                    </p>
                    {draft.secretHeaders.map((row, index) => (
                      <div className="flex gap-2" key={index}>
                        <input
                          aria-label={`Secret header ${index + 1} name`}
                          className={`${input} font-mono text-[12px]`}
                          placeholder="X-Api-Key"
                          value={row.key}
                          onChange={(event) =>
                            updateDraft((current) => ({
                              ...current,
                              replaceSecretHeaders: true,
                              secretHeaders: current.secretHeaders.map((h, i) => (i === index ? { ...h, key: event.target.value } : h)),
                            }))
                          }
                        />
                        <input
                          type="password"
                          autoComplete="off"
                          aria-label={`Secret header ${index + 1} value`}
                          className={input}
                          placeholder="Secret value"
                          value={row.value}
                          onChange={(event) =>
                            updateDraft((current) => ({
                              ...current,
                              replaceSecretHeaders: true,
                              secretHeaders: current.secretHeaders.map((h, i) => (i === index ? { ...h, value: event.target.value } : h)),
                            }))
                          }
                        />
                        <button
                          type="button"
                          className={dangerSubtleButton}
                          aria-label={`Remove secret header ${index + 1}`}
                          onClick={() =>
                            updateDraft((current) => ({
                              ...current,
                              replaceSecretHeaders: true,
                              secretHeaders: current.secretHeaders.filter((_, i) => i !== index),
                            }))
                          }
                        >
                          <Trash2 size={14} />
                        </button>
                      </div>
                    ))}
                    <div className="flex flex-wrap gap-2">
                      <button
                        type="button"
                        className={secondaryButton}
                        onClick={() => updateDraft((current) => ({
                          ...current,
                          replaceSecretHeaders: true,
                          secretHeaders: [...current.secretHeaders, { key: "", value: "" }],
                        }))}
                      >
                        Add secret header
                      </button>
                      {draft.editing && editingServer?.secretHeaderKeys?.length ? (
                        <button
                          type="button"
                          className={subtleButton}
                          onClick={() => updateDraft((current) => ({ ...current, replaceSecretHeaders: true, secretHeaders: [] }))}
                        >
                          Clear stored secret headers
                        </button>
                      ) : null}
                    </div>
                    {draft.replaceSecretHeaders ? (
                      <p role="status" className="text-[11.5px] text-[var(--color-text-secondary)]">
                        {draft.secretHeaders.length ? "Saved secret headers will be replaced." : "Saved secret headers will be cleared."}
                      </p>
                    ) : null}
                  </fieldset>
                </>
              ) : (
                <label className="block">
                  <span className="text-[12px] font-medium text-[var(--color-text-secondary)]">Working directory (optional)</span>
                  <input
                    disabled={busy}
                    className={`${input} mt-1 font-mono text-[12px]`}
                    placeholder="/path/to/workspace"
                    value={draft.cwd}
                    onChange={(event) => updateDraft((current) => ({ ...current, cwd: event.target.value }))}
                  />
                  <span className="mt-1 block text-[11.5px] text-[var(--color-text-tertiary)]">
                    Must be an absolute directory path. Leave blank to use AstreaAI’s default launch directory.
                  </span>
                </label>
              )}

              <div className="grid grid-cols-2 gap-3">
                <label className="block">
                  <span className="text-[12px] font-medium text-[var(--color-text-secondary)]">Tool timeout (seconds)</span>
                  <input
                    type="number"
                    min={1}
                    max={86400}
                    disabled={busy}
                    className={`${input} mt-1 tabular-nums`}
                    value={draft.toolTimeoutSecs}
                    onChange={(event) => updateDraft((current) => ({ ...current, toolTimeoutSecs: event.target.value }))}
                  />
                </label>
                <label className="block">
                  <span className="text-[12px] font-medium text-[var(--color-text-secondary)]">Startup timeout (seconds)</span>
                  <input
                    type="number"
                    min={1}
                    max={120}
                    disabled={busy}
                    className={`${input} mt-1 tabular-nums`}
                    value={draft.startupTimeoutSecs}
                    onChange={(event) => updateDraft((current) => ({ ...current, startupTimeoutSecs: event.target.value }))}
                  />
                </label>
              </div>

              <label className="flex cursor-pointer items-start gap-2.5 text-[12px] text-[var(--color-text-primary)]">
                <input
                  type="checkbox"
                  disabled={busy}
                  checked={draft.required}
                  onChange={(event) => updateDraft((current) => ({ ...current, required: event.target.checked }))}
                  className="mt-0.5 h-3.5 w-3.5 rounded border-[var(--color-border-strong)]"
                />
                <span>
                  <span className="font-medium">Required connection</span>
                  <span className="block text-[11.5px] text-[var(--color-text-tertiary)]">
                    Abort turns that select this server if it fails to start. When unchecked, other selected servers continue normally.
                  </span>
                </span>
              </label>
            </div>
          </details>

          <label className="flex w-fit cursor-pointer items-center gap-2.5 text-[13px] font-medium text-[var(--color-text-primary)]">
            <McpSwitch
              checked={draft.enabled}
              disabled={busy}
              onChange={(enabled) => updateDraft((current) => ({ ...current, enabled }))}
            />
            <span>Enable this connection</span>
          </label>

          {formError ? (
            <div role="alert" className="flex items-start gap-2 rounded-[10px] border border-[var(--color-danger-border)] bg-[var(--color-danger-soft)] px-3 py-2 text-[12px] leading-5 text-[var(--color-danger-strong)]">
              <AlertTriangle size={14} className="mt-0.5 shrink-0" aria-hidden="true" />
              <span className="min-w-0 break-words">{formError}</span>
            </div>
          ) : null}

          <div className="flex flex-wrap items-center gap-2 border-t border-[var(--color-border)] pt-3">
            <button className={primaryButton} disabled={busy} type="submit">
              {busyAction?.kind === "save" || busyAction?.kind === "connect" || busyAction?.kind === "test" ? (
                <LoaderCircle size={13} className="animate-spin motion-reduce:animate-none" aria-hidden="true" />
              ) : null}
              {submitLabel}
            </button>
            <button
              className={subtleButton}
              disabled={busy}
              type="button"
              onClick={() => {
                setFormError(null);
                setDraft(null);
              }}
            >
              Cancel
            </button>
          </div>
        </form>
      ) : null}

      {importText !== null ? (
        <form
          ref={formRef}
          className="space-y-4 rounded-[14px] border border-[var(--color-border-strong)] bg-[var(--wash-row)] p-5"
          onSubmit={(event) => {
            event.preventDefault();
            try {
              const imported = parseMcpConfig(importText);
              if (!state?.remoteSupported && imported.some(server => !!server.remote)) {
                throw new Error("Restart AstreaAI with the updated native app to import remote services.");
              }
              void perform({ kind: "import" }, { kind: "import", servers: imported }, {
                target: "form",
                done: () => setImportText(null),
              });
            } catch (cause) {
              setFormError(cause instanceof Error ? cause.message : String(cause));
            }
          }}
        >
          <div>
            <h3 className="text-[15px] font-medium tracking-[-0.01em] text-[var(--color-text-primary)]">
              Import configuration
            </h3>
            <p className="mt-1 text-[12px] text-[var(--color-text-tertiary)]">
              Imports start disabled. Review each destination or command, enable the connections you trust, and test them before selecting tools.
            </p>
          </div>

          <label className="block">
            <span className="text-[12.5px] font-medium text-[var(--color-text-secondary)]">Paste MCP configuration</span>
            <textarea
              aria-label="MCP configuration JSON"
              disabled={busy}
              className={`${input} mt-1.5 font-mono text-[12px]`}
              rows={6}
              value={importText}
              onChange={(event) => {
                setFormError(null);
                setImportText(event.target.value);
              }}
              placeholder={'{"mcpServers":{"example":{"url":"https://mcp.example.com/mcp"}}}'}
            />
          </label>

          <RemoteMcpNotice compact />

          {formError ? (
            <div role="alert" className="flex items-start gap-2 rounded-[10px] border border-[var(--color-danger-border)] bg-[var(--color-danger-soft)] px-3 py-2 text-[12px] leading-5 text-[var(--color-danger-strong)]">
              <AlertTriangle size={14} className="mt-0.5 shrink-0" aria-hidden="true" />
              <span className="min-w-0 break-words">{formError}</span>
            </div>
          ) : null}

          <div className="flex flex-wrap items-center gap-2 border-t border-[var(--color-border)] pt-3">
            <button type="submit" className={primaryButton} disabled={busy}>
              {busyAction?.kind === "import" ? (
                <LoaderCircle size={13} className="animate-spin motion-reduce:animate-none" aria-hidden="true" />
              ) : null}
              {busyAction?.kind === "import" ? "Importing…" : "Import connections"}
            </button>
            <button
              type="button"
              className={subtleButton}
              disabled={busy}
              onClick={() => {
                setFormError(null);
                setImportText(null);
              }}
            >
              Cancel
            </button>
          </div>
        </form>
      ) : null}

      {state?.servers.length === 0 && !draft && importText === null ? (
        <div className="flex flex-col items-center rounded-[14px] border border-[var(--color-border)] bg-[var(--wash-row)] px-6 py-10 text-center">
          <div className="flex h-10 w-10 items-center justify-center rounded-[12px] bg-[var(--wash-chip)] text-[var(--color-text-tertiary)]">
            <Plug size={18} aria-hidden="true" />
          </div>
          <h3 className="mt-3 text-[14px] font-medium text-[var(--color-text-primary)]">No MCP connections yet</h3>
          <p className="mt-1 max-w-[360px] text-[12.5px] leading-5 text-[var(--color-text-tertiary)]">
            Connect remote HTTP services or local MCP tools, then choose which tools are available in each thread.
          </p>
        </div>
      ) : null}

      <div className="space-y-3">
        {state?.servers.map((server) => {
          const displayName = server.displayName ?? server.name;
          const isTesting = busyAction?.kind === "test" && busyAction.name === server.name;
          const isConnecting = busyAction?.kind === "connect" && busyAction.name === server.name;
          const isDisconnecting = busyAction?.kind === "disconnect" && busyAction.name === server.name;
          const isDeleting = busyAction?.kind === "delete" && busyAction.name === server.name;
          const needsBearerToken = server.remote?.auth === "bearer" && (!server.credentialId || server.status === "needs_auth");
          const needsOAuthSignIn = server.remote?.auth === "oauth" && (!server.credentialId || server.status === "needs_auth");
          const totalTools = server.toolCount ?? server.tools.length;
          const readOnlySet = new Set(server.readOnlyTools ?? []);
          const confirmingDelete = confirmRemove === server.name;

          return (
            <section
              key={server.name}
              aria-label={`${displayName} connection`}
              className="overflow-hidden rounded-[13px] border border-[var(--color-border)] bg-[var(--wash-row)]"
            >
              <div className="flex items-start justify-between gap-3 px-4 pt-4">
                <div className="min-w-0">
                  <div className="flex flex-wrap items-center gap-2">
                    <h3 className="break-words text-[14px] font-medium text-[var(--color-text-primary)]">
                      {displayName}
                    </h3>
                    <span className="inline-flex items-center gap-1 rounded-md bg-[var(--wash-chip)] px-2 py-0.5 text-[11px] text-[var(--color-text-secondary)]">
                      {server.remote ? <Globe2 size={11} aria-hidden="true" /> : <Terminal size={11} aria-hidden="true" />}
                      {server.remote ? "Remote" : "Local process"}
                    </span>
                    {server.remote ? (
                      <span className="inline-flex items-center rounded-md bg-[var(--wash-chip)] px-2 py-0.5 text-[11px] text-[var(--color-text-tertiary)]">
                        {authLabel(server.remote.auth)}
                      </span>
                    ) : null}
                    {server.transportUsed === "legacy_sse" ? (
                      <span className="inline-flex items-center rounded-md bg-[var(--wash-chip)] px-2 py-0.5 text-[11px] text-[var(--color-text-tertiary)]">
                        Legacy SSE
                      </span>
                    ) : null}
                    {server.supportsResources ? (
                      <span className="inline-flex items-center rounded-md bg-[var(--wash-chip)] px-2 py-0.5 text-[11px] text-[var(--color-text-tertiary)]">
                        Resources
                      </span>
                    ) : null}
                    {server.prompts?.length ? (
                      <span className="inline-flex items-center rounded-md bg-[var(--wash-chip)] px-2 py-0.5 text-[11px] text-[var(--color-text-tertiary)]">
                        {server.prompts.length} {server.prompts.length === 1 ? "prompt" : "prompts"}
                      </span>
                    ) : null}
                    {server.required ? (
                      <span className="inline-flex items-center rounded-md bg-[var(--wash-chip)] px-2 py-0.5 text-[11px] text-[var(--color-text-tertiary)]">
                        Required
                      </span>
                    ) : null}
                  </div>
                  <p className="mt-1 break-all font-mono text-[11.5px] text-[var(--color-text-tertiary)]">
                    {server.remote
                      ? safeRemoteDisplay(server.remote.url)
                      : `${server.command}${server.args.length ? ` ${server.args.join(" ")}` : ""}`}
                  </p>
                </div>

                <label className="flex shrink-0 cursor-pointer items-center gap-2 text-[12px] font-medium text-[var(--color-text-secondary)]">
                  <span>Enabled</span>
                  <McpSwitch
                    checked={server.enabled}
                    disabled={busy}
                    onChange={() =>
                      void perform(
                        { kind: "save", name: server.name },
                        { kind: "save", server: { ...serverInput(server), enabled: !server.enabled } },
                      )
                    }
                  />
                </label>
              </div>

              <div className="mt-3 space-y-2.5 px-4">
                <div className="flex flex-wrap items-center gap-2 text-[12px]">
                  {server.status === "tested" ? (
                    <>
                      <span className="inline-flex h-4 w-4 items-center justify-center rounded-full bg-[var(--color-success-glow)] text-[var(--color-success)]">
                        <Check size={11} strokeWidth={2.5} aria-hidden="true" />
                      </span>
                      <span className="font-medium text-[var(--color-text-primary)]">
                        Ready with {totalTools} {totalTools === 1 ? "tool" : "tools"}
                      </span>
                    </>
                  ) : server.status === "needs_auth" ? (
                    <>
                      <span className="h-2 w-2 shrink-0 rounded-full bg-[var(--color-warning)]" aria-hidden="true" />
                      <span className="font-medium text-warning-strong">
                        {server.remote?.auth === "bearer"
                          ? "Needs API token"
                          : server.remote?.auth === "oauth"
                            ? "Needs sign-in"
                            : "Needs sign-in or API token"}
                      </span>
                    </>
                  ) : server.status === "error" ? (
                    <>
                      <span className="h-2 w-2 shrink-0 rounded-full bg-[var(--color-danger)]" aria-hidden="true" />
                      <span className="font-medium text-[var(--color-danger-strong)]">Connection failed</span>
                    </>
                  ) : (
                    <>
                      <span className="h-2 w-2 shrink-0 rounded-full bg-[var(--dot-idle)]" aria-hidden="true" />
                      <span className="text-[var(--color-text-secondary)]">Not tested</span>
                    </>
                  )}
                  {server.catalogStale ? (
                    <span className="rounded-full bg-warning-soft px-2 py-0.5 text-[11px] font-medium text-warning-strong">
                      Tools changed — re-test to update
                    </span>
                  ) : null}
                </div>

                {server.error ? (
                  <p
                    role="status"
                    className="flex items-start gap-2 rounded-[10px] border border-[var(--color-danger-border)] bg-[var(--color-danger-soft)] px-3 py-2 text-[12px] leading-5 text-[var(--color-danger-strong)]"
                  >
                    <AlertTriangle size={14} className="mt-0.5 shrink-0" aria-hidden="true" />
                    <span className="min-w-0 break-words">{server.error}</span>
                  </p>
                ) : null}

                {server.diagnostics ? (
                  <details className="rounded-[10px] border border-[var(--color-border)] bg-[var(--surface-track)] px-3 py-2 text-[11.5px]">
                    <summary className="cursor-pointer font-medium text-[var(--color-text-secondary)]">
                      Error diagnostics (redacted stderr)
                    </summary>
                    <pre className="mt-2 max-h-40 overflow-auto whitespace-pre-wrap break-words font-mono text-[11px] leading-4 text-[var(--color-text-secondary)]">
                      {server.diagnostics}
                    </pre>
                  </details>
                ) : null}

                <p className="text-[12px] leading-5 text-[var(--color-text-tertiary)]">
                  {server.remote
                    ? "Tool inputs are shared with this service outside AstreaAI’s attested environment."
                    : "Runs with your computer’s permissions, outside the attested model environment."}
                </p>

                {server.cwd ? (
                  <p className="text-[12px] text-[var(--color-text-tertiary)]">
                    Working directory: <span className="break-all font-mono">{server.cwd}</span>
                  </p>
                ) : null}

                {server.environmentKeys.length ? (
                  <p className="text-[12px] text-[var(--color-text-tertiary)]">
                    Saved variables: <span className="font-mono">{server.environmentKeys.join(", ")}</span>
                  </p>
                ) : null}

                {server.secretHeaderKeys?.length ? (
                  <p className="text-[12px] text-[var(--color-text-tertiary)]">
                    Saved secret headers: <span className="font-mono">{server.secretHeaderKeys.join(", ")}</span>
                  </p>
                ) : null}
              </div>

              <div className="mt-3.5 flex flex-wrap items-center gap-2 border-t border-[var(--color-border)] px-4 py-3">
                {server.remote?.auth === "oauth" ? (
                  <button
                    type="button"
                    className={needsOAuthSignIn ? primaryButton : secondaryButton}
                    disabled={busy}
                    onClick={() =>
                      void perform({ kind: "connect", name: server.name }, async () => {
                        await signIn(server.name);
                        if (mounted.current) setBusyAction({ kind: "test", name: server.name });
                        await request({ kind: "test", name: server.name });
                      })
                    }
                  >
                    {isConnecting ? (
                      <LoaderCircle size={13} className="animate-spin motion-reduce:animate-none" aria-hidden="true" />
                    ) : null}
                    {isConnecting ? "Signing in…" : server.credentialId ? "Reconnect" : "Sign in"}
                  </button>
                ) : null}

                {needsBearerToken ? (
                  <button
                    type="button"
                    className={primaryButton}
                    disabled={busy}
                    onClick={() => edit(server, { focusToken: true })}
                  >
                    <KeyRound size={13} aria-hidden="true" />
                    Add API token
                  </button>
                ) : null}

                <button
                  type="button"
                  className={secondaryButton}
                  disabled={busy}
                  onClick={() => void perform({ kind: "test", name: server.name }, { kind: "test", name: server.name })}
                >
                  {isTesting ? (
                    <LoaderCircle size={13} className="animate-spin motion-reduce:animate-none" aria-hidden="true" />
                  ) : null}
                  {isTesting ? "Testing…" : "Test connection"}
                </button>

                <button type="button" className={secondaryButton} disabled={busy} onClick={() => edit(server)}>
                  Edit
                </button>

                <div className="ml-auto flex flex-wrap items-center gap-1.5">
                  {server.remote && server.credentialId ? (
                    <button
                      type="button"
                      className={subtleButton}
                      disabled={busy}
                      onClick={() =>
                        void perform({ kind: "disconnect", name: server.name }, { kind: "disconnect", name: server.name })
                      }
                    >
                      {isDisconnecting ? "Disconnecting…" : "Disconnect"}
                    </button>
                  ) : null}

                  {confirmingDelete ? (
                    <div className="flex items-center gap-1.5 rounded-lg border border-[var(--color-danger-border)] bg-[var(--color-danger-soft)] px-2 py-1">
                      <span className="text-[12px] font-medium text-[var(--color-danger-strong)]">Remove?</span>
                      <button
                        type="button"
                        disabled={busy}
                        className="rounded-md bg-[var(--color-danger)] px-2 py-1 text-[11.5px] font-medium text-on-accent transition-opacity disabled:opacity-45"
                        onClick={() =>
                          void perform({ kind: "delete", name: server.name }, { kind: "delete", name: server.name })
                        }
                      >
                        {isDeleting ? "Removing…" : "Confirm removal"}
                      </button>
                      <button
                        type="button"
                        disabled={busy}
                        className={subtleButton}
                        onClick={() => setConfirmRemove(null)}
                      >
                        Cancel
                      </button>
                    </div>
                  ) : (
                    <button
                      type="button"
                      className={dangerSubtleButton}
                      disabled={busy}
                      onClick={() => setConfirmRemove(server.name)}
                    >
                      Remove
                    </button>
                  )}
                </div>
              </div>

              {totalTools > 0 ? (
                <details className="border-t border-[var(--color-border)] bg-[var(--surface-track)] px-4 py-2.5">
                  <summary className="flex cursor-pointer list-none items-center justify-between text-[12px] font-medium text-[var(--color-text-secondary)]">
                    <span>Inspect tools</span>
                    <span className="rounded-full bg-[var(--wash-chip)] px-2 py-0.5 text-[11px] tabular-nums text-[var(--color-text-tertiary)]">
                      {totalTools}
                    </span>
                  </summary>
                  {state?.v3Supported ? (
                    <p className="mt-2 text-[11.5px] leading-4 text-[var(--color-text-tertiary)]">
                      Mark a tool read-only only if you trust it to never modify data or trigger side effects. Server hints are never trusted automatically.
                    </p>
                  ) : null}
                  {totalTools > server.tools.length ? (
                    <p className="mt-1.5 text-[11.5px] text-[var(--color-text-tertiary)]">
                      Showing first {server.tools.length} of {totalTools} tools. Use Agent → MCP connections → Customize tools to search all {totalTools} tools.
                    </p>
                  ) : null}
                  <ul className="mt-2.5 divide-y divide-[var(--color-border)]">
                    {server.tools.map((tool) => {
                      const remoteToolName = tool.remoteName ?? tool.name;
                      const isReadOnly = readOnlySet.has(remoteToolName);
                      return (
                        <li key={tool.name} className="flex items-start justify-between gap-3 py-2 first:pt-0 last:pb-0">
                          <div className="min-w-0 flex-1">
                            <p className="break-all font-mono text-[11.5px] text-[var(--color-text-primary)]">{tool.name}</p>
                            {tool.description ? (
                              <p className="mt-0.5 text-[12px] leading-5 text-[var(--color-text-tertiary)]">{tool.description}</p>
                            ) : null}
                          </div>
                          {state?.v3Supported ? (
                            <label className="flex shrink-0 cursor-pointer items-center gap-1.5 text-[11.5px] text-[var(--color-text-secondary)]">
                              <input
                                type="checkbox"
                                disabled={busy}
                                checked={isReadOnly}
                                aria-label={`Trust ${remoteToolName} as read-only`}
                                onChange={(event) => {
                                  const nextReadOnly = event.target.checked
                                    ? [...new Set([...(server.readOnlyTools ?? []), remoteToolName])]
                                    : (server.readOnlyTools ?? []).filter((name) => name !== remoteToolName);
                                  void perform(
                                    { kind: "save", name: server.name },
                                    { kind: "save", server: { ...serverInput(server), readOnlyTools: nextReadOnly } },
                                  );
                                }}
                                className="h-3.5 w-3.5 rounded border-[var(--color-border-strong)]"
                              />
                              <span>Read-only</span>
                            </label>
                          ) : null}
                        </li>
                      );
                    })}
                  </ul>
                </details>
              ) : null}
            </section>
          );
        })}
      </div>
    </div>
  );
}
