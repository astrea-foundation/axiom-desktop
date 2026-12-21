import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { creditAmount } from "@axiom/chat-core/creditBalances";

const source = (path: string) => readFileSync(new URL("../../../" + path, import.meta.url), "utf8");

test("the ACP feature table covers each schema feature at the native version", () => {
  const fields = Object.keys(JSON.parse(source("protocol/axiom-acp-extension/v0.2/schema.json")).$defs.FeatureVersions.properties);
  const native = source("crates/axiom-acp-extension/src/lib.rs").split("impl FeatureVersions {")[1]!.split("\n}")[0]!;
  const guide = source("docs/acp-compatibility.md");
  const table = new Map<string, number>();
  for (const [, version, names] of guide.matchAll(/^\| (\d+) \| (.*) \|$/gm)) {
    for (const [, name] of names!.matchAll(/`(\w+)`/g)) {
      assert.ok(!table.has(name!));
      table.set(name!, Number(version));
    }
  }
  assert.deepEqual([...table.keys()].sort(), fields.sort());
  for (const field of fields) {
    const rust = field.replace(/[A-Z]/g, letter => "_" + letter.toLowerCase());
    assert.match(native, new RegExp("\\b" + rust + ": " + table.get(field) + ","));
  }
  assert.equal(guide.split("`imageGeneration@4` adds").length, 2);
});

test("billing examples match the active fixture with exact weekly and four-grant units", () => {
  const fixture = source("apps/desktop/tests/browser/credit-billing.test.ts");
  const guide = source("docs/billing.md");
  const rate = Number(fixture.match(/reference_microusd_per_credit:(\d+)/)?.[1]);
  assert.ok(guide.includes("($" + rate / 1_000_000 + ")"));
  const plans = [...fixture.split('case "plans":')[1]!.split("]; break;")[0]!
    .matchAll(/name:"(\w+)",amount_cents:(\d+),weekly_units:"(\d+)",version:"([^"]+)"/g)];
  assert.equal(plans.length, 4);
  for (const [, name, cents, units, version] of plans) {
    assert.ok(guide.includes(version!));
    const price = "$" + (Number(cents) / 100).toFixed(2).replace(/\.00$/, "");
    assert.ok(guide.includes(["", name, price, creditAmount(units!), creditAmount(units!, true, 4n), ""].join(" | ").trim()));
  }
});

test("image guides reflect the native base-only adapter policy", () => {
  assert.match(source("crates/axiom-secure-client/src/providers/direct.rs"), /uncensored: false,/);
  for (const name of ["desktop", "configuration", "provider-catalogs", "validation", "direct-verda"]) {
    assert.match(source("docs/" + name + ".md"), /image LoRA (?:is )?(?:temporarily )?disabled/i);
  }
});
