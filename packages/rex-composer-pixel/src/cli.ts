#!/usr/bin/env bun
import { execFileSync, spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { activeDirFor, isActiveComposer, registerActive } from "./active";
import { defaultHistoryFile } from "./history";
import {
  isComposerProcess,
  isExecutableFile,
  RexCliTransport,
  type ConfirmMode,
  type Modes,
  type ProcessReply,
} from "./rex";
import { startBridgeServer } from "./server";

const VERSION = "0.1.0";

const HELP_TEXT = `rex-composer-pixel v${VERSION}

Usage:
  rex-composer-pixel open --target <block> --session <id> [options]
  rex-composer-pixel serve --target <block> --session <id> [--port <n>] [options]
  rex-composer-pixel setup
  rex-composer-pixel --help | --version

Commands:
  open    Open the PixelGUI Liquid Glass composer for <target> in <session>
  serve   Start the loopback HTTP/SSE bridge and print { url, token, port } JSON
  setup   Install @zenbu-labs/pixel Electron runtime into ~/.local/share/rex-pixel

Options:
  --target <block>        Target Rex block ID (block:<uuid>)
  --session <id>          Rex session ID (session:<uuid>)
  --after <close|stay>    What to do after send (default: close)
  --confirm <mode>        auto | always | never (default: auto)
  --enter-delay-ms <n>    Delay between paste and Enter in ms (default: 80)
  --no-enter              Default to Paste-only instead of Send + Enter
  --transparent           Enable transparent PixelGUI WebView window
  --theme <name>          Theme preset name (e.g. tokyo-night, dark, light)
  --history-file <path>   Override composer history JSONL file path
  --no-history            Do not read or write composer history
  --agent <name>          Extra process name to treat as an agent (repeatable)
  --port <n>              Port for "serve" mode (default: 0 / ephemeral)
  -h, --help              Show this help message
  -v, --version           Show version
`;

export interface ParsedArgs {
  command: "open" | "serve" | "setup" | "help" | "version";
  target?: string;
  session?: string;
  after: "close" | "stay";
  confirm: ConfirmMode;
  enterDelayMs: number;
  enter: boolean;
  transparent: boolean;
  theme?: string;
  historyFile?: string;
  noHistory: boolean;
  extraAgents: string[];
  port: number;
}

/** Digits only. `Number` also takes "", " ", "0x10" and "1e3". */
function parseCount(raw: string): number {
  return /^\d+$/.test(raw) ? Number(raw) : Number.NaN;
}

/** As in src/main.rs, so a mistyped ID fails here and not at the first send. */
function checkRexId(raw: string, prefix: string, flag: string): void {
  if (!raw.startsWith(prefix)) {
    throw new Error(`${flag} must start with "${prefix}" (got ${JSON.stringify(raw)})`);
  }
  if (!/^[^\s\x00-\x1f\x7f]+$/.test(raw.slice(prefix.length))) {
    throw new Error(`${flag} has an invalid identifier (got ${JSON.stringify(raw)})`);
  }
}

export function parseCliArgs(argv: string[]): ParsedArgs {
  const defaults: ParsedArgs = {
    command: "help",
    after: "close",
    confirm: "auto",
    enterDelayMs: 80,
    enter: true,
    transparent: false,
    noHistory: false,
    extraAgents: [],
    port: 0,
  };

  if (argv.length === 0 || argv.includes("--help") || argv.includes("-h")) {
    return { ...defaults, command: "help" };
  }
  if (argv.includes("--version") || argv.includes("-v")) {
    return { ...defaults, command: "version" };
  }

  const cmd = argv[0];
  if (cmd === "setup") {
    return { ...defaults, command: "setup" };
  }
  if (cmd !== "open" && cmd !== "serve") {
    throw new Error(`Unknown command "${cmd}". Run "rex-composer-pixel --help" for usage.`);
  }

  const parsed: ParsedArgs = { ...defaults, command: cmd, extraAgents: [] };

  for (let i = 1; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--target") {
      if (i + 1 >= argv.length) throw new Error("--target requires a block ID.");
      parsed.target = argv[++i];
    } else if (arg === "--session") {
      if (i + 1 >= argv.length) throw new Error("--session requires a session ID.");
      parsed.session = argv[++i];
    } else if (arg === "--after") {
      if (i + 1 >= argv.length) throw new Error("--after requires 'close' or 'stay'.");
      const val = argv[++i];
      if (val !== "close" && val !== "stay") {
        throw new Error(`Invalid --after value: ${val}`);
      }
      parsed.after = val;
    } else if (arg === "--confirm") {
      if (i + 1 >= argv.length) throw new Error("--confirm requires 'auto', 'always', or 'never'.");
      const val = argv[++i];
      if (val !== "auto" && val !== "always" && val !== "never") {
        throw new Error(`Invalid --confirm value: ${val}`);
      }
      parsed.confirm = val;
    } else if (arg === "--enter-delay-ms") {
      if (i + 1 >= argv.length) throw new Error("--enter-delay-ms requires a number.");
      const val = parseCount(argv[++i]);
      if (!Number.isInteger(val) || val < 0) {
        throw new Error(`Invalid --enter-delay-ms: ${argv[i]}`);
      }
      parsed.enterDelayMs = val;
    } else if (arg === "--no-enter") {
      parsed.enter = false;
    } else if (arg === "--transparent") {
      parsed.transparent = true;
    } else if (arg === "--theme") {
      if (i + 1 >= argv.length) throw new Error("--theme requires a theme name.");
      parsed.theme = argv[++i];
    } else if (arg === "--history-file") {
      if (i + 1 >= argv.length) throw new Error("--history-file requires a path.");
      parsed.historyFile = path.resolve(argv[++i]);
    } else if (arg === "--no-history") {
      parsed.noHistory = true;
    } else if (arg === "--agent") {
      if (i + 1 >= argv.length) throw new Error("--agent requires a process name.");
      parsed.extraAgents.push(argv[++i]);
    } else if (arg === "--port") {
      if (i + 1 >= argv.length) throw new Error("--port requires a port number.");
      const val = parseCount(argv[++i]);
      if (!Number.isInteger(val) || val < 0 || val > 65535) {
        throw new Error(`Invalid port: ${argv[i]}`);
      }
      parsed.port = val;
    } else {
      throw new Error(`Unknown option: ${arg}`);
    }
  }

  if (!parsed.target) {
    throw new Error(`Missing --target <block> for "${cmd}".`);
  }
  if (!parsed.session) {
    throw new Error(`Missing --session <id> for "${cmd}".`);
  }
  checkRexId(parsed.target, "block:", "--target");
  checkRexId(parsed.session, "session:", "--session");

  return parsed;
}

function findDirUpwards(
  startDir: string,
  predicate: (dir: string) => boolean,
  visited?: Set<string>,
): string | null {
  let dir = path.resolve(startDir);
  while (true) {
    if (visited) {
      if (visited.has(dir)) return null;
      visited.add(dir);
    }
    if (predicate(dir)) return dir;
    const parent = path.dirname(dir);
    if (parent === dir) return null;
    dir = parent;
  }
}

export function getPixelBootstrapDir(): string {
  const dataHome = process.env.XDG_DATA_HOME || path.join(os.homedir(), ".local", "share");
  return path.join(dataHome, "rex-pixel");
}

export function getLegacyPixelBootstrapDir(): string {
  const dataHome = process.env.XDG_DATA_HOME || path.join(os.homedir(), ".local", "share");
  return path.join(dataHome, "rat-chat", "pixel");
}

export function findPixelPackageDir(
  searchRoots: string[] = [path.dirname(process.execPath), import.meta.dir, process.cwd()],
  exists: (p: string) => boolean = fs.existsSync,
): string {
  if (process.env.PIXEL_PACKAGE_DIR) {
    return path.resolve(process.env.PIXEL_PACKAGE_DIR);
  }
  const visitedDirs = new Set<string>();
  const checkedPkgs = new Set<string>();
  const checkPkg = (pkgDir: string): boolean => {
    const resolved = path.resolve(pkgDir);
    if (checkedPkgs.has(resolved)) return false;
    checkedPkgs.add(resolved);
    return exists(path.join(pkgDir, "dist", "bootstrap.js"));
  };
  for (const start of searchRoots) {
    const found = findDirUpwards(
      start,
      (dir) => checkPkg(path.join(dir, "node_modules", "@zenbu-labs", "pixel")),
      visitedDirs,
    );
    if (found) {
      return path.join(found, "node_modules", "@zenbu-labs", "pixel");
    }
  }

  const extraCandidates = [
    path.join(getPixelBootstrapDir(), "node_modules", "@zenbu-labs", "pixel"),
    path.join(getLegacyPixelBootstrapDir(), "node_modules", "@zenbu-labs", "pixel"),
    path.join(os.homedir(), ".bun", "install", "global", "node_modules", "@zenbu-labs", "pixel"),
    "/opt/homebrew/lib/node_modules/@zenbu-labs/pixel",
    "/usr/local/lib/node_modules/@zenbu-labs/pixel",
  ];
  for (const candidate of extraCandidates) {
    if (checkPkg(candidate)) {
      return candidate;
    }
  }

  throw new Error(
    "Could not locate @zenbu-labs/pixel runtime. Run `rex-composer-pixel setup` or set PIXEL_PACKAGE_DIR / PIXEL_ELECTRON_APP.",
  );
}

function runSetup(): number {
  const dir = getPixelBootstrapDir();
  fs.mkdirSync(dir, { recursive: true });
  const manifestPath = path.join(dir, "package.json");
  if (!fs.existsSync(manifestPath)) {
    fs.writeFileSync(
      manifestPath,
      JSON.stringify(
        {
          name: "rex-pixel-runtime",
          private: true,
          trustedDependencies: ["@zenbu-labs/pixel"],
        },
        null,
        2,
      ) + "\n",
      "utf8",
    );
  }
  process.stdout.write(`Installing @zenbu-labs/pixel runtime into ${dir}...\n`);
  const res = spawnSync("bun", ["add", "@zenbu-labs/pixel"], {
    cwd: dir,
    stdio: "inherit",
  });
  if (res.status !== 0) {
    return res.status ?? 1;
  }
  const postinstall = path.join(dir, "node_modules", "@zenbu-labs", "pixel", "scripts", "postinstall.mjs");
  const marker = path.join(dir, "node_modules", "@zenbu-labs", "pixel", "electron", "dist", ".zenbu-electron-sha256");
  if (fs.existsSync(postinstall) && !fs.existsSync(marker)) {
    const postRes = spawnSync("node", [postinstall], { cwd: dir, stdio: "inherit" });
    if (postRes.status !== 0) {
      return postRes.status ?? 1;
    }
  }
  process.stdout.write("PixelGUI runtime is ready.\n");
  return 0;
}

function resolveAppExecutable(appPath: string): string {
  if (!appPath.endsWith(".app")) {
    if (!fs.existsSync(appPath)) {
      throw new Error(`PIXEL_ELECTRON_APP does not exist: ${appPath}`);
    }
    return appPath;
  }
  const plist = path.join(appPath, "Contents", "Info.plist");
  let executableName: string;
  try {
    executableName = execFileSync(
      "plutil",
      ["-extract", "CFBundleExecutable", "raw", "-o", "-", plist],
      { encoding: "utf8" },
    ).trim();
  } catch {
    throw new Error(`Invalid .app bundle (missing CFBundleExecutable in ${plist}).`);
  }
  const bin = path.join(appPath, "Contents", "MacOS", executableName);
  if (!fs.existsSync(bin)) {
    throw new Error(`Electron executable not found inside bundle: ${bin}`);
  }
  return bin;
}

function resolveElectronBinary(pixelPkgDir: string): string {
  const override = process.env.PIXEL_ELECTRON_APP;
  if (override) {
    return resolveAppExecutable(override);
  }
  const distDir = path.join(pixelPkgDir, "electron", "dist");
  const marker = path.join(distDir, ".zenbu-electron-sha256");
  const bin =
    process.platform === "darwin"
      ? path.join(distDir, "Electron.app", "Contents", "MacOS", "pixel")
      : path.join(distDir, "pixel");

  if (!fs.existsSync(marker) || !fs.existsSync(bin)) {
    throw new Error(
      `PixelGUI Electron binary is not installed at ${distDir}.\n` +
        `Run \`node ${path.join(pixelPkgDir, "scripts", "postinstall.mjs")}\` or set PIXEL_ELECTRON_APP=/path/to/Electron.app.`,
    );
  }
  return bin;
}

export function findJsRuntime(
  env: {
    pathEnv?: string;
    home?: string;
    exists?: (p: string) => boolean;
  } = {},
): string | null {
  const exists = env.exists ?? isExecutableFile;
  const seen = new Set<string>();
  const check = (candidate: string): boolean => {
    const normalized = path.normalize(candidate);
    if (seen.has(normalized)) return false;
    seen.add(normalized);
    return exists(candidate);
  };

  const pathEntries = (env.pathEnv ?? process.env.PATH ?? "").split(path.delimiter).filter(Boolean);
  for (const name of ["bun", "node"]) {
    for (const dir of pathEntries) {
      const candidate = path.join(dir, name);
      if (check(candidate)) {
        return candidate;
      }
    }
  }

  const home = env.home ?? os.homedir();
  const fallbacks = [
    path.join(home, ".bun", "bin", "bun"),
    "/opt/homebrew/bin/bun",
    "/opt/homebrew/bin/node",
    "/usr/local/bin/node",
    path.join(home, ".local", "share", "mise", "shims", "bun"),
    path.join(home, ".local", "share", "mise", "shims", "node"),
  ];
  for (const candidate of fallbacks) {
    if (check(candidate)) {
      return candidate;
    }
  }

  return null;
}

export function resolvePixelBinPath(pixelPkgDir: string): string | null {
  const binPath = path.join(pixelPkgDir, "dist", "bin.js");
  return fs.existsSync(binPath) ? binPath : null;
}

function resolvePixelAppEntry(): string {
  const candidates = [
    path.join(path.dirname(process.execPath), "pixel-app.js"),
    path.resolve(import.meta.dir, "../dist/pixel-app.js"),
    path.resolve(process.cwd(), "dist/pixel-app.js"),
  ];
  const seen = new Set<string>();
  for (const candidate of candidates) {
    const resolved = path.resolve(candidate);
    if (seen.has(resolved)) continue;
    seen.add(resolved);
    if (fs.existsSync(candidate)) return candidate;
  }
  throw new Error(
    "Could not find dist/pixel-app.js. Run `bun run build` in packages/rex-composer-pixel first.",
  );
}

async function runPixelHost(
  bridgeUrl: string,
  transparent: boolean,
  theme?: string,
  onSpawned?: (killFn: () => void) => void,
): Promise<number> {
  const pixelPkgDir = findPixelPackageDir();
  const entry = resolvePixelAppEntry();

  const env: Record<string, string | undefined> = {
    ...process.env,
    REX_COMPOSER_BRIDGE_URL: bridgeUrl,
    REX_COMPOSER_TRANSPARENT: transparent ? "1" : "0",
    ...(theme ? { REX_COMPOSER_THEME: theme } : {}),
  };
  delete env.ELECTRON_RUN_AS_NODE;

  const extraArgs = [
    "--url",
    bridgeUrl,
    ...(transparent ? ["--transparent"] : []),
    ...(theme ? ["--theme", theme] : []),
  ];
  const pixelBin = resolvePixelBinPath(pixelPkgDir);
  const jsRuntime = findJsRuntime();

  if (pixelBin && jsRuntime) {
    const child = spawn(jsRuntime, [pixelBin, entry, "--", ...extraArgs], {
      stdio: "inherit",
      env,
    });

    onSpawned?.(() => {
      if (!child.killed) {
        child.kill("SIGTERM");
      }
    });

    return new Promise<number>((resolve, reject) => {
      child.on("error", (err) => reject(err));
      child.on("close", (code, signal) => {
        resolve(code ?? (signal ? 128 : 0));
      });
    });
  }

  const electronBin = resolveElectronBinary(pixelPkgDir);
  const bootstrap = path.join(pixelPkgDir, "dist", "bootstrap.js");

  if (process.stdin.isTTY && !env.PIXEL_TTY) {
    try {
      const ttyPath = execFileSync("tty", {
        stdio: ["inherit", "pipe", "ignore"],
        encoding: "utf8",
      }).trim();
      if (ttyPath.startsWith("/dev/")) {
        env.PIXEL_TTY = ttyPath;
      }
    } catch {
      // ignore tty detection failures
    }
  }

  const stateHome = process.env.XDG_STATE_HOME || path.join(os.homedir(), ".local", "state");
  const logPath = path.join(stateHome, "pixel", "logs", "rex-composer-pixel.stderr.log");
  fs.mkdirSync(path.dirname(logPath), { recursive: true });
  const stderrFd = fs.openSync(logPath, "a");
  let stderrClosed = false;
  const closeStderr = () => {
    if (stderrClosed) return;
    stderrClosed = true;
    try {
      fs.closeSync(stderrFd);
    } catch {
      // ignore
    }
  };

  let child;
  try {
    child = spawn(electronBin, [bootstrap, entry, ...extraArgs], {
      stdio: ["inherit", "inherit", stderrFd],
      env,
    });
  } catch (err) {
    closeStderr();
    throw err;
  }

  onSpawned?.(() => {
    if (!child.killed) {
      child.kill("SIGTERM");
    }
  });

  return new Promise<number>((resolve, reject) => {
    child.on("error", (err) => {
      closeStderr();
      reject(err);
    });
    child.on("close", (code, signal) => {
      closeStderr();
      resolve(code ?? (signal ? 128 : 0));
    });
  });
}

async function main(): Promise<number> {
  const parsed = parseCliArgs(process.argv.slice(2));
  if (parsed.command === "help") {
    process.stdout.write(HELP_TEXT);
    return 0;
  }
  if (parsed.command === "version") {
    process.stdout.write(`rex-composer-pixel ${VERSION}\n`);
    return 0;
  }
  if (parsed.command === "setup") {
    return runSetup();
  }

  const target = parsed.target!;
  const session = parsed.session!;

  if (parsed.command === "open" && process.env.REX_BLOCK === target) {
    throw new Error(`target ${target} is this composer's own pane`);
  }

  const transport = new RexCliTransport(session, target);
  let initialProcessReply: ProcessReply | undefined;
  let initialModes: Modes | undefined;
  if (parsed.command === "open") {
    // macOS `login` can hide the composer's name in `process`, so look for the
    // marker a running composer leaves too. Checking the local marker first
    // avoids spawning `rex` at all when a live composer owns `target`.
    const activeDir = activeDirFor(parsed.historyFile ?? defaultHistoryFile());
    if (isActiveComposer(activeDir, target)) {
      throw new Error(
        `target ${target} is another rex-composer; run the action from the pane you want to type into`,
      );
    }
    const [proc, modes] = await Promise.all([
      transport.process().catch(() => ({})),
      transport.modes().catch(() => ({ bracketedPaste: false })),
    ]);
    if (isComposerProcess(proc)) {
      throw new Error(
        `target ${target} is another rex-composer; run the action from the pane you want to type into`,
      );
    }
    initialProcessReply = proc;
    initialModes = modes;
    if (process.env.REX_BLOCK) {
      const release = registerActive(activeDir, process.env.REX_BLOCK);
      // Every way out below ends in `process.exit`.
      process.on("exit", release);
    }
  }

  let killHost: (() => void) | null = null;

  const bridge = await startBridgeServer({
    transport,
    session,
    target,
    after: parsed.after,
    confirm: parsed.confirm,
    enter: parsed.enter,
    enterDelayMs: parsed.enterDelayMs,
    transparent: parsed.transparent,
    extraAgents: parsed.extraAgents,
    historyFile: parsed.historyFile,
    noHistory: parsed.noHistory,
    port: parsed.port,
    initialProcessReply,
    initialModes,
    onRequestClose: () => {
      killHost?.();
    },
  });

  const shutdown = () => {
    bridge.stop(true);
    killHost?.();
  };

  process.on("SIGINT", () => {
    shutdown();
    process.exit(130);
  });
  // The pane was closed
  process.on("SIGHUP", () => {
    shutdown();
    process.exit(129);
  });
  process.on("SIGTERM", () => {
    shutdown();
    process.exit(143);
  });

  if (parsed.command === "serve") {
    process.stdout.write(
      JSON.stringify({ url: bridge.url, token: bridge.token, port: bridge.port }) + "\n",
    );
    await new Promise(() => {
      // Keep running until SIGINT / SIGTERM
    });
    return 0;
  }

  try {
    return await runPixelHost(bridge.url, parsed.transparent, parsed.theme, (fn) => {
      killHost = fn;
    });
  } finally {
    shutdown();
  }
}

if (import.meta.main) {
  main().then(
    (code) => process.exit(code),
    (err) => {
      process.stderr.write(`Error: ${err instanceof Error ? err.message : String(err)}\n`);
      process.exit(1);
    },
  );
}
