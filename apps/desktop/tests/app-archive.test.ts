import assert from "node:assert/strict";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import test from "node:test";
import { createPackage } from "@electron/asar";

const verifyAppArchive = createRequire(import.meta.url)("../scripts/verify-app-archive.cjs");

test("the shipped archive keeps notices and rejects duplicate package code and source maps", async (t) => {
  const dir = await mkdtemp(join(tmpdir(), "axiom-archive-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const source = join(dir, "app");
  const archive = join(dir, "app.asar");
  async function add(file: string) {
    const path = join(source, file);
    await mkdir(dirname(path), { recursive: true });
    await writeFile(path, "fixture");
  }
  await add("out/main/index.js");
  await createPackage(source, archive);
  assert.throws(() => verifyAppArchive(archive), /Missing dependency notices/);

  await add("node_modules/@scope/ui/LICENSE-MIT.txt");
  await add("node_modules/@scope/ui/node_modules/font/NOTICE.md");
  await createPackage(source, archive);
  verifyAppArchive(archive);

  for (const file of [
    "node_modules/@scope/ui/index.js",
    "node_modules/ui/license.js",
    "node_modules/ui/license-check.js",
    "out/main/index.js.map",
  ]) {
    await add(file);
    await createPackage(source, archive);
    assert.throws(() => verifyAppArchive(archive), { message: `Unexpected file in app.asar: ${file}` });
    await rm(join(source, file));
  }
});
