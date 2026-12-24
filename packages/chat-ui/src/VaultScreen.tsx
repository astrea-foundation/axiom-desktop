/** @jsxRuntime automatic */
import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { useChatLocale } from './ChatLocale';
import { ArrowRight, X, Check, Circle, Copy, Download, Eye, EyeOff, HatGlasses, LockKeyhole, ShieldCheck } from 'lucide-react';

export function vaultRecoveryCode(error: unknown) {
  if (!error || typeof error !== 'object' || !('code' in error)) return null;
  return error.code === 'session_expired' || error.code === 'unsynced_data' ? error.code : null;
}

type Mode = 'setup' | 'unlock' | 'recover' | 'change-password' | 'reset';
export interface VaultScreenProps {
  initialMode: 'setup' | 'unlock' | 'change-password';
  /** First-use setup can overlay an active tab. Dismissal must not discard its conversation. */
  setupFor?: 'chat' | 'history';
  onCancel?(): void;
  accountLabel: string;
  onUnlock(password: string): Promise<void>;
  /** Only offered on the unlock step. No password or recovery input is passed to the host. */
  onContinueTemporary?(): Promise<void>;
  onRecover(code: string): Promise<void>;
  onPrepare(password: string): Promise<string>;
  onCommit(): Promise<void>;
  onReset(): Promise<void>;
  onCancelPreparation(): void;
  onSignOut(): void;
  onSignIn?(): void;
  onDownloadUnsynced?(): Promise<void>;
  onUseSynced?(): Promise<void>;
}
const DELETE_PHRASE = 'DELETE ALL CHATS';
const inputClass = 'w-full rounded-[10px] border border-[var(--color-border)] bg-[var(--wash-row)] px-3 py-2.5 text-[14px] outline-none focus:border-[var(--color-border-accent)]';
const buttonClass = 'rounded-[10px] bg-[var(--color-cherry)] px-4 py-2.5 text-[13px] font-medium text-on-accent hover:bg-[var(--color-cherry-bright)] disabled:opacity-40';
const EASE = 'cubic-bezier(.2,.8,.2,1)';
const reducedMotion = () => typeof matchMedia === 'function' && matchMedia('(prefers-reduced-motion: reduce)').matches;

/** Secrets stay in transient form state; success, cancellation and navigation clear them. */
export function VaultScreen(props: VaultScreenProps) {
  const { t } = useChatLocale();
  const [mode, setMode] = useState<Mode>(props.initialMode);
  const [password, setPassword] = useState(''), [confirmation, setConfirmation] = useState('');
  const [recovery, setRecovery] = useState(''), [code, setCode] = useState('');
  const [acknowledged, setAcknowledged] = useState(false), [saved, setSaved] = useState(false);
  const [pending, setPending] = useState<'vault' | 'temporary' | null>(null), [failure, setFailure] = useState<unknown>(null);
  const busy = pending !== null;
  const { onContinueTemporary } = props;
  const recoveryCode = vaultRecoveryCode(failure);
  const error = recoveryCode === 'session_expired' ? t('vault.sessionExpired')
    : recoveryCode === 'unsynced_data' ? t('vault.unsyncedData')
    : failure instanceof Error ? failure.message : failure ? t('vault.continueFailed') : '';
  const setError = (message: string) => setFailure(message ? new Error(message) : null);
  const [remaining, setRemaining] = useState(5), [phrase, setPhrase] = useState('');
  const [backupSaved, setBackupSaved] = useState(false), [discardConfirmed, setDiscardConfirmed] = useState(false);
  const [accessedCode, setAccessedCode] = useState(false);
  const [showPassword, setShowPassword] = useState(false);
  const [capsLock, setCapsLock] = useState(false), [recovered, setRecovered] = useState(false);
  const [copied, setCopied] = useState(false), [downloaded, setDownloaded] = useState(false);
  const passwordInput = useRef<HTMLInputElement>(null), recoveryInput = useRef<HTMLTextAreaElement>(null);
  const operation = useRef(false);
  const lifetime = useRef(0);
  useEffect(() => () => { lifetime.current++; }, []);
  // One card that morphs between steps instead of swapping abruptly.
  const card = useRef<HTMLElement>(null), body = useRef<HTMLDivElement>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  const cardHeight = useRef(0), morphing = useRef(false), firstView = useRef(true);
  const view = code ? 'code' : mode;
  useLayoutEffect(() => {
    if (!reducedMotion()) card.current?.animate([{ opacity: 0, transform: 'translateY(12px) scale(.985)' }, { opacity: 1, transform: 'none' }], { duration: 460, easing: EASE });
    const element = card.current;
    if (!element || typeof ResizeObserver !== 'function') return;
    cardHeight.current = element.offsetHeight;
    const observer = new ResizeObserver(() => { if (!morphing.current) cardHeight.current = element.offsetHeight; });
    observer.observe(element);
    return () => observer.disconnect();
  }, []);
  useLayoutEffect(() => {
    if (firstView.current) { firstView.current = false; return; }
    const element = card.current;
    if (!element) return;
    const from = cardHeight.current, to = element.offsetHeight;
    cardHeight.current = to;
    if (reducedMotion()) return;
    body.current?.animate([{ opacity: 0, transform: 'translateY(8px)' }, { opacity: 1, transform: 'none' }], { duration: 320, delay: 60, easing: EASE, fill: 'backwards' });
    if (!from || Math.abs(from - to) < 2) return;
    morphing.current = true; element.style.overflow = 'hidden';
    const morph = element.animate([{ height: `${from}px` }, { height: `${to}px` }], { duration: 340, easing: EASE });
    const settle = () => { morphing.current = false; element.style.overflow = ''; cardHeight.current = element.offsetHeight; };
    morph.onfinish = settle; morph.oncancel = settle;
  }, [view]);
  const perform = async (action: () => Promise<void>, clearError = true) => {
    if (operation.current) return;
    operation.current = true;
    const scope = lifetime.current;
    if (clearError) setError('');
    setPending(action === onContinueTemporary ? 'temporary' : 'vault');
    try { await action(); }
    catch (failure) { if (scope === lifetime.current) setFailure(() => failure ?? new Error(t('vault.continueFailed'))); }
    finally { if (scope === lifetime.current) { operation.current = false; setPending(null); } }
  };
  useEffect(() => {
    if (code) heading.current?.focus();
  }, [code]);
  useEffect(() => {
    if (!busy && !code) (mode === 'recover' ? recoveryInput : passwordInput).current?.focus();
  }, [mode, code, busy]);
  useEffect(() => {
    if (!copied) return;
    const timer = setTimeout(() => setCopied(false), 3000);
    return () => clearTimeout(timer);
  }, [copied]);
  useEffect(() => {
    if (mode !== 'reset') return;
    let left = 5000, last = performance.now();
    setRemaining(5);
    const timer = setInterval(() => {
      const now = performance.now();
      if (!document.hidden) left = Math.max(0, left - Math.min(now - last, 1000));
      last = now; setRemaining(Math.ceil(left / 1000));
      if (left === 0) clearInterval(timer);
    }, 250);
    return () => clearInterval(timer);
  }, [mode]);
  const cancel = () => {
    lifetime.current++; props.onCancelPreparation();
    setPassword(''); setConfirmation(''); setRecovery(''); setCode(''); setPhrase('');
    operation.current = false;
    setAcknowledged(false); setSaved(false); setAccessedCode(false); setBackupSaved(false); setDiscardConfirmed(false); setRemaining(5); setPending(null); setError(''); setMode(props.initialMode);
    setShowPassword(false); setCapsLock(false); setRecovered(false); setCopied(false); setDownloaded(false);
    if (props.initialMode === 'change-password') props.onCancel?.();
  };
  const newPassword = mode === 'setup' || mode === 'change-password';
  const setup = mode === 'setup';
  const title = code ? t('vault.saveCode') : setup ? t('vault.setupTitle')
    : mode === 'unlock' ? t('vault.unlockTitle') : mode === 'recover' ? t('vault.recoverTitle')
    : mode === 'change-password' ? t('vault.changeTitle') : t('vault.resetTitle');
  const description = code ? t('vault.codeHelp') : mode === 'setup' ? t('vault.setupDescription')
    : mode === 'unlock' ? t('vault.unlockDescription')
    : mode === 'recover' ? t('vault.recoverDescription')
    : mode === 'change-password' ? recovered ? t('vault.recoveredDescription') : t('vault.changeDescription') : '';
  const meetsLength = password.length >= 12;
  const passwordsMatch = password.length > 0 && password === confirmation;
  const sessionExpired = recoveryCode === 'session_expired';
  const download = () => {
    const url = URL.createObjectURL(new Blob([code + '\n'], { type: 'text/plain;charset=utf-8' }));
    const link = document.createElement('a'); link.href = url; link.download = 'astrea-recovery-code.txt'; link.click();
    setDownloaded(true); setAccessedCode(true);
    setTimeout(() => URL.revokeObjectURL(url), 1000);
  };
  // pt-16 keeps the card clear of the host's overlaid page header on phones.
  return <div className={'flex h-full min-h-0 flex-col overflow-y-auto ' + (props.setupFor ? 'p-3 sm:p-5' : 'px-5 pb-8 pt-16')}>
    <section ref={card} className="glass-panel-solid shadow-glass-card m-auto w-full max-w-[440px] shrink-0 rounded-[22px] border border-[var(--color-border)] p-5 sm:p-8" aria-labelledby="vault-title" aria-busy={busy}>
      <div ref={body}>
      <div className="mb-4 flex items-center gap-3">
        <LockKeyhole size={22} className="text-[var(--color-cherry)]" aria-hidden="true" />
        {newPassword && <p className="text-[12px] text-[var(--color-text-secondary)]">{t(code ? 'vault.codeStep' : 'vault.passwordStep')}</p>}
        {props.setupFor && <button type="button" disabled={busy} aria-label={t('vault.backToChat')}
          className="ml-auto -my-2 -mr-2 grid size-10 place-items-center rounded-lg text-[var(--color-text-secondary)] hover:bg-[var(--wash-hover)]"
          onClick={() => { cancel(); props.onCancel?.(); }}><X size={18} aria-hidden="true" /></button>}
      </div>
      <h1 id="vault-title" tabIndex={-1} ref={heading} className="outline-none text-[30px] font-normal leading-[1.05] tracking-[-0.03em]" style={{ fontFamily: 'var(--font-display)' }}>{title}</h1>
      {description && <p className="mt-3 text-[14px] leading-[1.52] text-[var(--color-text-secondary)]">{description}{(setup || mode === 'unlock') && !code && <> <strong className="font-semibold text-[var(--color-text-primary)]">{t('vault.privacy')}</strong></>}</p>}
      {code ? <div className="mt-5 space-y-4">
        {mode !== 'setup' && <p className="text-[12px] leading-5 text-[var(--color-text-secondary)]">{t('vault.codeReplacement')}</p>}
        <div className="grid grid-cols-2 gap-2">
          <button type="button" aria-label={t('vault.copyCode')} disabled={busy}
            className={inputClass + ' flex min-h-11 items-center justify-center gap-2 !px-1 !text-[13px] font-medium hover:bg-[var(--wash-hover)]'}
            onClick={() => void perform(async () => {
              try { await navigator.clipboard.writeText(code); setCopied(true); setAccessedCode(true); }
              catch { throw new Error(t('vault.copyError')); }
            })}>
            {copied ? <Check size={16} aria-hidden="true" /> : <Copy size={16} aria-hidden="true" />}
            <span role="status">{t(copied ? 'vault.copied' : 'vault.copyShort')}</span>
          </button>
          <button type="button" aria-label={t('vault.downloadCode')} disabled={busy}
            className={inputClass + ' flex min-h-11 items-center justify-center gap-2 !px-1 !text-[13px] font-medium hover:bg-[var(--wash-hover)]'}
            onClick={download}><Download size={16} aria-hidden="true" />{t('vault.downloadShort')}</button>
        </div>
        {downloaded && <p role="status" className="text-[12px] text-[var(--color-text-secondary)]">{t('vault.downloadStarted')}</p>}
        <details className="text-[13px] text-[var(--color-text-secondary)]" onToggle={event => { if (event.currentTarget.open) setAccessedCode(true); }}>
          <summary className="cursor-pointer py-1">{t('vault.showCode')}</summary>
          <textarea aria-label={t('vault.yourCode')} readOnly spellCheck={false} value={code} onFocus={event => event.currentTarget.select()} className={inputClass + ' mt-2 min-h-24 resize-y font-mono !text-[12px]'} />
        </details>
        {setup
          ? <p className="border-t border-[var(--color-border)] pt-4 text-[13px] leading-5 text-[var(--color-text-secondary)]">{t('vault.keepSafe')} {t(props.setupFor === 'chat' ? 'vault.syncThis' : 'vault.syncNew')}</p>
          : <label className="flex items-start gap-2 text-[13px]"><input type="checkbox" disabled={busy} checked={saved} onChange={event => setSaved(event.target.checked)} className="mt-1" />{t('vault.codeSaved')}</label>}
        <button type="button" disabled={busy || (setup ? !accessedCode : !saved)} className={buttonClass + ' flex min-h-11 w-full items-center justify-center gap-2'} onClick={() => void perform(props.onCommit)}>
          {busy ? t('action.saving') : setup ? <>{t('vault.confirmCode')}<ArrowRight size={16} aria-hidden="true" /></> : t('vault.saveNewPassword')}
        </button>
      </div> : mode === 'reset' ? <div className="mt-5 space-y-4">
        <p className="text-[13px] leading-6 text-[var(--color-text-secondary)]">{t('vault.deleteWarning')}</p>
        <p role="timer" aria-live="polite" className="text-[12px] leading-5 text-[var(--color-text-secondary)]">{remaining > 0 ? t('vault.confirmIn', { seconds: remaining }) : t('vault.confirmReady')}</p>
        <label className="block text-[12px]">{t('vault.typePhrase', { phrase: DELETE_PHRASE })}<input aria-label={t('vault.confirmDeletion')} disabled={busy} autoComplete="off" value={phrase} onChange={event => setPhrase(event.target.value)} onKeyDown={event => { if (event.key === 'Enter') event.preventDefault(); }} className={inputClass + ' mt-2'} /></label>
        <label className="flex items-start gap-2 text-[13px]"><input type="checkbox" disabled={busy} checked={acknowledged} onChange={event => setAcknowledged(event.target.checked)} className="mt-1" />{t('vault.understandDeletion')}</label>
        <button type="button" disabled={remaining !== 0 || phrase !== DELETE_PHRASE || !acknowledged || busy} className={buttonClass + ' w-full !bg-[var(--color-danger-strong)] !text-white'} onClick={() => void perform(props.onReset)}>{busy ? t('vault.deleting') : remaining > 0 ? t('vault.deleteSeconds', { seconds: remaining }) : t('vault.deleteAll')}</button>
      </div> : <form className="mt-5 space-y-4" onSubmit={event => {
        event.preventDefault();
        if (busy) return;
        if (newPassword && (password !== confirmation || password.length < 12)) return;
        const input = mode === 'recover' ? recovery : password;
        void perform(async () => {
          if (mode === 'unlock') await props.onUnlock(input);
          else if (mode === 'recover') { const scope = lifetime.current; await props.onRecover(input); if (scope === lifetime.current) { setMode('change-password'); setRecovered(true); setAcknowledged(false); } }
          else { const scope = lifetime.current, next = await props.onPrepare(input); if (scope === lifetime.current) setCode(next); else props.onCancelPreparation(); }
          setPassword(''); setConfirmation(''); setRecovery(''); setShowPassword(false); setCapsLock(false);
        });
      }}>
        {mode === 'recover' ? <>
          <label className="block text-[12px]">{t('vault.recoveryCode')}<textarea ref={recoveryInput} disabled={busy} aria-label={t('vault.recoveryCode')} autoComplete="off" spellCheck={false} value={recovery} onChange={event => { setRecovery(event.target.value); setError(''); }} className={inputClass + ' mt-2 min-h-24 resize-y font-mono text-[12px]'} maxLength={256} required /></label>
          <label className="inline-block cursor-pointer text-[12px] underline">{t('vault.openRecoveryFile')}<input type="file" disabled={busy} accept="text/plain,.txt" className="hidden" onChange={event => {
            const file = event.target.files?.[0]; event.target.value = '';
            if (!file) return;
            if (file.size > 1024) { setError(t('vault.invalidRecoveryFile')); return; }
            const scope = lifetime.current; void file.text().then(value => { if (scope === lifetime.current) setRecovery(value.trim()); }).catch(() => { if (scope === lifetime.current) setError(t('vault.readRecoveryFailed')); });
          }} /></label>
        </> : <>
          <div className="relative">
            <label className="block text-[12px]">{t('vault.password')}<input ref={passwordInput} type={showPassword ? 'text' : 'password'} disabled={busy} autoComplete={newPassword ? 'section-chat-encryption new-password' : 'section-chat-encryption current-password'} aria-label={t('vault.password')} aria-describedby={newPassword ? 'vault-password-criteria' : undefined} value={password} onChange={event => { setPassword(event.target.value); setError(''); }} onKeyUp={event => setCapsLock(event.getModifierState('CapsLock'))} onBlur={() => setCapsLock(false)} minLength={newPassword ? 12 : undefined} maxLength={1024} className={inputClass + ' mt-2 pr-11'} required /></label>
            <button type="button" disabled={busy} aria-label={newPassword ? t('vault.showPasswords') : t('vault.showPassword')} aria-pressed={showPassword} onClick={() => setShowPassword(value => !value)} className="absolute bottom-[5px] right-[5px] grid size-8 place-items-center rounded-[8px] text-[var(--color-text-tertiary)] hover:text-[var(--color-text-primary)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--color-border-accent)]">{showPassword ? <EyeOff size={16} aria-hidden="true" /> : <Eye size={16} aria-hidden="true" />}</button>
          </div>
          {setup && <p className="!mt-1.5 text-[12px] leading-5 text-[var(--color-text-secondary)]">{t('vault.unique')}</p>}
          {newPassword && <>
            <label className="block text-[12px]">{t('vault.confirmPassword')}<input type={showPassword ? 'text' : 'password'} disabled={busy} autoComplete="section-chat-encryption new-password" aria-label={t('vault.confirmEncryptionPassword')} aria-invalid={(!!confirmation && !passwordsMatch) || undefined} aria-describedby="vault-password-criteria" value={confirmation} onChange={event => setConfirmation(event.target.value)} onKeyUp={event => setCapsLock(event.getModifierState('CapsLock'))} onBlur={() => { setCapsLock(false); }} maxLength={1024} className={inputClass + ' mt-2'} required /></label>
            <ul id="vault-password-criteria" aria-label={t('vault.passwordRequirements')} aria-live="polite" className="!mt-2.5 flex flex-wrap gap-x-4 gap-y-1.5 text-[12px]">
              {([['vault.minimumLength', meetsLength], ['vault.passwordMatch', passwordsMatch]] as const).map(([label, met]) => <li key={label} data-met={String(met)} className={'flex items-center gap-2 ' + (met ? 'text-[var(--color-success)]' : 'text-[var(--color-text-tertiary)]')}>
                {met ? <Check size={14} aria-hidden="true" /> : <Circle size={14} aria-hidden="true" />}<span>{t(label)}</span><span className="sr-only">{met ? t('vault.requirementMet') : t('vault.requirementUnmet')}</span>
              </li>)}
            </ul>
          </>}
          {capsLock && <p role="status" className="!mt-2 text-[12px] text-[var(--color-text-secondary)]">{t('vault.capsLock')}</p>}
        </>}
        <button type="submit" disabled={busy || (mode === 'recover' ? !recovery.trim() : !password) || (newPassword && (password.length < 12 || password !== confirmation))} className={buttonClass + ' w-full'}>{pending === 'vault' ? mode === 'unlock' ? t('vault.unlocking') : mode === 'recover' ? t('vault.checkingCode') : t('vault.creatingCode') : mode === 'unlock' ? t('vault.unlock') : mode === 'recover' ? t('vault.recover') : setup ? t('vault.getCode') : t('vault.continue')}</button>
      </form>}
      {mode === 'unlock' && onContinueTemporary && <>
        <div className="my-3 flex items-center gap-3 text-[12px] text-[var(--color-text-tertiary)]">
          <span className="h-px flex-1 bg-[var(--color-border)]" />{t('vault.or')}<span className="h-px flex-1 bg-[var(--color-border)]" />
        </div>
        <button type="button" disabled={busy} onClick={() => void perform(onContinueTemporary)}
          className={inputClass + ' flex min-h-11 items-center justify-center gap-2 !text-[13px] font-medium hover:bg-[var(--wash-hover)] disabled:opacity-60'}>
          <HatGlasses size={17} aria-hidden="true" />
          {t(pending === 'temporary' ? 'privacy.checking' : 'vault.continueTemporary')}
        </button>
      </>}
      {setup && !code && <details className="mt-3 text-[13px] text-[var(--color-text-secondary)]">
        <summary className="cursor-pointer py-1.5">{t('vault.when')}</summary>
        <p className="mt-1 leading-5">{t('vault.remember')}</p>
      </details>}
      {error && <p role="alert" className="mt-4 text-[12px] text-[var(--color-danger-strong)]">{error} {sessionExpired && props.onSignIn && <button type="button" disabled={busy} onClick={props.onSignIn} className="underline">{t('action.signIn')}</button>}</p>}
      {recoveryCode === 'unsynced_data' && props.onDownloadUnsynced && props.onUseSynced && <div className="mt-4 space-y-3 text-[12px]">
        <button type="button" disabled={busy} className={inputClass} onClick={() => void perform(async () => { await props.onDownloadUnsynced!(); setBackupSaved(true); }, false)}>{t('vault.downloadUnsynced')}</button>
        <label className="flex items-start gap-2"><input type="checkbox" checked={discardConfirmed} onChange={event => setDiscardConfirmed(event.target.checked)} />{t('vault.confirmDiscard')}</label>
        <button type="button" disabled={busy || !backupSaved || !discardConfirmed} className={inputClass} onClick={() => void perform(props.onUseSynced!, false)}>{t('vault.useSynced')}</button>
      </div>}
      {(!props.setupFor || code) && <div className="mt-5 flex flex-wrap gap-x-4 gap-y-3 text-[12px] text-[var(--color-text-tertiary)]">
        {mode === 'unlock' && !code ? <><button type="button" disabled={busy} onClick={() => { setMode('recover'); setError(''); setPassword(''); setShowPassword(false); setCapsLock(false); }}>{t('vault.useCode')}</button>
          <details className="basis-full">
            <summary className="cursor-pointer py-1">{t('vault.cantAccess')}</summary>
            <p className="my-2 leading-5">{t('vault.accessHelp')}</p>
            <button type="button" disabled={busy} onClick={() => { setMode('reset'); setError(''); setPassword(''); setShowPassword(false); setCapsLock(false); }} className="py-1 text-[var(--color-danger-strong)]">{t('vault.deleteAll')}</button>
          </details></>
          : (mode !== 'setup' || code) && <button type="button" disabled={busy} onClick={cancel}>{mode === 'setup' ? t('action.back') : t('action.cancel')}</button>}
        {!props.setupFor && <span className="flex min-w-0 items-center gap-1.5"><span className="truncate">{t('vault.signedInAs', { account: props.accountLabel })}</span><span aria-hidden="true">·</span><button type="button" disabled={busy} onClick={() => { cancel(); props.onSignOut(); }}>{t('action.signOut')}</button></span>}
      </div>}
      {!setup && !code && mode !== 'recover' && mode !== 'reset' && <p className="mt-5 flex items-center gap-1.5 text-[11px] text-[var(--color-text-muted)]"><ShieldCheck size={12} aria-hidden="true" />{t('vault.localPassword')}</p>}
      </div>
    </section>
  </div>;
}
