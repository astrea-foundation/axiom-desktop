import { compareVersions, parseRelease, VERSION_PATTERN, type Release } from '../../../../packages/desktop-releases/manifest.mjs';
import { matchesUpdateTarget, type UpdateIdentity, type UpdateState } from '../shared/updates';

export type NativeUpdateEvent =
  | {event: 'unavailable'; dns: boolean; message: string}
  | {event: 'checked'; release: unknown; installation: {product: string; format: string}; lastError?: string | null}
  | {event: 'progress'; name: string; received: number; total: number}
  | {event: 'ready'; job: string}
  | {event: 'installing'};

class FeedsUnavailable extends Error {
  constructor(details: string, readonly dns: boolean) { super(details); }
}
type Dependencies = {
  run: (args: string[], receive: (event: NativeUpdateEvent) => void, signal: AbortSignal) => Promise<void>;
  canRestart: () => boolean;
  prepareRestart: () => Promise<void>;
  restart: () => Promise<void>;
  emit: (state: UpdateState) => void;
  parentPid: number;
  jobExists?: (path: string) => boolean;
  saveAutoUpdate?: (enabled: boolean) => Promise<void>;
};

export class UpdateService {
  private state: UpdateState;
  private operation: Promise<UpdateState> | null = null;
  private controller = new AbortController();
  private timer?: ReturnType<typeof setInterval>;
  private disposed = false;
  private firstLaunchStarted = false;
  private preparedJob: { path: string; version: string } | null = null;
  private mode: 'check' | 'prepare' | 'install' | null = null;
  private upgradePrepareToInstall = false;
  private pendingAutoPrepare = false;
  private savingAutoUpdate: Promise<void> = Promise.resolve();

  constructor(identity: UpdateIdentity, private dependencies: Dependencies, firstLaunch = false, autoUpdate = true) {
    this.state = {...identity, revision: 0, status: identity.packaged && identity.platform && identity.arch && identity.format && VERSION_PATTERN.test(identity.currentVersion) ? 'idle' : 'disabled', autoUpdate, release: null, checkedAt: null, error: null, download: null};
    if (firstLaunch && this.state.status !== 'disabled' && identity.platform === 'win' && identity.format === 'exe') this.state.firstLaunch = true;
  }
  snapshot(): UpdateState { return structuredClone(this.state); }
  private set(patch: Partial<UpdateState>): UpdateState {
    this.state = {...this.state, ...patch, revision: this.state.revision + 1};
    this.dependencies.emit(this.snapshot()); return this.snapshot();
  }
  private hasValidPreparedJob(version = this.state.release?.version): boolean {
    if (!this.preparedJob || !version || this.preparedJob.version !== version) return false;
    if (this.dependencies.jobExists && !this.dependencies.jobExists(this.preparedJob.path)) {
      this.preparedJob = null;
      return false;
    }
    return true;
  }
  private hasTargetDownload(release: Release | null): boolean {
    return Boolean(release?.downloads.some(file => matchesUpdateTarget(file, this.state)));
  }
  start(): void {
    if (this.timer || this.state.status === 'disabled') return;
    if (!this.state.firstLaunch) void this.check();
    this.timer = setInterval(() => { if (!this.state.firstLaunch) void this.check(); }, 6 * 60 * 60 * 1000); this.timer.unref();
  }
  /** Called only after the renderer registers its durable-state flush handler. */
  async ready(): Promise<UpdateState> {
    if (!this.state.firstLaunch || this.firstLaunchStarted) return this.snapshot();
    this.firstLaunchStarted = true;
    const checked = await this.check();
    if (!this.state.firstLaunch || this.controller.signal.aborted) return this.snapshot();
    if (checked.status === 'current') return this.continue();
    if (checked.status === 'available') return this.install();
    return this.snapshot();
  }
  continue(): UpdateState {
    if (this.state.status === 'installing') return this.snapshot();
    this.cancel();
    return this.set({firstLaunch: false});
  }
  async dispose(): Promise<void> {
    this.disposed = true;
    this.pendingAutoPrepare = false;
    clearInterval(this.timer);
    this.controller.abort();
    await this.operation;
    await this.savingAutoUpdate;
  }
  cancel(): UpdateState {
    if (this.state.status !== 'installing') {
      this.upgradePrepareToInstall = false;
      this.pendingAutoPrepare = false;
      this.controller.abort();
    }
    return this.snapshot();
  }
  setAutoUpdate(enabled: unknown): UpdateState {
    if (typeof enabled !== 'boolean') throw new Error('Invalid automatic update preference');
    if (enabled === this.state.autoUpdate) return this.snapshot();
    this.set({ autoUpdate: enabled });
    this.savingAutoUpdate = this.savingAutoUpdate
      .then(() => this.dependencies.saveAutoUpdate?.(enabled))
      .catch((error: unknown) => {
        console.error('Could not save automatic update preference', error);
      });
    if (!enabled) {
      this.pendingAutoPrepare = false;
      if (this.mode === 'prepare' && !this.upgradePrepareToInstall) {
        this.controller.abort();
      }
    } else if (this.operation && this.mode === 'prepare' && this.controller.signal.aborted) {
      this.pendingAutoPrepare = true;
    } else if (
      !this.disposed
      && !this.operation
      && !this.state.firstLaunch
      && this.state.status === 'available'
      && this.hasTargetDownload(this.state.release)
    ) {
      void this.prepareBackground();
    }
    return this.snapshot();
  }
  saved(): Promise<void> { return this.savingAutoUpdate; }
  check(): Promise<UpdateState> { return this.perform('check'); }
  private prepareBackground(): Promise<UpdateState> { return this.perform('prepare'); }
  install(): Promise<UpdateState> {
    if (this.operation && this.mode === 'prepare') {
      this.upgradePrepareToInstall = true;
      return this.operation;
    }
    return this.perform('install');
  }
  private perform(mode: 'check' | 'prepare' | 'install'): Promise<UpdateState> {
    if (this.operation) return this.operation;
    if (this.disposed || this.state.status === 'disabled') return Promise.resolve(this.snapshot());
    this.controller = new AbortController();
    this.mode = mode;
    this.upgradePrepareToInstall = false;
    this.operation = this.execute(mode);
    return this.operation;
  }
  private async runNativeAndTrack(args: string[], signal: AbortSignal): Promise<{ checked: boolean; job: string | null }> {
    let checked = false, job: string | null = null;
    await this.dependencies.run(args, event => {
      if (event.event === 'unavailable' && !checked && typeof event.dns === 'boolean' && typeof event.message === 'string' && event.message) {
        throw new FeedsUnavailable(event.message, event.dns);
      }
      if (event.event === 'checked') {
        const release = parseRelease(event.release);
        if (release.platform && release.platform !== this.state.platform) throw new Error('Update belongs to another platform');
        if (release.signing !== 'signed' || event.installation?.product !== 'desktop' || event.installation.format !== this.state.format) {
          throw new Error('Update installation identity mismatch');
        }
        checked = true;
        const newer = compareVersions(release.version, this.state.currentVersion) > 0;
        if (!newer) {
          this.preparedJob = null;
          this.set({release, checkedAt: Date.now(), error: event.lastError ?? null, status: 'current'});
        } else if (this.hasValidPreparedJob(release.version)) {
          this.set({release, checkedAt: Date.now(), error: event.lastError ?? null, status: 'ready'});
        } else {
          this.preparedJob = null;
          this.set({release, checkedAt: Date.now(), error: event.lastError ?? null, status: 'available'});
        }
      } else if (event.event === 'progress') {
        const file = this.state.release?.downloads.find(file => file.name === event.name && matchesUpdateTarget(file, this.state));
        if (!checked || !file || event.total !== file.bytes || !Number.isSafeInteger(event.received) || event.received < 0 || event.received > file.bytes) {
          throw new Error('Invalid update progress');
        }
        this.set({status: 'downloading', download: {name: file.name, received: event.received, total: file.bytes}});
      } else if (event.event === 'ready') {
        if (!checked || typeof event.job !== 'string' || !event.job) throw new Error('Invalid update handoff');
        job = event.job;
      } else {
        throw new Error('Unexpected native update event');
      }
    }, signal);
    if (!checked) throw new Error('Update check ended without an authenticated release');
    return { checked, job };
  }
  private async downloadAndStage(signal: AbortSignal): Promise<boolean> {
    const { job } = await this.runNativeAndTrack(['--prepare', '--desktop'], signal);
    if (this.state.status === 'current') return false;
    const version = this.state.release?.version;
    if (!job || !version) throw new Error('Update download ended before verification');
    this.preparedJob = { path: job, version };
    return true;
  }
  private async handoffAndRestart(signal: AbortSignal): Promise<UpdateState> {
    const version = this.state.release?.version;
    if (!this.hasValidPreparedJob(version) || !this.preparedJob) {
      throw new Error('Update download ended before verification');
    }
    const job = this.preparedJob.path;
    this.set({status: 'waiting', download: null, error: null});
    while (!this.dependencies.canRestart()) {
      await new Promise<void>((resolve, reject) => {
        const abort = () => { clearTimeout(timer); reject(signal.reason); };
        const timer = setTimeout(() => { signal.removeEventListener('abort', abort); resolve(); }, 500);
        signal.addEventListener('abort', abort, {once: true});
        if (signal.aborted) abort();
      });
    }
    signal.throwIfAborted();
    this.set({status: 'installing'});
    await this.dependencies.prepareRestart();
    signal.throwIfAborted();
    let started = false;
    await this.dependencies.run(['--start-job', job, '--parent', String(this.dependencies.parentPid)], event => {
      if (event.event !== 'installing') throw new Error('Invalid installer acknowledgement');
      started = true;
    }, signal);
    if (!started) throw new Error('Installer did not acknowledge the update');
    this.preparedJob = null;
    this.set({status: 'installing'});
    await this.dependencies.restart();
    return this.snapshot();
  }
  private async execute(mode: 'check' | 'prepare' | 'install'): Promise<UpdateState> {
    const signal = this.controller.signal;
    const wasReady = mode === 'check' && this.hasValidPreparedJob(this.state.release?.version);
    if (!wasReady) {
      this.set({status: 'checking', error: null, download: null});
    }
    try {
      if (mode === 'check') {
        await this.runNativeAndTrack(['--check'], signal);
        if (this.state.status === 'current' && this.state.firstLaunch) return this.continue();
        if (
          this.state.status === 'available'
          && this.state.autoUpdate
          && !this.state.firstLaunch
          && this.hasTargetDownload(this.state.release)
        ) {
          this.mode = 'prepare';
          if (!await this.downloadAndStage(signal)) return this.snapshot();
          if (this.upgradePrepareToInstall) return await this.handoffAndRestart(signal);
          return this.set({status: 'ready', download: null, error: null});
        }
        return this.snapshot();
      }
      if (mode === 'prepare') {
        if (!await this.downloadAndStage(signal)) return this.snapshot();
        if (this.upgradePrepareToInstall) return await this.handoffAndRestart(signal);
        return this.set({status: 'ready', download: null, error: null});
      }
      if (!this.hasValidPreparedJob(this.state.release?.version)) {
        if (!await this.downloadAndStage(signal)) {
          return this.state.firstLaunch ? this.continue() : this.snapshot();
        }
      }
      return await this.handoffAndRestart(signal);
    } catch (error) {
      if (signal.aborted) {
        const ready = this.hasValidPreparedJob(this.state.release?.version);
        return this.set({status: ready ? 'ready' : this.state.release ? 'available' : 'idle', download: null, error: null});
      }
      const message: UpdateState['error'] = error instanceof FeedsUnavailable
        ? {kind: 'feeds-unavailable', dns: error.dns, details: error.message}
        : error instanceof Error ? error.message : 'Could not update AstreaAI. Your installation has not been replaced.';
      if (wasReady && this.hasValidPreparedJob(this.state.release?.version)) {
        return this.set({status: 'ready', download: null, error: message});
      }
      return this.set({status: 'error', download: null, error: message});
    } finally {
      this.operation = null;
      this.mode = null;
      this.upgradePrepareToInstall = false;
      const shouldRestartPrepare = this.pendingAutoPrepare;
      this.pendingAutoPrepare = false;
      if (
        shouldRestartPrepare
        && this.state.autoUpdate
        && !this.disposed
        && !this.state.firstLaunch
        && this.state.status === 'available'
        && this.hasTargetDownload(this.state.release)
      ) {
        void this.prepareBackground();
      }
    }
  }
}
