import { useChatLocale } from "@axiom/chat-ui/ChatLocale";
import type { ClientState } from "@axiom/axiom-acp-client";
import { useCallback, useEffect, useRef, useState } from "react";
import { desktopMessages } from "./lib/desktopMessages";
import { accountPresentation, signInErrorMessage, type SignInState } from "./signInFlow";

export function useNativeAccount(agentState: ClientState, desktopReady: boolean,
  refreshModels: () => void, clearModels: () => void,
  onOpenSignIn: () => void, setUiError: (error: string | null) => void) {
  const { locale } = useChatLocale();
  const [signInState, setSignInState] = useState<SignInState>({ kind: "closed" });
  const signInGeneration = useRef(0);
  const signInPending = useRef(false);
  const activeLoginId = useRef<string | null>(null);
  const pendingCancel = useRef<Promise<unknown> | null>(null);
  const signInCloseTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const accountView = accountPresentation(agentState.connected, desktopReady, agentState.account, locale);
  const requiresSignIn = accountView.kind === "signed-out" || accountView.kind === "expired";
  const refreshAccount = useCallback(async () => {
    const api = window.axiomDesktop?.agent;
    if (!api || !agentState.connected) return;
    if (!signInPending.current) setSignInState({ kind: "closed" });
    setUiError(null);
    try {
      const { status } = await api.accountStatus();
      refreshModels();
      // A failed check keeps the confirmed account and its open chats.
      const kept = status.state === "unavailable" && (await api.getState()).account?.state === "valid";
      setUiError(kept ? desktopMessages[locale].accountCheckFailed : null);
    } catch (error) {
      setUiError(error instanceof Error ? error.message : String(error));
    }
  }, [agentState.connected, locale, refreshModels, setUiError]);

  const logout = useCallback(() => {
    void (async () => {
      try {
        await window.axiomDesktop?.agent.logout();
        if (!signInPending.current) setSignInState({ kind: "closed" });
        clearModels();
        setUiError(null);
      } catch (error) {
        setUiError(error instanceof Error ? error.message : String(error));
      }
    })();
  }, [clearModels, setUiError]);

  const refreshBilling = useCallback(async () => {
    const api = window.axiomDesktop?.agent;
    if (!api || !agentState.connected || agentState.account?.state !== "valid") {
      throw new Error("Sign in to load billing");
    }
    await api.billingStatus();
  }, [agentState.account?.state, agentState.connected]);

  const refreshAfterAccountPortal = useRef(false);

  useEffect(() => {
    const refreshOnReturn = () => {
      if (!refreshAfterAccountPortal.current || !agentState.connected) return;
      refreshAfterAccountPortal.current = false;
      void refreshAccount();
      void refreshBilling().catch(() => {});
    };
    window.addEventListener("focus", refreshOnReturn);
    return () => window.removeEventListener("focus", refreshOnReturn);
  }, [agentState.connected, refreshAccount, refreshBilling]);

  const cancelLogin = useCallback((loginId: string) => {
    const cancel = window.axiomDesktop?.agent.nativeLoginCancel(loginId)
      .catch(() => undefined)
      .finally(() => {
        if (pendingCancel.current === cancel) pendingCancel.current = null;
      }) ?? null;
    pendingCancel.current = cancel;
  }, []);

  const cancelNativeSignIn = useCallback(() => {
    signInGeneration.current += 1;
    signInPending.current = false;
    if (signInCloseTimer.current) {
      clearTimeout(signInCloseTimer.current);
      signInCloseTimer.current = null;
    }
    const loginId = activeLoginId.current;
    activeLoginId.current = null;
    setSignInState({ kind: "closed" });
    if (loginId) cancelLogin(loginId);
  }, [cancelLogin]);

  const openSignIn = useCallback(() => {
    onOpenSignIn();
    setUiError(null);
    if (signInPending.current) return;
    const api = window.axiomDesktop?.agent;
    if (!api || !agentState.connected) {
      setSignInState({
        kind: "error",
        message: "AstreaAI CLI is not connected yet. Wait a moment and try again.",
      });
      return;
    }

    const generation = ++signInGeneration.current;
    signInPending.current = true;
    if (signInCloseTimer.current) {
      clearTimeout(signInCloseTimer.current);
      signInCloseTimer.current = null;
    }
    activeLoginId.current = null;
    setSignInState({ kind: "starting" });

    void (async () => {
      try {
        await pendingCancel.current?.catch(() => undefined);
        if (generation !== signInGeneration.current) return;
        const started = await api.nativeLoginStart();
        const loginId = started.login.loginId;
        if (generation !== signInGeneration.current) {
          // A cancelled start can still finish its ACP round trip. Explicitly cancel
          // the short-lived server authorization without trying to complete it.
          cancelLogin(loginId);
          return;
        }

        activeLoginId.current = loginId;
        setSignInState({ kind: "waiting", login: started.login });
        const completed = await api.nativeLoginComplete(loginId);
        if (activeLoginId.current === loginId) activeLoginId.current = null;
        if (generation !== signInGeneration.current) return;
        if (completed.status.state !== "valid") {
          throw new Error(completed.status.detail || "AstreaAI did not return a valid account after approval.");
        }

        signInPending.current = false;
        setSignInState({ kind: "success" });
        refreshModels();
        setUiError(null);
        signInCloseTimer.current = setTimeout(() => {
          if (generation === signInGeneration.current) setSignInState({ kind: "closed" });
          signInCloseTimer.current = null;
        }, 900);
      } catch (error) {
        if (generation !== signInGeneration.current) return;
        activeLoginId.current = null;
        signInPending.current = false;
        setSignInState({ kind: "error", message: signInErrorMessage(error) });
      }
    })();
  }, [agentState.connected, cancelLogin, onOpenSignIn, refreshModels, setUiError]);

  useEffect(() => () => {
    signInGeneration.current += 1;
    if (signInCloseTimer.current) clearTimeout(signInCloseTimer.current);
    const loginId = activeLoginId.current;
    if (loginId) cancelLogin(loginId);
  }, [cancelLogin]);
  const openAccountPortal = () => {
    refreshAfterAccountPortal.current = true;
    void window.axiomDesktop?.agent.openAccountPortal().catch((error: unknown) => {
      refreshAfterAccountPortal.current = false;
      setUiError(error instanceof Error ? error.message : String(error));
    });
  };
  return { accountView, requiresSignIn, signInState, setSignInState, refreshAccount, logout, refreshBilling, cancelNativeSignIn, openSignIn, openAccountPortal };
}
