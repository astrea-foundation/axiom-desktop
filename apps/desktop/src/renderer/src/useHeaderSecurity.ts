import { useCallback, useEffect, useRef, useState } from "react";
import type { ClientSessionState, SecurityEvidence, SecurityStatus } from "@axiom/chat-core/viewTypes";

export interface StandaloneSecurityEntry {
  security: SecurityStatus;
  securityEvidence: SecurityEvidence | null;
  pending: boolean;
  error: string | null;
}

const DEFAULT_ENTRY: StandaloneSecurityEntry = {
  security: { state: "unverified" },
  securityEvidence: null,
  pending: false,
  error: null,
};

function cleanSecurityError(error: unknown): string {
  if (!(error instanceof Error)) return "Verification failed";
  const cleaned = error.message
    .trim()
    .replace(/^(?:Error invoking remote method '[^']+':\s*)?(?:Error:\s*)?/i, "")
    .trim();
  return cleaned || "Verification failed";
}

function isEntryFresh(entry: StandaloneSecurityEntry | undefined, modelId: string): boolean {
  const evidence = entry?.securityEvidence;
  return Boolean(
    entry
      && (entry.security.state === "verified" || entry.security.state === "degraded")
      && evidence
      && evidence.modelId === modelId
      && evidence.status.state === entry.security.state
      && Number.isFinite(evidence.hardExpiresAtUnixSeconds)
      && evidence.hardExpiresAtUnixSeconds * 1000 > Date.now(),
  );
}

/**
 * Tracks standalone security verification reports keyed by model ID for views
 * without an open thread session (Welcome and Composer Image/Video tabs).
 */
export function useHeaderSecurity({
  scopeKey,
  connected,
}: {
  scopeKey: string;
  connected: boolean;
}) {
  const [entries, setEntries] = useState<Record<string, StandaloneSecurityEntry>>({});
  const entriesRef = useRef(entries);
  entriesRef.current = entries;
  const scopeRef = useRef(0);
  const inFlight = useRef(new Map<string, Promise<unknown>>());

  useEffect(() => {
    scopeRef.current += 1;
    inFlight.current.clear();
    setEntries({});
  }, [scopeKey, connected]);

  const verifyModel = useCallback(async (modelId: string, refresh: boolean) => {
    if (!modelId) throw new Error("Choose a model before verifying");
    const prewarm = window.axiomDesktop?.agent?.prewarmSecurity;
    if (!prewarm) throw new Error("Verification is unavailable");
    if (!refresh) {
      const existing = inFlight.current.get(modelId);
      if (existing) return existing;
    }

    const requestScope = scopeRef.current;
    const preserveValid = !refresh && isEntryFresh(entriesRef.current[modelId], modelId);
    setEntries((current) => {
      const prev = current[modelId] ?? DEFAULT_ENTRY;
      return {
        ...current,
        [modelId]: {
          ...prev,
          pending: !preserveValid,
          error: null,
        },
      };
    });

    const work = Promise.resolve()
      .then(async () => {
        const result = await prewarm(modelId, refresh || undefined);
        if (scopeRef.current !== requestScope) return result;
        setEntries((current) => ({
          ...current,
          [modelId]: {
            security: result.status,
            securityEvidence: result.evidence ?? null,
            pending: false,
            error: null,
          },
        }));
        return result;
      })
      .catch((error) => {
        if (scopeRef.current === requestScope) {
          const detail = cleanSecurityError(error);
          const state = /OutOfDate|requires security updates/i.test(detail) ? "outdated" : "failed";
          setEntries((current) => ({
            ...current,
            [modelId]: {
              security: { state, detail },
              securityEvidence: null,
              pending: false,
              error: null,
            },
          }));
        }
        throw error;
      })
      .finally(() => {
        if (inFlight.current.get(modelId) === work) inFlight.current.delete(modelId);
      });

    if (!refresh) inFlight.current.set(modelId, work);
    return work;
  }, []);

  const ensure = useCallback((modelId: string) => verifyModel(modelId, false), [verifyModel]);
  const verify = useCallback((modelId: string) => verifyModel(modelId, true), [verifyModel]);

  const sessionFor = useCallback((modelId: string, sessionId: string): ClientSessionState => {
    const entry = entries[modelId] ?? DEFAULT_ENTRY;
    return {
      sessionId,
      title: null,
      cwd: "",
      settings: { model: modelId, thinkingLevel: "medium", permissionProfile: "desktop" },
      security: entry.security,
      securityEvidence: entry.securityEvidence,
      securityVerificationPending: entry.pending,
      securityVerificationError: entry.error,
      modes: [],
      currentModeId: null,
      configOptions: [],
      timeline: [],
      interactions: [],
      running: false,
      needsResync: false,
      threadRevision: 0,
      lastTimelineSequence: 0,
    };
  }, [entries]);

  return { ensure, verify, sessionFor };
}
