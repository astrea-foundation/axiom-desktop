import { readFileSync } from "node:fs";
import { mkdir, rename, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { randomUUID } from "node:crypto";

export function strictImageRouting(userData: string): boolean {
  try {
    const value: unknown = JSON.parse(readFileSync(join(userData, "image-routing.json"), "utf8"));
    return !(value && typeof value === "object" && "strict" in value && value.strict === false);
  } catch (error) {
    // Corruption must never silently relax an explicit preference.
    return !(error && typeof error === "object" && "code" in error && error.code === "ENOENT");
  }
}

export async function setStrictImageRouting(userData: string, strict: unknown): Promise<void> {
  if (typeof strict !== "boolean") throw new Error("Invalid image routing preference.");
  await mkdir(userData, { recursive: true });
  const target = join(userData, "image-routing.json");
  const temporary = target + "." + randomUUID();
  await writeFile(temporary, JSON.stringify({ strict }), { mode: 0o600 });
  await rename(temporary, target);
}
