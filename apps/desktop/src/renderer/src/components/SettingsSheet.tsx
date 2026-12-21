import { ArrowUpRight, LogIn, LogOut, RefreshCw, UserRound } from "lucide-react";
import { useEffect, useId, useState } from "react";
import type { AccountStatus } from "@axiom/axiom-acp-client";
import { useTheme } from "../lib/theme";
import { useInterfaceSize } from "../lib/interfaceSize";
import { isMac } from "../lib/window-chrome";
import { INTERFACE_SIZES } from "../../../shared/interface-size";
import { ChatLanguageSelect, useChatLocale } from "@axiom/chat-ui/ChatLocale";
import { desktopMessages } from "../lib/desktopMessages";
import { SettingsLayout } from "@axiom/chat-ui/SettingsLayout";
import { SettingsRow, ThemePicker } from "@axiom/chat-ui/SettingsRow";
import { SettingsPanel, type SettingsCategory } from "./SettingsPanel";
import { UsagePanel } from "./UsagePanel";
import { McpConnectionsPanel } from "./McpConnectionsPanel";
import { ApiKeysPanel } from "./ApiKeysPanel";
import { UpdatesPanel } from "./UpdatesPanel";
import type { DesktopUpdates } from "../useDesktopUpdates";
import { accountAvatar } from "../lib/accountAvatar";
import { FactoryResetPanel } from "./FactoryResetPanel";
import { ClearChatsPanel, type ClearChatsOptions } from "./ClearChatsPanel";
import { CustomInstructionsPanel, type CustomInstructionsOptions } from "./CustomInstructionsPanel";
import { accountPresentation } from "../signInFlow";

interface SettingsSheetProps {
  initialCategory?: SettingsCategory;
  updates?: DesktopUpdates;
  chats?: ClearChatsOptions;
  customInstructions?: CustomInstructionsOptions;
  onClose: () => void;
  connected: boolean;
  account: AccountStatus | null;
  runtimeInstanceId?: string | null;
  onRefreshAccount: () => void;
  onLogin: () => void;
  onLogout: () => void;
  onManageAccount: () => void;
}

export function SettingsSheet({
  initialCategory = "appearance",
  updates,
  chats,
  customInstructions,
  onClose,
  connected,
  account,
  runtimeInstanceId,
  onRefreshAccount,
  onLogin,
  onLogout,
  onManageAccount,
}: SettingsSheetProps) {
  const { locale, t } = useChatLocale();
  const copy = desktopMessages[locale];
  const [category, setCategory] = useState<SettingsCategory>(initialCategory);
  const id = useId();
  const theme = useTheme();
  const interfaceSize = useInterfaceSize();
  const signedIn = account?.state === "valid";
  const accountView = accountPresentation(connected, true, account, locale);
  const preparingAccount = accountView.kind === "starting";
  const avatar = accountAvatar(account?.account?.displayName);
  const accountLabel = signedIn
    ? (account.account?.displayName || account.account?.verifiedEmail || copy.connectedAccount)
    : accountView.title;
  const linkedMethods = account?.account?.linkedMethods?.map((method) => ({
    passkey: copy.passkey,
    google: "Google",
    password: copy.emailPassword,
    ethereum_wallet: copy.ethereumWallet,
  })[method]) ?? [];
  return (
    <SettingsLayout category={category} onCategory={setCategory} idPrefix={id} onClose={onClose}>
          <SettingsPanel category="appearance" active={category} idPrefix={id}>
            <SettingsRow title={t("theme.label")} description={copy.themeDescription} stacked>
              <ThemePicker value={theme.preference} onChange={theme.setPreference} />
            </SettingsRow>
            <div className="mt-3 flex flex-wrap items-center justify-between gap-4 rounded-[13px] border border-[var(--color-border)] bg-[var(--wash-row)] p-4 text-[13px]">
              <h3 className="font-medium text-[var(--color-text-primary)]">{t("language.label")}</h3>
              <ChatLanguageSelect className="rounded-md border border-[var(--color-border)] bg-[var(--surface-tile)] px-2.5 py-1.5 text-[var(--color-text-primary)]" />
            </div>
            {interfaceSize ? (
              <div className="mt-3 flex flex-wrap items-center justify-between gap-4 rounded-[13px] border border-[var(--color-border)] bg-[var(--wash-row)] p-4 text-[13px]">
                <div>
                  <h3 className="font-medium text-[var(--color-text-primary)]">{copy.interfaceSize}</h3>
                  <p className="mt-1 text-[12px] text-[var(--color-text-tertiary)]">{copy.interfaceSizeDescription.replaceAll("{modifier}", isMac ? "⌘" : "Ctrl")}</p>
                </div>
                <div
                  className="flex gap-1 rounded-[8px] bg-[var(--surface-track)] p-0.5"
                  role="radiogroup"
                  aria-label={copy.interfaceSize}
                  onKeyDown={(event) => {
                    const current = INTERFACE_SIZES.indexOf(interfaceSize.size);
                    const step = event.key === "ArrowRight" || event.key === "ArrowDown" ? 1
                      : event.key === "ArrowLeft" || event.key === "ArrowUp" ? -1 : 0;
                    const target = event.key === "Home" ? 0
                      : event.key === "End" ? INTERFACE_SIZES.length - 1
                      : step ? (current + step + INTERFACE_SIZES.length) % INTERFACE_SIZES.length : -1;
                    const next = target < 0 ? undefined : INTERFACE_SIZES[target];
                    if (!next) return;
                    event.preventDefault();
                    interfaceSize.setSize(next);
                    (event.currentTarget.children[target] as HTMLElement | undefined)?.focus();
                  }}
                >
                  {INTERFACE_SIZES.map((size) => (
                    <button
                      key={size}
                      type="button"
                      role="radio"
                      aria-checked={interfaceSize.size === size}
                      aria-label={size === interfaceSize.defaultSize ? copy.defaultSize.replace("{size}", String(size)) : `${size}%`}
                      tabIndex={interfaceSize.size === size ? 0 : -1}
                      onClick={() => interfaceSize.setSize(size)}
                      className={[
                        "rounded-[6px] px-2.5 py-1 text-[12.5px] tabular-nums transition-colors",
                        interfaceSize.size === size
                          ? "bg-[var(--surface-tile)] text-[var(--color-text-primary)] shadow-glass-tile"
                          : "text-[var(--color-text-secondary)] hover:text-[var(--color-text-primary)]",
                      ].join(" ")}
                    >
                      {size}%
                    </button>
                  ))}
                </div>
              </div>
            ) : null}
          </SettingsPanel>

          <SettingsPanel category="account" active={category} idPrefix={id}>
            <div className="max-w-[560px]">
              <div className="overflow-hidden rounded-[13px] border border-[var(--color-border)] bg-[var(--wash-row)]">
                <div className="flex items-start gap-3.5 p-4">
                  {signedIn ? (
                    <span className="flex h-11 w-11 shrink-0 items-center justify-center rounded-full text-[14px] font-medium"
                      style={{background: avatar.background, color: avatar.color}} aria-hidden="true">{avatar.initials}</span>
                  ) : (
                    <span className="flex h-11 w-11 shrink-0 items-center justify-center rounded-full bg-[var(--wash-chip)] text-[var(--color-text-tertiary)]" aria-hidden="true">
                      <UserRound size={18} />
                    </span>
                  )}
                  <div className="min-w-0 flex-1">
                    <div className="break-words text-[15px] font-medium leading-5 tracking-[-0.01em] text-[var(--color-text-primary)]">{connected ? accountLabel : copy.disconnected}</div>
                    {signedIn && account?.account?.displayName && account.account.verifiedEmail ? <p className="mt-0.5 break-all text-[12.5px] leading-[18px] text-[var(--color-text-secondary)]">{account.account.verifiedEmail}</p> : null}
                    <div className="mt-1.5 flex items-start gap-1.5 text-[12px] leading-[18px] text-[var(--color-text-tertiary)]">
                      {signedIn || account?.state === "expired" || accountView.kind === "unavailable" ? (
                        <span className={`mt-[6px] h-1.5 w-1.5 shrink-0 rounded-full ${signedIn ? "bg-[var(--color-success)]" : "bg-[var(--color-warning)]"}`} aria-hidden="true" />
                      ) : null}
                      <span className="min-w-0 break-words">{signedIn ? copy.signedIn : accountView.detail}</span>
                    </div>
                  </div>
                  <button
                    type="button"
                    onClick={onRefreshAccount}
                    disabled={!connected || preparingAccount}
                    className="-mr-1 -mt-1 shrink-0 rounded-md p-1.5 text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-surface-hover)] hover:text-[var(--color-text-primary)] disabled:opacity-35"
                    aria-label={copy.refreshAccount}
                  >
                    <RefreshCw size={14} />
                  </button>
                </div>
                {signedIn && linkedMethods.length > 0 ? (
                  <div className="flex flex-wrap items-baseline justify-between gap-x-4 gap-y-1 border-t border-[var(--color-border)] px-4 py-3 text-[12px] leading-[18px]">
                    <span className="text-[var(--color-text-tertiary)]">{copy.signInMethods}</span>
                    <span className="text-[var(--color-text-secondary)]">{linkedMethods.join(", ")}</span>
                  </div>
                ) : null}
                <div className="flex flex-wrap items-center gap-2 border-t border-[var(--color-border)] px-4 py-3">
                  {signedIn ? (
                    <>
                      <button
                        type="button"
                        onClick={onManageAccount}
                        className="flex items-center gap-1.5 rounded-md border border-[var(--color-border-strong)] bg-[var(--surface-button-secondary)] px-3 py-1.5 text-[12.5px] font-medium text-[var(--color-text-primary)] transition-[background-color,border-color,transform] duration-150 hover:border-[var(--color-border-accent)] hover:bg-[var(--surface-button-secondary-hover)] active:scale-[0.97]"
                      >
                        {copy.manageAccount}
                        <ArrowUpRight size={13} />
                      </button>
                      <button
                        type="button"
                        disabled={!connected || preparingAccount}
                        onClick={onLogout}
                        className="ml-auto flex items-center gap-1.5 rounded-md px-2.5 py-1.5 text-[12.5px] text-[var(--color-text-secondary)] transition-colors duration-150 enabled:hover:bg-[var(--wash-hover)] enabled:hover:text-[var(--color-text-primary)] disabled:opacity-50"
                      >
                        <LogOut size={13} />
                        {t("action.signOut")}
                      </button>
                    </>
                  ) : accountView.kind === "unavailable" ? (
                    <button
                      type="button"
                      disabled={!connected || preparingAccount}
                      onClick={onLogout}
                      className="flex items-center gap-1.5 rounded-md bg-[var(--color-cherry)] px-3 py-1.5 text-[12.5px] font-medium text-on-accent shadow-[0_1px_3px_var(--shade-button)] transition-[background-color,transform] duration-150 enabled:hover:bg-[var(--color-cherry-bright)] enabled:active:scale-[0.97] disabled:opacity-50"
                    >
                      <LogOut size={13} />
                      {t("action.signOut")}
                    </button>
                  ) : (
                    <button
                      type="button"
                      disabled={!connected || preparingAccount}
                      onClick={onLogin}
                      className="flex items-center gap-1.5 rounded-md bg-[var(--color-cherry)] px-3 py-1.5 text-[12.5px] font-medium text-on-accent shadow-[0_1px_3px_var(--shade-button)] transition-[background-color,transform] duration-150 enabled:hover:bg-[var(--color-cherry-bright)] enabled:active:scale-[0.97] disabled:opacity-50"
                    >
                      <LogIn size={13} />
                      {preparingAccount ? t("account.readying") : account?.state === "expired" ? t("action.signInAgain") : t("action.signIn")}
                    </button>
                  )}
                </div>
              </div>
              <p className="mt-3 text-[12px] leading-5 text-[var(--color-text-tertiary)]">{copy.accountShared}</p>
            </div>
          </SettingsPanel>

          <SettingsPanel category="chats" active={category} idPrefix={id}>
            {category === "chats" ? <div className="max-w-[560px]">
              {customInstructions ? (
                <div className="mb-8 border-b border-[var(--color-border)] pb-6">
                  <CustomInstructionsPanel
                    key={`${runtimeInstanceId}:${account?.account?.id ?? ""}`}
                    {...customInstructions}
                  />
                </div>
              ) : null}
              <ImageRoutingSetting />
              <ClearChatsPanel {...chats ?? { count: 0, onClear: async () => 0, unavailableReason: "Chats are unavailable." }} />
              <FactoryResetPanel />
            </div> : null}
          </SettingsPanel>

          <SettingsPanel category="usage" active={category} idPrefix={id}>
            {category === "usage" ? <UsagePanel
              key={`${runtimeInstanceId}:${connected}:${account?.state}:${account?.account?.id}`}
              accountId={signedIn ? account?.account?.id ?? null : null}
              connected={connected}
              onLogin={onLogin}
              accountUnavailable={accountView.kind === "unavailable"}
              onLogout={onLogout}
            /> : null}
          </SettingsPanel>
          <SettingsPanel category="mcp" active={category} idPrefix={id}>
            {category === "mcp" ? (
              connected && signedIn ? (
                <McpConnectionsPanel key={`${runtimeInstanceId}:${account.account?.id}`} />
              ) : (
                <div className="rounded-[13px] border border-[var(--color-border)] bg-[var(--wash-row)] p-5 text-[13px] text-[var(--color-text-secondary)]">
                  <p>{accountView.kind === "unavailable"
                    ? "Your saved sign-in couldn’t be verified. Sign out to sign in again and manage MCP connections."
                    : "Sign in and connect to manage MCP connections."}</p>
                  {accountView.kind === "unavailable" ? (
                    <button
                      type="button"
                      disabled={!connected || preparingAccount}
                      onClick={onLogout}
                      className="mt-4 inline-flex items-center gap-1.5 rounded-md bg-[var(--color-cherry)] px-3 py-1.5 text-[12.5px] font-medium text-on-accent shadow-[0_1px_3px_var(--shade-button)] transition-[background-color,transform] duration-150 enabled:hover:bg-[var(--color-cherry-bright)] enabled:active:scale-[0.97] disabled:opacity-50"
                    >
                      <LogOut size={13} />
                      {t("action.signOut")}
                    </button>
                  ) : (
                    <button
                      type="button"
                      disabled={!connected || preparingAccount}
                      onClick={onLogin}
                      className="mt-4 inline-flex items-center gap-1.5 rounded-md bg-[var(--color-cherry)] px-3 py-1.5 text-[12.5px] font-medium text-on-accent shadow-[0_1px_3px_var(--shade-button)] transition-[background-color,transform] duration-150 enabled:hover:bg-[var(--color-cherry-bright)] enabled:active:scale-[0.97] disabled:opacity-50"
                    >
                      <LogIn size={13} />
                      {preparingAccount ? t("account.readying") : account?.state === "expired" ? t("action.signInAgain") : t("action.signIn")}
                    </button>
                  )}
                </div>
              )
            ) : null}
          </SettingsPanel>
          <SettingsPanel category="api-keys" active={category} idPrefix={id}>
            {category === "api-keys" && (connected && signedIn && account.account ? <ApiKeysPanel
              key={`${runtimeInstanceId}:${account.account.id}`} accountId={account.account.id} onLogin={onLogin}
            /> : <div className="text-[13px] text-[var(--color-text-secondary)]">
              <p>{accountView.kind === "unavailable"
                ? "Your saved sign-in couldn’t be verified. Sign out to sign in again and manage API keys."
                : "Sign in to manage API keys."}</p>
              {accountView.kind === "unavailable"
                ? <button type="button" disabled={!connected} onClick={onLogout} className="mt-4 inline-flex items-center gap-1.5 rounded-lg border border-[var(--color-border)] px-3 py-2 disabled:opacity-50"><LogOut size={13} />{t("action.signOut")}</button>
                : <button type="button" disabled={!connected} onClick={onLogin} className="mt-4 rounded-lg border border-[var(--color-border)] px-3 py-2 disabled:opacity-50">{t("action.signIn")}</button>}
            </div>)}
          </SettingsPanel>
          <SettingsPanel category="updates" active={category} idPrefix={id}>
            <UpdatesPanel updates={updates} />
          </SettingsPanel>
    </SettingsLayout>
  );
}

function ImageRoutingSetting() {
  const { locale } = useChatLocale();
  const ja = locale === "ja";
  const api = window.axiomDesktop?.agent;
  const [strict, setStrict] = useState<boolean | null>(null);
  const [error, setError] = useState(false);
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    let active = true;
    void api?.imageRouting?.().then(value => { if (active) setStrict(value); }, () => { if (active) setError(true); });
    return () => { active = false; };
  }, [api]);
  if (!api?.setImageRouting || !api.imageRouting) return null;
  return <div className="mb-5 text-[13px]">
    <label className="flex items-center gap-2 font-medium">
      <input type="checkbox" disabled={strict === null || busy} checked={strict === true} onChange={event => {
        const next = event.target.checked;
        setBusy(true); setError(false);
        void api.setImageRouting!(next).then(() => setStrict(next), () => setError(true)).finally(() => setBusy(false));
      }} />
      {ja ? "画像生成に Chutes を使用しない" : "Skip Chutes for image generation"}
    </label>
    <p className="mt-1 text-[12px] text-[var(--color-text-secondary)]">{ja
      ? "変更後は AstreaAI を再起動してください。オフの場合、混雑時に Chutes を使うことがあります。ハードウェアと暗号鍵を検証し、推論ソフトウェアとモデルの重みは Chutes が管理します。"
      : "Restart AstreaAI after changing this setting. When off, images may route to Chutes during high demand. Hardware and encryption keys are verified. Chutes manages the serving software and model weights."}</p>
    {error && <p role="alert">{ja ? "画像設定を読み書きできません。" : "Could not read or save image routing settings."}</p>}
  </div>;
}
