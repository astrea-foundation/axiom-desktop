import assert from "node:assert/strict";
import { isBuiltin } from "node:module";
import { fileURLToPath } from "node:url";
import test from "node:test";
import { resolveConfig } from "electron-vite";
import { build } from "vite";

test("production main and preload run without installed npm packages", async () => {
  const root = fileURLToPath(new URL("..", import.meta.url));
  const { config } = await resolveConfig({ root, envFile: false, logLevel: "silent" }, "build", "production");
  for (const target of ["main", "preload"] as const) {
    const entry = config?.[target];
    assert(entry, `Desktop must define its ${target} build`);
    const result = await build({
      ...entry,
      root,
      configFile: false,
      logLevel: "silent",
      build: { ...entry.build, write: false },
    });
    assert(!("on" in result), "the regression check must finish a production build");
    const outputs = (Array.isArray(result) ? result : [result]).flatMap((bundle) => bundle.output);
    const chunks = outputs.filter((output) => output.type === "chunk");
    assert(chunks.some((chunk) => chunk.isEntry), `Desktop must emit its ${target} entry point`);
    const bundled = new Set(chunks.map((chunk) => chunk.fileName));
    for (const chunk of chunks) {
      for (const dependency of [...chunk.imports, ...chunk.dynamicImports]) {
        assert(isBuiltin(dependency) || dependency === "electron" || bundled.has(dependency),
          `Packaged ${target} still imports an external dependency: ${dependency}`);
      }
    }
    if (target === "main") {
      assert(chunks.some((chunk) => Object.keys(chunk.modules).some((id) =>
        /\/chat-core\/src\/attachmentValidation\.ts$/.test(id.replaceAll("\\", "/")),
      )), "shared attachment validation must be compiled into the main bundle");
    }
  }
});
