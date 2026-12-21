export type StdioErrorStream = {
  on(event: "error", listener: (error: NodeJS.ErrnoException) => void): unknown;
};

export type SendableWindow = {
  isDestroyed(): boolean;
  webContents: {
    isDestroyed?: () => boolean;
    isCrashed?: () => boolean;
    send(channel: string, ...args: unknown[]): void;
  };
};

/**
 * Detached or terminated parent terminals/pipes return EIO (revoked PTY) or
 * EPIPE (closed pipe) when Electron or Node logs to stdout/stderr. Ignore
 * those expected transport errors so they never become uncaught exceptions
 * that pop up Electron's modal error dialog and block shutdown.
 */
export function ignoreBrokenStdio(stream: StdioErrorStream | null | undefined): void {
  stream?.on("error", (error: NodeJS.ErrnoException) => {
    if (error.code === "EIO" || error.code === "EPIPE") return;
    throw error;
  });
}

export function canSendToWindow(window: SendableWindow): boolean {
  return !window.isDestroyed()
    && !window.webContents.isDestroyed?.()
    && !window.webContents.isCrashed?.();
}

export function sendToWindow(window: SendableWindow, channel: string, ...args: unknown[]): boolean {
  if (!canSendToWindow(window)) return false;
  window.webContents.send(channel, ...args);
  return true;
}

export function createSignalShutdown(options: {
  onStart(): void;
  stop(): Promise<void>;
  exit(code: number): void;
  timeoutMs?: number;
}): () => void {
  const timeoutMs = options.timeoutMs ?? 2_000;
  let started = false;
  let exited = false;
  const finish = () => {
    if (exited) return;
    exited = true;
    options.exit(0);
  };
  return () => {
    if (started) {
      finish();
      return;
    }
    started = true;
    options.onStart();
    let timer: ReturnType<typeof setTimeout> | undefined;
    const deadline = new Promise<void>((resolve) => {
      timer = setTimeout(resolve, timeoutMs);
      timer.unref?.();
    });
    void Promise.race([
      Promise.resolve().then(() => options.stop()).catch(() => undefined),
      deadline,
    ]).finally(() => {
      if (timer !== undefined) clearTimeout(timer);
      finish();
    });
  };
}

export function installSignalShutdown(
  target: { on(signal: NodeJS.Signals, listener: () => void): unknown; platform: string },
  onSignal: () => void,
): void {
  const signals: NodeJS.Signals[] = target.platform === "win32"
    ? ["SIGINT", "SIGTERM"]
    : ["SIGINT", "SIGTERM", "SIGHUP"];
  for (const signal of signals) target.on(signal, onSignal);
}
