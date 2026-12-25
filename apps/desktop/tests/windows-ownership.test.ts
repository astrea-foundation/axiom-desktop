import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";

const include = await readFile(new URL("../build/installer.nsh", import.meta.url), "utf8");
const tool = await readFile(new URL("../build/windows-desktop-ownership.ps1", import.meta.url), "utf8");

test("NSIS replaces the prefix and image-name process killer with exact Desktop paths", () => {
  assert.match(include, /!macro customCheckAppRunning[\s\S]*axiomOwnership Check[\s\S]*axiomOwnership Stop[\s\S]*Abort/);
  assert.doesNotMatch(include + tool, /taskkill|StartsWith\(|Stop-Process|_CHECK_APP_RUNNING/i);
  for (const [variable, brand] of [["legacy", "Axiom"], ["desktop", "Astrea"]]) {
    assert.ok(tool.includes("$" + variable + " = [IO.Path]::Combine($rootPath, '" + brand + ".exe')"));
    assert.ok(tool.includes("[string]::Equals($image, $" + variable + ", [StringComparison]::OrdinalIgnoreCase)"));
  }
  assert.match(tool, /Get-DesktopProcesses[\s\S]*CloseMainWindow\(\)[\s\S]*WaitForExit/);
});

test("NSIS removes only verified links and prevents stock uninstaller deletion by name", () => {
  assert.match(tool, /ReparsePoint[\s\S]*\$item\.IsLink[\s\S]*Equals\(\$item.Path, \$file.FullName,/);
  for (const variable of ["desktop", "legacy"]) {
    assert.ok(tool.includes(`[string]::Equals($shortcut.Path, $${variable}, [StringComparison]::OrdinalIgnoreCase)) { exit 10 }`));
  }
  assert.match(tool, /AstreaShortcut.*AstreaAIShortcut/);
  assert.match(include, /axiomOwnership Shortcut[\s\S]*\$R1 == "10"[\s\S]*WinShell::UninstShortcut[\s\S]*Delete/);
  assert.match(include, /axiomOwnership AstreaShortcut[\s\S]*\$R1 == "10"[\s\S]*WinShell::UninstShortcut[\s\S]*Delete/);
  assert.doesNotMatch(include, /(?:Delete|UninstShortcut).*Axiom\.lnk/);
  assert.equal(include.match(/!insertmacro axiomRemoveLegacyLink/g)?.length, 4);
  assert.equal(include.match(/!insertmacro axiomRemoveLegacyAstreaLink/g)?.length, 4);
  assert.match(include, /!macro customUnInstall[\s\S]*\$oldShortcutName == "AstreaAI"[\s\S]*axiomOwnership AstreaAIShortcut[\s\S]*\$oldShortcutName == "Axiom"[\s\S]*\$oldShortcutName == "Astrea"[\s\S]*StrCpy \$oldDesktopLink ""[\s\S]*StrCpy \$oldStartMenuLink ""/);
});

test("both registered upgrade paths stage files before replacing the installation", async () => {
  const {createRequire} = await import("node:module");
  const builder = createRequire(import.meta.resolve("electron-builder"));
  const section = await readFile(builder.resolve("app-builder-lib/templates/nsis/installSection.nsh"), "utf8");
  assert.match(section, /!insertmacro setLinkVars[\s\S]+!ifmacrodef customUpgrade\s+!insertmacro CHECK_APP_RUNNING\s+!else\s+\$\{ifNot\} \$\{UAC_IsInnerInstance\}/);
  assert.match(section, /!insertmacro customUpgrade\s+!else\s+!insertmacro uninstallOldVersion SHELL_CONTEXT[\s\S]*uninstallOldVersion HKEY_CURRENT_USER[\s\S]*!endif\s+SetOutPath/);
  assert.match(section, /installApplicationFiles\s+!ifmacrodef customFinishUpgrade\s+!insertmacro customFinishUpgrade\s+!endif\s+!insertmacro registryAddInstallInfo/);
  const upgrade = include.split("!macro customUpgrade\n")[1].split("!macroend")[0];
  assert.match(upgrade, /SHELL_CONTEXT.*OwnershipUninstallerSHA256[\s\S]*\$R9 == ""[\s\S]*Uninstall Axiom.exe[\s\S]*StdUtils.HashFile[\s\S]*\$R9 != \$R6[\s\S]*Abort[^\n]+\s+\$\{endif\}\s+\$\{endif\}\s+StrCpy \$axiomUpgradeRoot "\$INSTDIR"\s+StrCpy \$INSTDIR "\$PLUGINSDIR\\desktop-upgrade"/);
  assert.match(upgrade, /isDeleteAppData[\s\S]*Abort/);
  assert.doesNotMatch(upgrade, /uninstallOldVersion|WriteRegStr|Delete |Exec/);
  const extract = await readFile(builder.resolve("app-builder-lib/templates/nsis/include/extractAppPackage.nsh"), "utf8");
  assert.match(extract, /IfErrors 0 DoneExtract7za[\s\S]*!insertmacro customCheckExtraction[\s\S]*RetryExtract7za/);
  assert.match(include, /!macro customCheckExtraction\s+\$\{if\} \$axiomUpgradeRoot != ""\s+Abort/);
  assert.match(include, /!macro customUnInstall[\s\S]*isUpdated[\s\S]*Goto axiom_cli_path_done[\s\S]*axiomRemoveLegacyLink/);
  assert.doesNotMatch(upgrade, /HKEY_CURRENT_USER|DeleteReg|Rename |ExecWait/);
  assert.match(include, /!macro customFinishUpgrade[\s\S]*-Action Upgrade[\s\S]*Abort/);
  const target = await readFile(builder.resolve("app-builder-lib/out/targets/nsis/NsisTarget.js"), "utf8");
  assert.match(target, /computeScriptAndSignUninstaller[\s\S]*computeInstallerDefines\(archs, defines.UNINSTALLER_OUT_FILE, defines.UNINSTALLER_ICON\)[\s\S]*executeMakensis/);
  for (const arch of ["ARM64","64"]) {
    assert.ok(include.includes('$packageArch == "' + arch + '"'));
    assert.ok(include.includes('!insertmacro axiomPayload ' + arch));
  }
  assert.match(include, /-InventorySHA256 "\$R4"/);
  assert.match(include, /!ifndef AXIOM_UPGRADE_HOOK\s+!error/);
});

test("assisted upgrades preserve the selected registration before appending the new product name", async () => {
  const {createRequire} = await import("node:module");
  const builder = createRequire(import.meta.resolve("electron-builder"));
  const assisted = await readFile(builder.resolve("app-builder-lib/templates/nsis/assistedInstaller.nsh"), "utf8");
  assert.match(assisted, /Function instFilesPre\s+!ifmacrodef customUpgradeDirectory\s+!insertmacro customUpgradeDirectory\s+!endif\s+\$\{StrContains\}.*APP_FILENAME/);
  assert.match(include, /!macro customUpgradeDirectory[\s\S]*?ReadRegStr \$R0 SHELL_CONTEXT .*InstallLocation"\s+\$\{if\} \$R0 != ""\s+Return/);
  assert.match(include, /!macro customUpgrade\n[\s\S]*?axiomNormalizeInstallDir\s+\$\{if\} \$INSTDIR != \$R6\s+Abort/);
});

test("silent destination selects a single owner before optional elevation", async () => {
  const {createRequire} = await import("node:module");
  const builder = createRequire(import.meta.resolve("electron-builder"));
  const script = await readFile(builder.resolve("app-builder-lib/templates/nsis/installer.nsi"), "utf8");
  assert.match(script, /!insertmacro initMultiUser[\s\S]*!insertmacro customInit[\s\S]*\$hasPerMachineInstallation == "1"[\s\S]*UAC_RunElevated/);
  const init = include.split("!macro customInit")[1].split("!macroend")[0];
  assert.match(init, /\$hasPerMachineInstallation == "1"\s+\$\{andIf\} \$hasPerUserInstallation == "1"\s+!insertmacro GetDParameter/);
  assert.match(init, /\$R5 == \$R6\s+Abort[\s\S]*\$R4 == \$R5\s+StrCpy \$hasPerMachineInstallation "0"\s+!insertmacro setInstallModePerUser/);
  assert.match(init, /\$R4 == \$R6\s+StrCpy \$hasPerUserInstallation "0"\s+!insertmacro setInstallModePerAllUsers\s+\$\{else\}\s+Abort/);
});

test("historical upgrade leaves unrelated files intact and rolls back on a busy program", async t => {
  const {spawnSync} = await import("node:child_process");
  const {createRequire} = await import("node:module");
  const {mkdir, mkdtemp, writeFile, rm, readdir, copyFile, stat} = await import("node:fs/promises");
  const {tmpdir} = await import("node:os");
  const {join} = await import("node:path");
  const {fileURLToPath} = await import("node:url");
  const host = process.platform === "win32" ? "powershell.exe" : "pwsh";
  if (spawnSync(host, ["-NoProfile", "-Command", "exit 0"]).error?.message.includes("ENOENT")) {
    t.skip("PowerShell unavailable");
    return;
  }
  const temp = await mkdtemp(join(tmpdir(), "desktop upgrade "));
  t.after(() => rm(temp, {recursive:true,force:true}));
  const root = join(temp,"Axiom");
  await mkdir(root);
  await writeFile(join(root,"unrelated"),"preserve");
  await writeFile(join(root,"Axiom.exe"),"historical");
  await writeFile(join(root,"Uninstall Axiom.exe"),"do not run");
  await mkdir(join(root,"resources/launchers"),{recursive:true});
  for (const name of ["astreaai.ps1","astrea.ps1","axiomcli.ps1","mine.ps1"]) {
    await writeFile(join(root,"resources/launchers",name),"historical");
  }
  for (const brand of ["Axiom","Astrea"]) {
    const payload = join(temp,brand+" payload");
    await mkdir(join(payload,"resources","bin"),{recursive:true});
    const cli = brand === "Axiom" ? "axiomcli.exe" : "astrea.exe";
    const app = join(payload,brand+".exe");
    const dll = join(payload,"resources/bin/vcruntime140.dll");
    const uninstaller = join(temp,"Uninstall "+brand+".exe");
    const uninstallerIcon = join(temp,brand+"-uninstaller.ico");
    const content = "patched "+brand;
    await mkdir(join(payload,"resources/installer"));
    await writeFile(uninstaller, content);
    await writeFile(uninstallerIcon, "icon-"+brand);
    for (const name of [brand+".exe","resources/app.asar","resources/bin/"+cli,
      "icudtl.dat","resources.pak","ffmpeg.dll","libEGL.dll","libGLESv2.dll",
      "v8_context_snapshot.bin","resources/installer/windows-cli-path.ps1","extra.dat"]) {
      await writeFile(join(payload,name),content);
    }
    const packager = {
      appInfo: {productFilename: brand},
      getTempFile: () => join(temp,brand+".json"),
      computeInstallerDefines: createRequire(import.meta.url)("../scripts/windows-payload.cjs"),
    };
    const inventory = () => packager.computeInstallerDefines(new Map([[1,payload]]),uninstaller,uninstallerIcon);
    await assert.rejects(inventory(),/vcruntime140/);
    await writeFile(dll,content);
    await writeFile(app,"");
    await assert.rejects(inventory(),/Empty Windows binary/);
    await writeFile(app,content);
    const {PAYLOAD_64, PAYLOAD_64_SHA256} = await inventory();
    await copyFile(uninstaller,join(payload,"Uninstall "+brand+".exe"));
    await copyFile(uninstallerIcon,join(payload,"uninstallerIcon.ico"));
    const upgrade = () => spawnSync(host, ["-NoProfile","-ExecutionPolicy","Bypass","-File",
      fileURLToPath(new URL("../build/windows-desktop-ownership.ps1", import.meta.url)),
      "-Action","Upgrade","-Root",root,"-Payload",payload,"-Inventory",PAYLOAD_64,
      "-InventorySHA256",PAYLOAD_64_SHA256], {encoding:"utf8"});
    const snapshot = async () => Promise.all((await readdir(root,{recursive:true})).sort().map(async name =>
      [name, (await stat(join(root,name))).isFile() ? await readFile(join(root,name)) : null]));
    const before = await snapshot();
    for (const [label, file, replacement] of [
      ["zero-byte executable",app,""],
      ["omitted runtime DLL",dll,null],
      ["same-size corruption",join(payload,"extra.dat"),"x".repeat(content.length)],
    ] as const) {
      await t.test(brand+" rejects "+label+" before replacement", async () => {
        if (replacement === null) await rm(file);
        else await writeFile(file,replacement);
        const failed = upgrade();
        assert.notEqual(failed.status,0);
        assert.match(failed.stderr,/payload mismatch|Missing payload/i);
        assert.deepEqual(await snapshot(),before);
        await writeFile(file,content);
      });
    }
    const original = await readFile(PAYLOAD_64,"utf8");
    await writeFile(PAYLOAD_64,original+" ");
    assert.match(upgrade().stderr,/Invalid Windows payload inventory/);
    assert.deepEqual(await snapshot(),before);
    await writeFile(PAYLOAD_64,original);
    if (brand === "Astrea") {
      // The last legacy file cannot be retired, after all payload files were copied.
      const blocked = join(root, "Uninstall Axiom.exe");
      await rm(blocked);
      await mkdir(blocked);
      assert.notEqual(upgrade().status,0);
      assert.equal(await readFile(join(root,"Axiom.exe"),"utf8"),"patched Axiom");
      assert.equal(await readFile(join(root,"resources/app.asar"),"utf8"),"patched Axiom");
      assert.ok(!(await readdir(root)).includes("Astrea.exe"));
      assert.equal(await readFile(join(root,"resources/bin/axiomcli.exe"),"utf8"),"patched Axiom");
      assert.equal((await readdir(join(root,"resources/launchers"))).length,4);
      await rm(blocked,{recursive:true});
      await writeFile(blocked,"patched Axiom");
    }
    // An earlier terminal update had to leave its running launcher's old file.
    const left = join(root,"resources/launchers/astrea.exe.previous-"+"0a".repeat(16));
    await writeFile(left,"launcher");
    const result = upgrade();
    assert.equal(result.status,0,result.stderr);
    assert.equal(await readFile(join(root,brand+".exe"),"utf8"),"patched "+brand);
    assert.equal(await readFile(join(root,"uninstallerIcon.ico"),"utf8"),"icon-"+brand);
    assert.equal(await readFile(join(root,"unrelated"),"utf8"),"preserve");
    // A same-brand retry must roll back every overwritten file on late failure.
    const blocked = join(root,"resources/bin",cli);
    await rm(blocked);
    await mkdir(blocked);
    await writeFile(join(root,brand+".exe"),"previous executable");
    assert.notEqual(upgrade().status,0);
    assert.equal(await readFile(join(root,brand+".exe"),"utf8"),"previous executable");
    await writeFile(join(root,brand+".exe"),content);
    assert.equal(await readFile(join(root,"Uninstall "+brand+".exe"),"utf8"),"patched "+brand);
    await rm(blocked,{recursive:true});
    await writeFile(blocked,"patched "+brand);
    assert.ok(!(await readdir(root,{recursive:true})).some(name=>name.includes(".previous-")));
  }
  assert.ok(!(await readdir(root)).some(name=>name.endsWith("Axiom.exe")));
  // Old installations keep the broken PowerShell commands unless the upgrade removes them.
  assert.deepEqual(await readdir(join(root,"resources/launchers")),["mine.ps1"]);
});

test("the historical VM check selects the actual silent installer scopes", async () => {
  const { createRequire } = await import("node:module");
  const builder = createRequire(import.meta.resolve("electron-builder"));
  const init = await readFile(builder.resolve("app-builder-lib/templates/nsis/assistedInstaller.nsh"), "utf8");
  const check = await readFile(new URL("../scripts/verify-windows-install.ps1", import.meta.url), "utf8");
  for (const scope of ["/allusers", "/currentuser"]) {
    assert.ok(init.includes('${GetOptions} $R0 "' + scope + '" $R1'));
    assert.ok(check.includes("'" + scope + "'"));
  }
  assert.match(check, /Invoke-Installer \$HistoricalInstaller @\('\/S',\$scope,[\s\S]*Invoke-Installer \$next @\('\/S',\$scope\)/);
  assert.ok(check.includes("Programs\\AxiomCLI\\bin\\axiomcli.exe"));
  assert.match(check, /if \(\$sibling.HasExited\).*Upgrade killed the sibling CLI/);
});
