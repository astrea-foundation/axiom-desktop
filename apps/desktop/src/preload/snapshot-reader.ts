/** A missed base during an in-flight read requests one more pass, even if
 * the first read fails. A failed read alone never starts a retry loop. */
export function snapshotReader(read: () => Promise<void>, failed: () => void) {
  let running = false;
  let pending = false;
  const request = () => {
    if (running) { pending = true; return; }
    running = true;
    void read().catch(failed).finally(() => {
      running = false;
      if (pending) { pending = false; request(); }
    });
  };
  return request;
}
