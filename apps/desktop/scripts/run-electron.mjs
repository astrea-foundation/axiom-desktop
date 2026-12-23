import { execFileSync, spawn } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { setLinuxDesktopIdentity } from "./desktop-identity.mjs";
import { electronLaunch } from "./launch-environment.mjs";

const entry = fileURLToPath(import.meta.url);
const { target, args, env } = electronLaunch(process.argv.slice(2), process.env, process.execPath, entry);
const require = createRequire(import.meta.url);
setLinuxDesktopIdentity(env, process.platform);

function packageBinary(packageName) {
  const packagePath = require.resolve(`${packageName}/package.json`);
  const manifest = JSON.parse(readFileSync(packagePath, "utf8"));
  const bin = typeof manifest.bin === "string" ? manifest.bin : manifest.bin?.[packageName];
  if (!bin) throw new Error(`${packageName} does not declare a CLI binary`);
  return join(dirname(packagePath), bin);
}

function electronBinary() {
  const packagePath = require.resolve("electron/package.json");
  const electronDir = dirname(packagePath);
  const relative = readFileSync(join(electronDir, "path.txt"), "utf8").trim();
  const binary = join(electronDir, "dist", relative);
  if (!relative || !existsSync(binary)) throw new Error("Electron binary is missing. Re-run pnpm install.");
  return binary;
}

let command;
let commandArgs;
if (target === "staging") {
  env.AXIOM_AUTH_URL = "https://auth-staging.ai.astrea.systems";
  env.AXIOM_BASE_URL = "https://api-staging.ai.astrea.systems";
  env.AXIOM_DESKTOP_STAGING_PROFILE = "1";
  command = process.execPath;
  commandArgs = [packageBinary("electron-vite"), ...args];
} else if (target === "vite") {
  command = process.execPath;
  commandArgs = [packageBinary("electron-vite"), ...args];
} else if (target === "electron") {
  command = electronBinary();
  commandArgs = args;
} else {
  throw new Error("usage: run-electron.mjs <vite|electron|staging> [...arguments]");
}

for (const stream of [process.stdout, process.stderr]) {
  stream?.on("error", (error) => {
    if (error?.code === "EIO" || error?.code === "EPIPE") return;
    throw error;
  });
}

const child = spawn(command, commandArgs, {
  cwd: dirname(dirname(entry)),
  env,
  stdio: "inherit",
  windowsHide: false,
  shell: false,
});

function descendantPids(rootPid) {
  if (process.platform === "win32" || !Number.isInteger(rootPid) || rootPid <= 0) return [];
  const seen = new Set();
  const queue = [rootPid];
  while (queue.length > 0) {
    const pid = queue.shift();
    let output = "";
    try {
      output = execFileSync("pgrep", ["-P", String(pid)], { encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] });
    } catch {
      continue;
    }
    for (const line of output.split(/\s+/)) {
      const childPid = Number(line);
      if (Number.isInteger(childPid) && childPid > 0 && !seen.has(childPid)) {
        seen.add(childPid);
        queue.push(childPid);
      }
    }
  }
  return [...seen];
}

function signalProcessTree(pid, signal) {
  for (const descendant of descendantPids(pid)) {
    try { process.kill(descendant, signal); } catch { /* already exited */ }
  }
  try { process.kill(pid, signal); } catch { /* already exited */ }
}

const forwardSignals = process.platform === "win32" ? ["SIGINT", "SIGTERM"] : ["SIGINT", "SIGTERM", "SIGHUP"];
for (const signal of forwardSignals) {
  process.on(signal, () => {
    if (child.pid && child.exitCode === null && child.signalCode === null) {
      signalProcessTree(child.pid, signal);
    }
  });
}

child.once("error", (error) => {
  console.error(error instanceof Error ? error.message : String(error));
  process.exitCode = 1;
});
child.once("exit", (code, signal) => {
  if (signal) {
    process.exitCode = 1;
  } else {
    process.exitCode = code ?? 1;
  }
});
