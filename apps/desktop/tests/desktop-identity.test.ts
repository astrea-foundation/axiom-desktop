import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import test from "node:test";
import { CHAT_LANGUAGES } from "@axiom/chat-ui/messages";
import { APP_ID, APP_NAME, LINUX_DESKTOP_FILE, setLinuxDesktopIdentity } from "../scripts/desktop-identity.mjs";

test("Linux launches replace the parent IDE identity without changing service/profile or activation settings", () => {
  const env: Record<string, string | undefined> = {
    CHROME_DESKTOP: "cafecode.desktop", BAMF_DESKTOP_FILE_HINT: "/applications/cafecode.desktop",
    GIO_LAUNCHED_DESKTOP_FILE: "/applications/cafecode.desktop", GIO_LAUNCHED_DESKTOP_FILE_PID: "123",
    AXIOM_DESKTOP_STAGING_PROFILE: "1", XDG_CONFIG_HOME: "/config", DESKTOP_STARTUP_ID: "activation",
  };
  setLinuxDesktopIdentity(env, "linux");
  assert.deepEqual(env, {
    CHROME_DESKTOP: LINUX_DESKTOP_FILE, AXIOM_DESKTOP_STAGING_PROFILE: "1",
    XDG_CONFIG_HOME: "/config", DESKTOP_STARTUP_ID: "activation",
  });
});

test("macOS and Windows launch environments remain unchanged", () => {
  for (const platform of ["darwin", "win32"]) {
    const env = { CHROME_DESKTOP: "parent.desktop", GIO_LAUNCHED_DESKTOP_FILE: "parent.desktop" };
    const before = { ...env };
    setLinuxDesktopIdentity(env, platform);
    assert.deepEqual(env, before);
  }
});

test("Linux packaged metadata matches the runtime and development launcher", () => {
  const manifest = JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8"));
  assert.equal(manifest.productName, APP_NAME);
  assert.equal(manifest.desktopName, LINUX_DESKTOP_FILE);
  const packaging = readFileSync(new URL("../electron-builder.yml", import.meta.url), "utf8");
  assert.match(packaging, new RegExp(`^appId: ${APP_ID.replaceAll(".", "\\.")}$`, "m"));
  assert.match(packaging, /^  syncDesktopName: true$/m);
  assert.match(packaging, new RegExp(`^      StartupWMClass: ${APP_NAME}$`, "m"));
});

test("installer writes AstreaAI's launcher and its own icon; staging remains opt-in", { skip: process.platform !== "linux" }, (t) => {
  const dataDir = mkdtempSync(join(tmpdir(), "axiom-identity-test-"));
  t.after(() => rmSync(dataDir, { recursive: true, force: true }));
  const installer = fileURLToPath(new URL("../scripts/install-linux-desktop-entry.mjs", import.meta.url));
  for (const staging of [false, true]) {
    const result = spawnSync(process.execPath, [installer, ...(staging ? ["--staging"] : [])], {
      env: { ...process.env, XDG_DATA_HOME: dataDir }, encoding: "utf8",
    });
    assert.equal(result.status, 0, result.stderr);
    const filename = staging ? `${APP_ID}.staging.desktop` : LINUX_DESKTOP_FILE;
    const entry = readFileSync(join(dataDir, "applications", filename), "utf8");
    assert.match(entry, staging ? /^Name=AstreaAI Staging$/m : /^Name=AstreaAI$/m);
    assert.match(entry, /^StartupWMClass=AstreaAI$/m);
    assert.match(entry, new RegExp(`^Icon=${APP_ID.replaceAll(".", "\\.")}$`, "m"));
    assert.match(entry, staging ? / desktop:staging\n/ : / desktop\n/);
    assert.doesNotMatch(entry, /cafecode|cafe-code|Icon=electron/i);
    assert.deepEqual(
      readFileSync(join(dataDir, "icons", "hicolor", "512x512", "apps", `${APP_ID}.png`)),
      readFileSync(new URL("../resources/icon.png", import.meta.url)),
    );
  }
  const production = readFileSync(join(dataDir, "applications", LINUX_DESKTOP_FILE), "utf8");
  assert.match(production, /^Name=AstreaAI$/m);
  assert.match(production, / desktop\n/);
  assert.doesNotMatch(production, /desktop:staging/);
});

test("packaged OS identity presents AstreaAI while keeping updater-compatible on-disk filenames", async (t) => {
  const require = createRequire(import.meta.url);
  const builder = createRequire(createRequire(require.resolve("electron-builder")).resolve("app-builder-lib"));
  const config = builder("js-yaml").load(readFileSync(fileURLToPath(new URL("../electron-builder.yml", import.meta.url)), "utf8"));
  assert.equal(config.productName, "AstreaAI");
  assert.equal(config.executableName, "Astrea");
  assert.equal(config.artifactName, "Astrea-${version}-${os}-${arch}.${ext}");
  assert.equal(config.nsis.shortcutName, "AstreaAI");
  assert.equal(config.linux.desktop.entry.Name, "AstreaAI");
  assert.equal(config.linux.desktop.entry.StartupWMClass, "AstreaAI");
  assert.equal(config.mac.extendInfo.CFBundleName, "AstreaAI");
  assert.equal(config.mac.extendInfo.CFBundleDisplayName, "Astrea");
  assert.equal(config.mac.extendInfo.CFBundleDevelopmentRegion, "en");
  assert.equal(config.mac.extendInfo.LSHasLocalizedDisplayName, true);
  assert.equal(config.asar, true);
  assert.deepEqual(new Set(config.electronLanguages),
    new Set(["Base", "en-US", "en-GB", "en_GB", ...Object.keys(CHAT_LANGUAGES)]));

  const root = mkdtempSync(join(tmpdir(), "axiom-mac-display-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const app = join(root, "Astrea.app");
  const resources = join(app, "Contents", "Resources");
  mkdirSync(join(resources, "ja.lproj"), { recursive: true });
  mkdirSync(join(resources, "en_GB.lproj"), { recursive: true });
  writeFileSync(
    join(app, "Contents", "Info.plist"),
    `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleIdentifier</key><string>${APP_ID}</string>
  <key>CFBundleExecutable</key><string>Astrea</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleName</key><string>${config.mac.extendInfo.CFBundleName}</string>
  <key>CFBundleDisplayName</key><string>${config.mac.extendInfo.CFBundleDisplayName}</string>
  <key>CFBundleDevelopmentRegion</key><string>${config.mac.extendInfo.CFBundleDevelopmentRegion}</string>
  <key>LSHasLocalizedDisplayName</key><true/>
</dict></plist>\n`,
  );
  const licensesId = require.resolve("../../../scripts/package-licenses.cjs");
  require(licensesId);
  const savedLicenses = require.cache[licensesId]!.exports;
  const previousDirect = process.env.AXIOM_DIRECT_BUNDLE;
  try {
    require.cache[licensesId]!.exports = async () => {};
    delete process.env.AXIOM_DIRECT_BUNDLE;
    const afterPack = require("../scripts/after-pack.cjs");
    await afterPack({
      electronPlatformName: "darwin",
      arch: 3,
      appOutDir: root,
      packager: {
        projectDir: fileURLToPath(new URL("..", import.meta.url)),
        getResourcesDir: () => resources,
        config: { productName: "AstreaAI", forceCodeSigning: false, extraMetadata: { axiomUpdateFormat: "pkg" } },
      },
    });
  } finally {
    require.cache[licensesId]!.exports = savedLicenses;
    if (previousDirect === undefined) delete process.env.AXIOM_DIRECT_BUNDLE;
    else process.env.AXIOM_DIRECT_BUNDLE = previousDirect;
  }
  for (const locale of ["Base.lproj", "en.lproj", "en_GB.lproj", "ja.lproj"]) {
    const strings = readFileSync(join(resources, locale, "InfoPlist.strings"), "utf8");
    assert.match(strings, /^"CFBundleDisplayName" = "AstreaAI";$/m);
    assert.match(strings, /^"CFBundleName" = "AstreaAI";$/m);
  }
  if (process.platform === "darwin") {
    const check = spawnSync("osascript", ["-l", "JavaScript", "-e", `
      ObjC.import("Foundation");
      const appPath = ${JSON.stringify(app)};
      const fm = $.NSFileManager.defaultManager;
      const bundle = $.NSBundle.bundleWithPath(appPath);
      JSON.stringify({
        displayName: ObjC.unwrap(fm.displayNameAtPath(appPath)),
        bundleDisplayName: ObjC.unwrap(bundle.objectForInfoDictionaryKey("CFBundleDisplayName")),
        bundleName: ObjC.unwrap(bundle.objectForInfoDictionaryKey("CFBundleName")),
      });
    `], { encoding: "utf8" });
    assert.equal(check.status, 0, check.stderr);
    assert.deepEqual(JSON.parse(check.stdout.trim()), {
      displayName: "AstreaAI",
      bundleDisplayName: "AstreaAI",
      bundleName: "AstreaAI",
    });
  }
});
