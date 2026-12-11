import { readFileSync } from "node:fs";
import { mkdir, rename, writeFile } from "node:fs/promises";
import { join } from "node:path";

const FILE = "update-settings.json";

/** Read the automatic update preference before UpdateService starts; defaults to enabled. */
export function readAutoUpdate(userData: string): boolean {
  try {
    const stored: unknown = JSON.parse(readFileSync(join(userData, FILE), "utf8"));
    const autoUpdate = (stored as { autoUpdate?: unknown } | null)?.autoUpdate;
    if (typeof autoUpdate === "boolean") return autoUpdate;
  } catch {
    // Missing or unreadable: automatic updates are enabled by default.
  }
  return true;
}

/** Atomically persist the automatic update preference inside the Electron profile directory. */
export async function writeAutoUpdate(userData: string, autoUpdate: boolean): Promise<void> {
  await mkdir(userData, { recursive: true });
  const target = join(userData, FILE);
  await writeFile(`${target}.tmp`, JSON.stringify({ schemaVersion: 1, autoUpdate }), { mode: 0o600 });
  await rename(`${target}.tmp`, target);
}
