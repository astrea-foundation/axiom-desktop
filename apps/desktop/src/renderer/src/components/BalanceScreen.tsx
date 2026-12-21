import { LogIn, LogOut, RefreshCw } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import type { AccountStatus, BillingStatus } from "@axiom/axiom-acp-client";
import { desktopErrorMessage } from "../signInFlow";
import { usdFromMicrousd } from "../lib/currency";
import { usageFreshness } from "../usageSpend";
import { FundingPanel } from "./FundingPanel";
import { AccountScreen } from "./AccountScreen";
import { GiftCodePanel } from "./GiftCodePanel";
import { CreditBillingPanel } from "./CreditBillingPanel";

interface BalanceScreenProps {
  topUpFirst?: boolean;
  onClose: () => void;
  connected: boolean;
  account: AccountStatus | null;
  billing: BillingStatus | null;
  onRefreshBilling: () => Promise<void>;
  onLogin: () => void;
  onLogout?: () => void;
}

export function BalanceScreen({ topUpFirst, onClose, connected, account, billing, onRefreshBilling, onLogin, onLogout }: BalanceScreenProps) {
  const [billingBusy, setBillingBusy] = useState(false);
  const [billingError, setBillingError] = useState<string | null>(null);
  const [creditsActive, setCreditsActive] = useState(false);
  const generation = useRef(0);
  const content = useRef<HTMLElement>(null);
  const signedIn = account?.state === "valid";
  const shouldPoll = !billing || !!billing.paymentAccount;
  const pollEnabled = useRef(shouldPoll);
  pollEnabled.current = shouldPoll;
  useEffect(() => { content.current?.focus({ preventScroll: true }); }, []);
  useEffect(() => {
    generation.current++;
    setBillingError(null);
    setBillingBusy(false);
    setCreditsActive(false);
    return () => { generation.current++; };
  }, [account?.account?.id, account?.state, connected]);

  useEffect(() => {
    if (!signedIn || !connected) return;
    let stopped = false;
    let failures = 0;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const poll = async () => {
      setBillingBusy(true);
      try {
        await onRefreshBilling();
        if (!stopped) { failures = 0; setBillingError(null); setLoadedAt(Date.now()); setNow(Date.now()); }
      } catch (error) {
        if (!stopped) {
          failures++;
          // A balance read can fail before any deposit request exists. Keep
          // its actual error visible rather than blaming deposit processing.
          setBillingError(desktopErrorMessage(error, "Could not load your balance."));
        }
      } finally {
        if (!stopped) {
          setBillingBusy(false);
          // Successful deposit monitoring stays responsive; outages back off
          // to one request per minute. Never loop immediately on a rejection.
          if (pollEnabled.current) timer = setTimeout(() => {
            if (pollEnabled.current) void poll();
          }, Math.min(60_000, 5_000 * 2 ** Math.min(failures, 4)));
        }
      }
    };
    void poll();
    return () => { stopped = true; if (timer) clearTimeout(timer); };
  }, [signedIn, connected, account?.account?.id, shouldPoll, onRefreshBilling]);

  // Any successful read counts, as does a balance pushed by a finished reply.
  const [loadedAt, setLoadedAt] = useState<number | null>(null);
  const [now, setNow] = useState(Date.now);
  useEffect(() => { if (billing) { setLoadedAt(Date.now()); setNow(Date.now()); } }, [billing?.revision, billing?.ledgerSequence, !billing]);
  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), 30_000);
    return () => clearInterval(timer);
  }, []);
  const reservedMicrousd = billing && !billing.paymentReviewRequired && billing.postedMicrousd > billing.availableMicrousd
    ? billing.postedMicrousd - Math.max(0, billing.availableMicrousd) : 0;

  const refreshBilling = async () => {
    // A late manual request cannot replace another account's error or clear
    // its in-flight indicator after an account/connection change or unmount.
    const current = generation.current;
    setBillingBusy(true);
    setBillingError(null);
    try {
      await onRefreshBilling();
      if (current === generation.current) { setLoadedAt(Date.now()); setNow(Date.now()); }
    } catch (error) {
      if (current === generation.current) setBillingError(desktopErrorMessage(error, "Could not load your balance."));
    } finally {
      if (current === generation.current) setBillingBusy(false);
    }
  };

  return (
    <AccountScreen title="Billing" onClose={onClose}>
      <section ref={content} tabIndex={-1} aria-label="Balance and payments" className="shadow-glass-card min-h-0 flex-1 overflow-y-auto overscroll-contain rounded-[22px] bg-[var(--surface-card)] p-5 outline-none sm:p-8">
          {signedIn ? (
            <div>
              <div className={creditsActive ? "mb-5" : undefined}>
              <h2 className="mb-1 text-[13px] font-medium text-[var(--color-text-secondary)]">Balance</h2>
              <div className="flex items-start justify-between gap-3">
                <div>
                  <div className="text-[32px] font-semibold tracking-[-0.03em] text-[var(--color-text-primary)]">
                    {billing ? usdFromMicrousd(billing.availableMicrousd, 2) : "Loading…"}
                  </div>
                  {!billing ? <div role="status" className="mt-0.5 text-[12px] text-[var(--color-text-tertiary)]">{!connected ? "Connect to load your balance." : billingError ? "Balance unavailable" : "Loading balance…"}</div> : null}
                  {billing && billing.postedMicrousd < 0 ? <p role="status" className="mt-2 text-[12px] text-[var(--color-text-secondary)]">Top up to send another message.</p> : null}
                </div>
                <div className="flex shrink-0 items-center gap-2">
                  {billing && loadedAt !== null ? <span className="text-[11px] text-[var(--color-text-tertiary)]">{usageFreshness(loadedAt, now)}</span> : null}
                  <button
                    type="button"
                    onClick={() => void refreshBilling()}
                    disabled={!connected || billingBusy}
                    className="rounded-md p-1.5 text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-surface-hover)] hover:text-[var(--color-text-primary)] disabled:opacity-35"
                    aria-label="Refresh balance"
                  >
                    <RefreshCw size={14} className={billingBusy ? "animate-spin" : ""} />
                  </button>
                </div>
              </div>

              {/* Trial and added credit are dollars; only a plan's weekly allowance is counted in credits. */}
              {billing ? (
                <div role="group" aria-label="Balance breakdown" className="mt-3 space-y-2 rounded-[10px] bg-[var(--wash-row)] p-3 text-[12px] text-[var(--color-text-secondary)]">
                  <div className="flex justify-between gap-3"><span>Free trial credit</span><span className="tabular-nums">{usdFromMicrousd(billing.trialMicrousd, 2)}</span></div>
                  <div className="flex justify-between gap-3"><span>Added credit</span><span className="tabular-nums">{usdFromMicrousd(billing.paidMicrousd, 2)}</span></div>
                  {reservedMicrousd > 0 ? <div className="flex justify-between gap-3"><span>Reserved for requests in progress</span><span className="tabular-nums">{usdFromMicrousd(reservedMicrousd, 2)}</span></div> : null}
                  <p className="text-[var(--color-text-tertiary)]">{creditsActive ? "Weekly credits are used first, then free trial credit, then added credit." : "Free trial credit is used first."}</p>
                </div>
              ) : null}
              {billing?.paymentReviewRequired && !creditsActive ? <p role="alert" className="mt-4 text-[12px] text-[var(--color-warning-strong)]">Spending is paused while a deposit is reviewed. Your trial credit is unchanged.</p> : null}
              </div>
              {account?.account?.id ? <CreditBillingPanel topUpFirst={topUpFirst} key={`billing:${account.account.id}`} accountId={account.account.id} connected={connected} onSummary={setCreditsActive} onRefreshBilling={onRefreshBilling} dollarBalanceShown={!!billing}
                cryptoContent={<FundingPanel key={`funding:${account.account.id}`} accountId={account.account.id} payment={billing ? billing.paymentAccount ?? null : undefined} connected={connected} quote={billing?.zecUsdQuote} onRefreshBilling={onRefreshBilling} collapseDirect={typeof window !== "undefined" && !!window.axiomDesktop?.agent.creditBilling} />} /> : null}

              {account?.account?.id ? <GiftCodePanel key={`gift:${account.account.id}`} accountId={account.account.id} connected={connected} /> : null}

              {billingError ? (
                <p role="alert" className="mt-3 text-[12px] text-[var(--color-danger-strong)]">{billingError}</p>
              ) : null}
            </div>
          ) : (
            <div className="rounded-[13px] border border-[var(--color-border)] bg-[var(--wash-row)] p-5">
              <p className="text-[13px] leading-5 text-[var(--color-text-secondary)]">
                {account?.state === "unavailable" && onLogout
                  ? "Your saved sign-in couldn’t be verified. Sign out to sign in again and view your balance."
                  : "Sign in to view your balance and payment options."}
              </p>
              {account?.state === "unavailable" && onLogout
                ? <button type="button" disabled={!connected} onClick={onLogout} className="ax-pill ax-pill-button mt-4 disabled:opacity-40"><LogOut size={13} />Sign out</button>
                : <button type="button" disabled={!connected} onClick={onLogin} className="ax-pill ax-pill-button mt-4 disabled:opacity-40"><LogIn size={13} />Sign in</button>}
            </div>
          )}

      </section>
    </AccountScreen>
  );
}
