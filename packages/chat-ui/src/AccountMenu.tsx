/** @jsxRuntime automatic */
import { chatTranslator, type ChatTranslator } from "./messages";
import { useChatLocale } from "./ChatLocale";
import { ChevronUp, Flag, LoaderCircle, LogIn, LogOut, Settings, Shield, WalletCards } from "lucide-react";
import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import type { BillingStatus } from "@axiom/chat-core/viewTypes";
import type { AccountPresentation } from "@axiom/chat-core/account";
import { creditBalanceParts, hasWeeklyAllowance } from "@axiom/chat-core/creditBalances";
import { usdFromMicrousd } from "./currency";

export interface AccountMenuProps {
  account: AccountPresentation;
  accountId: string | null;
  billing: BillingStatus | null;
  connected: boolean;
  onRefreshBalance: () => Promise<void>;
  onSignIn: () => void;
  onLogout: () => void;
  onOpenSettings: (trigger: HTMLElement) => void;
  onOpenBalance: (trigger: HTMLElement) => void;
  onOpenProxy?: (trigger: HTMLElement) => void;
  onOpenFeedback?: (trigger: HTMLElement) => void;
}

/**
 * Credits are weekly plan allowance only. Free trial and added funds are the
 * server's dollar total; trial credit is never converted or counted as credits here.
 */
export function balanceLabel(billing: BillingStatus, t: ChatTranslator = chatTranslator("en")): string {
  const dollars = usdFromMicrousd(billing.availableMicrousd, 2);
  if (!billing.credits || !hasWeeklyAllowance(billing.credits)) return dollars;
  const { formatted, singular } = creditBalanceParts(billing.credits.allowance.remaining_units);
  return t(singular ? "account.creditBalanceOne" : "account.creditBalance", { credits: formatted, dollars });
}

export function AccountMenu({ account, accountId, billing, connected, onRefreshBalance, onSignIn, onLogout, onOpenSettings, onOpenBalance, onOpenProxy, onOpenFeedback }: AccountMenuProps) {
  const { t } = useChatLocale();
  const [open, setOpen] = useState(false);
  const [refresh, setRefresh] = useState<"loading" | "ready" | "failed">("ready");
  const trigger = useRef<HTMLButtonElement>(null);
  const menu = useRef<HTMLDivElement>(null);
  const id = useId();
  const dismiss = useCallback(() => setOpen(false), []);
  const restore = () => { trigger.current?.focus({ preventScroll: true }); dismiss(); };
  useEffect(dismiss, [accountId, account.kind, dismiss]);
  useEffect(() => {
    if (open && trigger.current?.closest("[inert]")) dismiss();
  });
  useEffect(() => {
    if (!open || !connected || account.kind !== "valid") return;
    let cancelled = false;
    setRefresh("loading");
    void onRefreshBalance().then(() => { if (!cancelled) setRefresh("ready"); }, () => { if (!cancelled) setRefresh("failed"); });
    return () => { cancelled = true; };
  }, [open, connected, accountId, account.kind, onRefreshBalance]);

  useLayoutEffect(() => {
    if (!open) return;
    const element = menu.current!;
    const anchor = trigger.current!;
    const rect = anchor.getBoundingClientRect();
    element.style.width = `${Math.min(Math.max(rect.width, 232), innerWidth - 16)}px`;
    const bounds = element.getBoundingClientRect();
    element.style.left = `${Math.max(8, Math.min(rect.left, innerWidth - bounds.width - 8))}px`;
    element.style.top = `${Math.max(8, rect.top - bounds.height - 8)}px`;
    element.querySelector<HTMLButtonElement>('[role="menuitem"]')?.focus({ preventScroll: true });
    const outside = (event: Event) => {
      if (!element.contains(event.target as Node) && !anchor.contains(event.target as Node)) dismiss();
    };
    const anchorScrolled = (event: Event) => {
      // Incoming deltas scroll the transcript, not the menu's anchor.
      if (event.target instanceof Node && event.target.contains(anchor)) dismiss();
    };
    document.addEventListener("pointerdown", outside, true);
    document.addEventListener("contextmenu", outside, true);
    document.addEventListener("scroll", anchorScrolled, true);
    window.addEventListener("resize", dismiss);
    window.addEventListener("blur", dismiss);
    return () => {
      document.removeEventListener("pointerdown", outside, true);
      document.removeEventListener("contextmenu", outside, true);
      document.removeEventListener("scroll", anchorScrolled, true);
      window.removeEventListener("resize", dismiss);
      window.removeEventListener("blur", dismiss);
    };
  }, [open, dismiss]);

  const balance = account.kind === "starting" ? t("account.readying") : account.kind === "unavailable" ? t("account.unavailable") : account.kind !== "valid" ? t("action.signIn") : !connected ? t("account.offline") : refresh === "failed" ? t("account.unavailable")
    : billing ? balanceLabel(billing, t) : refresh === "loading" ? t("account.loading") : t("account.unavailable");
  const itemClass = "flex w-full items-center gap-2.5 rounded-[7px] px-3 py-2.5 text-left text-[13px] text-[var(--color-text-secondary)] hover:bg-[var(--wash-hover)] focus:bg-[var(--wash-hover)] focus:text-[var(--color-text-primary)] focus:outline-none";
  return <>
    <button ref={trigger} type="button" aria-label={t("account.menu")} aria-haspopup="menu" aria-expanded={open} aria-controls={open ? id : undefined}
      onClick={() => setOpen((value) => !value)}
      onKeyDown={(event) => { if (event.key === "ArrowUp" || event.key === "ArrowDown") { event.preventDefault(); setOpen(true); } }}
      className={`flex w-full min-w-0 items-center gap-2.5 rounded-[10px] px-2 py-2 text-left transition-colors hover:bg-[var(--wash-hover)] ${open ? "bg-[var(--wash-hover)]" : ""}`}>
      {/* A signed-in row says Settings, not the account's name: the sidebar stays anonymous on a shared screen. */}
      <span className={`flex h-7 w-7 shrink-0 items-center justify-center rounded-full text-[11px] font-semibold ${account.kind === "valid" ? "text-[var(--color-text-secondary)]" : account.kind === "starting" ? "bg-[var(--wash-chip)] text-[var(--color-text-secondary)]" : "bg-[var(--color-cherry)] text-on-accent"}`} aria-hidden="true">
        {account.kind === "valid" ? <Settings size={16} /> : account.kind === "starting" ? <LoaderCircle size={14} className="animate-spin motion-reduce:animate-none" /> : <LogIn size={13} strokeWidth={2.3} />}
      </span>
      <span className="flex min-w-0 flex-1 flex-col items-start leading-tight">
        <span className="max-w-full truncate text-[12.5px] text-[var(--color-text-primary)]">{account.kind === "valid" ? t("settings.title") : account.title}</span>
        {account.kind !== "valid" && account.detail ? <span className="max-w-full truncate text-[11px] text-[var(--color-text-tertiary)]">{account.detail}</span> : null}
      </span>
      <ChevronUp size={13} aria-hidden="true" className={`shrink-0 text-[var(--color-text-tertiary)] transition-transform motion-reduce:transition-none ${open ? "rotate-180" : ""}`} />
    </button>
    {open ? createPortal(<div ref={menu} id={id} role="menu" aria-label={t("account.actions")}
      className="account-menu-motion no-drag glass-panel-solid shadow-glass-pop fixed z-[100] max-h-[calc(100dvh-80px)] overflow-y-auto rounded-[12px] p-1.5"
      onKeyDown={(event) => {
        if (event.key === "Escape" || event.key === "Tab") { event.preventDefault(); event.stopPropagation(); restore(); }
        else if (["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key)) {
          event.preventDefault();
          const items = Array.from(menu.current!.querySelectorAll<HTMLButtonElement>('[role="menuitem"]'));
          const index = items.indexOf(document.activeElement as HTMLButtonElement);
          const next = event.key === "Home" ? 0 : event.key === "End" ? items.length - 1
            : (index + (event.key === "ArrowDown" ? 1 : -1) + items.length) % items.length;
          items[next]?.focus();
        }
      }}>
      <button type="button" role="menuitem" className={itemClass} onClick={() => { restore(); onOpenSettings(trigger.current!); }}><Settings size={15} aria-hidden="true" />{t("settings.title")}</button>
      <button type="button" role="menuitem" aria-disabled={account.kind === "starting" || undefined} className={`${itemClass} aria-disabled:opacity-50`} onClick={() => { if (account.kind === "starting") return; restore(); onOpenBalance(trigger.current!); }}>
        <WalletCards size={15} className="shrink-0" aria-hidden="true" /><span>{t("account.billing")}</span><span className="ml-auto text-[12px] tabular-nums text-[var(--color-text-tertiary)]">{balance}</span>
      </button>
      {onOpenProxy ? (
        <button type="button" role="menuitem" className={itemClass} onClick={() => { restore(); onOpenProxy(trigger.current!); }}>
          <Shield size={15} className="shrink-0" aria-hidden="true" /><span>{t("sidebar.proxy")}</span>
        </button>
      ) : null}
      {account.kind === "valid" || account.kind === "unavailable" ? <>
        {account.kind === "valid" && onOpenFeedback ? (
          <button type="button" role="menuitem" className={itemClass} onClick={() => { restore(); onOpenFeedback(trigger.current!); }}>
            <Flag size={15} className="shrink-0" aria-hidden="true" /><span>{t("feedback.menuItem")}</span>
          </button>
        ) : null}
        <div className="mx-2 my-1 h-px bg-[var(--color-border)]" />
        <button type="button" role="menuitem" className={itemClass} onClick={() => { restore(); onLogout(); }}><LogOut size={15} aria-hidden="true" />{t("account.logOut")}</button>
      </> : null}
      {account.kind === "signed-out" || account.kind === "expired" ? <>
        <div className="mx-2 my-1 h-px bg-[var(--color-border)]" />
        <button type="button" role="menuitem" className={itemClass} onClick={() => { restore(); onSignIn(); }}><LogIn size={15} aria-hidden="true" />{account.kind === "expired" ? t("action.signInAgain") : t("action.signIn")}</button>
      </> : null}
    </div>, document.body) : null}
  </>;
}
