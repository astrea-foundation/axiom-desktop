import { createHash, randomUUID } from "node:crypto";
import { mkdir, readFile, rename, rm, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { validateDraft, validDraftId, type DraftRecovery } from "../shared/draft-recovery";

type Storage = Pick<typeof import("electron").safeStorage, "isEncryptionAvailable" | "getSelectedStorageBackend" | "encryptString" | "decryptString">;

/** Only inactive owners use this journal. It can be read only after the
 * matching native account has opened its own encrypted store again. */
export class DraftJournal {
  constructor(private directory: string, private storage: Storage) {}
  private file(account: string, id: string) {
    if (!validDraftId(account, id)) throw new Error("Invalid draft owner");
    return join(this.directory, createHash("sha256").update(JSON.stringify([account, id])).digest("hex"));
  }
  private requireEncryption() {
    if (!this.storage.isEncryptionAvailable() ||
      (process.platform === "linux" && ["basic_text", "unknown"].includes(this.storage.getSelectedStorageBackend()))) {
      throw new Error("Unlock secure storage before closing AstreaAI.");
    }
  }
  async preserve(account: string, id: string, value: unknown) {
    const draft = validateDraft(account, id, value);
    this.requireEncryption();
    const data = this.storage.encryptString(JSON.stringify({ account, id, draft }));
    const target = this.file(account, id);
    const temp = target + "." + randomUUID();
    await mkdir(this.directory, { recursive: true, mode: 0o700 });
    try {
      await writeFile(temp, data, { mode: 0o600, flush: true });
      await rename(temp, target);
    } finally { await rm(temp, { force: true }); }
  }
  async read(account: string, id: string): Promise<DraftRecovery | null> {
    let bytes: Buffer;
    try { bytes = await readFile(this.file(account, id)); }
    catch (error) {
      if (error instanceof Error && "code" in error && error.code === "ENOENT") return null;
      throw error;
    }
    this.requireEncryption();
    const record: unknown = JSON.parse(this.storage.decryptString(bytes));
    if (!record || typeof record !== "object" || !("account" in record) || !("id" in record)
      || !("draft" in record) || record.account !== account || record.id !== id) throw new Error("Draft owner changed");
    return validateDraft(account, id, record.draft);
  }
  async remove(account: string, id: string) {
    await rm(this.file(account, id), { force: true });
  }
}
