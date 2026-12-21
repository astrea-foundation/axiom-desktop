import type { ClientState } from "@axiom/axiom-acp-client";
import { useEffect, useRef, useState } from "react";
import type { AgentApi } from "../../preload/agent-api";
import { applyStatePatch } from "../../shared/state-patch";

const EMPTY_AGENT_STATE: ClientState = {
  connected: false,
  runtimeInstanceId: null,
  lastSequence: 0,
  sessions: {},
  catalog: [],
  collections: { revision: 0, collections: [] },
  preferences: null,
  account: null,
  billing: null,
  diagnostic: "",
  error: null,
};

/**
 * Follow agent state through patches where the bridge provides them. Sessions
 * and rows an update did not touch stay the same objects, so memoized views
 * of them are not recomputed.
 */
export function subscribeAgentState(api: Pick<AgentApi, "onState" | "onStateUpdate">, listener: (state: ClientState) => void): () => void {
  if (!api.onStateUpdate) return api.onState(listener);
  let current: ClientState | null = null;
  return api.onStateUpdate((update) => {
    if ("state" in update) current = update.state;
    else if (current) for (const patch of update.patches) current = applyStatePatch(current, patch);
    else return;
    listener(current);
  });
}

const connectionScope = (state: ClientState) => JSON.stringify([
  state.connected, state.runtimeInstanceId,
  state.account?.state === "valid" ? state.account.account?.id ?? null : null,
]);

export function useDesktopState(setUiError: (error: string | null) => void) {
  const latestScope = useRef(connectionScope(EMPTY_AGENT_STATE));
  const latestConnectionRevision = useRef(0);
  const [{ agentState, errorRevision, connectionRevision }, setSnapshot] = useState({
    agentState: EMPTY_AGENT_STATE, errorRevision: 0, connectionRevision: 0,
  });

  useEffect(() => {
    const api = window.axiomDesktop?.agent;
    if (!api) {
      setUiError("AstreaAI Desktop bridge is unavailable");
      return;
    }
    let disposed = false;
    let receivedLiveState = false;
    const setAgentState = (state: ClientState) => {
      const scope = connectionScope(state);
      if (scope !== latestScope.current) {
        latestScope.current = scope;
        latestConnectionRevision.current++;
      }
      // Invalidate asynchronous work at notification ingestion, before React
      // renders. An away-and-back sequence can otherwise disappear in a batch.
      const revision = latestConnectionRevision.current;
      setSnapshot((previous) => ({
        agentState: state, connectionRevision: revision,
        // Count distinct error occurrences even when recovery and a new failure
        // arrive in one React batch. Ordinary state refreshes keep dismissal.
        errorRevision: previous.errorRevision + (state.error && state.error !== previous.agentState.error ? 1 : 0),
      }));
    };
    const unsubscribeErrors = api.onSnapshotError?.(() => setUiError("Could not reload the conversation state. Reconnect to refresh it."));
    const unsubscribe = subscribeAgentState(api, (state) => {
      if (disposed) return;
      receivedLiveState = true;
      setAgentState(state);
    });
    void api.getState().then((state) => {
      // Subscription is installed first so an older IPC snapshot can never
      // overwrite a newer sidecar-ready event that raced its round trip.
      if (!disposed && !receivedLiveState) setAgentState(state);
    }).catch((error: unknown) => {
      if (!disposed) setUiError(String(error));
    });
    return () => {
      disposed = true;
      unsubscribeErrors?.();
      unsubscribe();
    };
  }, []);

  return { agentState, errorRevision, connectionContext: { revision: connectionRevision, latest: latestConnectionRevision } };
}
