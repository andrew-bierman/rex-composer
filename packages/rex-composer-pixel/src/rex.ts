import { spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

export interface ProcInfo {
  /** Only compared, never read as a number. */
  pid?: unknown;
  name?: string | null;
  argv0?: string | null;
  script?: string | null;
  cwd?: string | null;
}

export interface ProcessReply {
  child?: ProcInfo | null;
  foreground?: ProcInfo | null;
  home?: string | null;
}

export interface Modes {
  bracketedPaste: boolean;
}

export type TargetKind = "shell" | "agent" | "other" | "unknown";

export interface TargetInfo {
  kind: TargetKind;
  agentName?: string;
  name: string;
  cwd: string | null;
  home: string | null;
  /**
   * As in src/target.rs: the foreground shell was started by the pane's own
   * shell. With bracketed paste off that is usually a script waiting on
   * `read`, not a prompt, and Rex on Linux names no `script` for it.
   */
  subshell: boolean;
}

export type ConfirmMode = "auto" | "always" | "never";

export interface SendPlan {
  text: string;
  enter: boolean;
  confirm: string | null;
  stripped: number;
}

export interface RexTransport {
  process(): Promise<ProcessReply>;
  modes(): Promise<Modes>;
  paste(text: string): Promise<void>;
  pressEnter(): Promise<void>;
  focusOrigin(): Promise<void>;
}

const SHELLS = new Set(["bash", "zsh", "fish", "sh", "dash", "ksh", "nu", "xonsh", "elvish"]);
// Linux cuts process names to 15 bytes, hence "rex-composer-pi".
const COMPOSERS = new Set(["rex-composer", "rex-composer-pixel", "rex-composer-pi"]);
export const DEFAULT_AGENTS = ["claude", "codex", "gemini", "opencode", "agy"];
const JS_RUNTIMES = new Set(["node", "bun", "deno"]);

function basename(filePath: string): string {
  const idx = filePath.lastIndexOf("/");
  return idx >= 0 ? filePath.slice(idx + 1) : filePath;
}

function stem(filePath: string): string {
  const base = basename(filePath).toLowerCase();
  const dot = base.lastIndexOf(".");
  return dot > 0 ? base.slice(0, dot) : base;
}

function inAgentPackage(script: string, agent: string): boolean {
  const parts = script.split("/");
  const i = parts.lastIndexOf("node_modules");
  if (i < 0) return false;
  for (let j = i + 1; j < parts.length - 1; j += 1) {
    const d = parts[j].toLowerCase();
    if (d === agent || d === `${agent}-code` || d === `${agent}-cli`) {
      return true;
    }
  }
  return false;
}

function matchAgent(p: ProcInfo, agents: string[]): string | undefined {
  for (const field of [p.name, p.argv0]) {
    if (!field) continue;
    const t = stem(field);
    const found = agents.find((a) => a === t);
    if (found) return found;
  }
  const interpRaw = p.name ?? p.argv0;
  if (!interpRaw) return undefined;
  const interp = stem(interpRaw);
  if (!JS_RUNTIMES.has(interp)) return undefined;
  const script = p.script;
  if (!script) return undefined;
  const s = stem(script);
  return agents.find((a) => a === s || inAgentPackage(script, a));
}

function isShell(p: ProcInfo): boolean {
  return SHELLS.has(stem((p.name ?? p.argv0 ?? "").replace(/^-+/, "")));
}

export function isComposerProcess(reply: ProcessReply): boolean {
  for (const proc of [reply.foreground, reply.child]) {
    if (!proc) continue;
    for (const field of [proc.name, proc.argv0]) {
      if (!field) continue;
      const cleaned = stem(field.replace(/^-+/, ""));
      if (COMPOSERS.has(cleaned)) {
        return true;
      }
    }
  }
  return false;
}

export function classifyTarget(reply: ProcessReply, extraAgents: string[] = []): TargetInfo {
  const agents = [...DEFAULT_AGENTS, ...extraAgents.map((a) => a.toLowerCase())];
  const proc = reply.foreground ?? reply.child;
  if (!proc) {
    return { kind: "unknown", name: "?", cwd: null, home: reply.home ?? null, subshell: false };
  }
  const nameRaw = proc.name ?? proc.argv0 ?? "?";
  const name = basename(nameRaw.replace(/^-+/, ""));
  const cwd = proc.cwd ?? reply.child?.cwd ?? null;
  const home = reply.home ?? null;

  // As in src/target.rs: a shell running a script is neither a prompt nor an
  // agent. It may be waiting for a password.
  const shell = isShell(proc);
  // macOS `login` wraps the pane's shell. It is not a shell itself, so the
  // login shell under it does not count as started by another one.
  if (shell || stem(name) === "login") {
    const child = reply.child;
    const subshell =
      shell &&
      child != null &&
      isShell(child) &&
      child.pid != null &&
      proc.pid != null &&
      child.pid !== proc.pid;
    return { kind: proc.script ? "other" : "shell", name, cwd, home, subshell };
  }
  const agent = matchAgent(proc, agents);
  if (agent) {
    return { kind: "agent", agentName: agent, name: agent, cwd, home, subshell: false };
  }
  return { kind: "other", name, cwd, home, subshell: false };
}

/**
 * Whether an answer or an Enter meant for `asked` still fits the target. The
 * question may have been open for a while: a password meant for `sudo` must
 * not reach the shell that replaced it.
 */
export function sameTarget(asked: TargetInfo, now: TargetInfo): boolean {
  return asked.kind === now.kind && asked.name === now.name;
}

export function samePlan(a: SendPlan, b: SendPlan): boolean {
  return a.text === b.text && a.enter === b.enter && a.confirm === b.confirm && a.stripped === b.stripped;
}

export function displayCwd(cwd: string | null, home: string | null): string {
  if (!cwd) return "?";
  if (home && cwd === home) return "~";
  if (home && cwd.startsWith(`${home}/`)) return `~${cwd.slice(home.length)}`;
  return cwd;
}

export function isExecutableFile(filePath: string): boolean {
  try {
    if (!fs.statSync(filePath).isFile()) return false;
    fs.accessSync(filePath, fs.constants.X_OK);
    return true;
  } catch {
    return false;
  }
}

export function resolveRexBin(
  bin = "rex",
  env: {
    rexBinDir?: string;
    pathEnv?: string;
    home?: string;
    exists?: (p: string) => boolean;
  } = {},
): string {
  if (!bin || bin.includes("/") || bin.includes(path.sep)) {
    return bin;
  }
  const exists = env.exists ?? isExecutableFile;
  const rexBinDir = env.rexBinDir ?? process.env.REX_BIN_DIR;
  if (rexBinDir) {
    const candidate = path.join(rexBinDir, bin);
    if (exists(candidate)) return candidate;
  }
  const pathEnv = env.pathEnv ?? process.env.PATH ?? "";
  for (const dir of pathEnv.split(path.delimiter)) {
    if (!dir) continue;
    const candidate = path.join(dir, bin);
    if (exists(candidate)) return candidate;
  }
  const home = env.home ?? process.env.HOME ?? os.homedir();
  const fallbacks: string[] = [];
  if (home) {
    fallbacks.push(path.join(home, ".local", "bin", bin));
    if (process.platform === "darwin") {
      fallbacks.push(
        path.join(
          home,
          "Library",
          "Application Support",
          "com.superlogical.rex",
          "RexServer",
          "Versions",
          "Current",
          "Rex Server.app",
          "Contents",
          "MacOS",
          bin,
        ),
      );
    }
  }
  fallbacks.push(path.join("/opt/homebrew/bin", bin));
  fallbacks.push(path.join("/usr/local/bin", bin));
  for (const candidate of fallbacks) {
    if (exists(candidate)) return candidate;
  }
  return bin;
}

// C0 controls other than \n (0x0a) and \t (0x09), plus DEL (0x7f) and C1 (0x80-0x9f).
// biome-ignore lint/suspicious/noControlCharactersInRegex: intentional terminal control stripping
const DISALLOWED_CONTROL_TEST_RE = /[\x00-\x08\x0b\x0c\x0e-\x1f\x7f-\x9f]/;
// biome-ignore lint/suspicious/noControlCharactersInRegex: intentional terminal control stripping
const DISALLOWED_CONTROL_GLOBAL_RE = /[\x00-\x08\x0b\x0c\x0e-\x1f\x7f-\x9f]/g;

/**
 * Remove ESC and every other C0 control character except `\n` and `\t`,
 * plus DEL (0x7f) and C1 controls (0x80-0x9f).
 */
export function sanitize(text: string): { clean: string; removed: number } {
  if (!DISALLOWED_CONTROL_TEST_RE.test(text)) {
    return { clean: text, removed: 0 };
  }
  let removed = 0;
  const clean = text.replace(DISALLOWED_CONTROL_GLOBAL_RE, () => {
    removed += 1;
    return "";
  });
  return { clean, removed };
}

export function normalize(text: string): string | null {
  const unified = text.replaceAll("\r\n", "\n").replaceAll("\r", "\n");
  const kept = unified.trimEnd();
  if (kept.length === 0) return null;
  // `dir\ ` ends in an escaped space. Without the space, the backslash would
  // escape the Enter instead.
  const escapes = kept.length - kept.replace(/\\+$/, "").length;
  return escapes % 2 === 1 && unified[kept.length] === " " ? `${kept} ` : kept;
}

export function planSend(
  rawText: string,
  target: TargetInfo,
  modes: Modes,
  mode: ConfirmMode,
  enter: boolean,
): SendPlan | null {
  const firstNorm = normalize(rawText);
  if (!firstNorm) return null;
  const { clean, removed } = sanitize(firstNorm);
  const text = normalize(clean);
  if (!text) return null;

  const multiline = text.includes("\n");
  const unsureTarget = (): string | null => {
    if (target.kind === "shell" || target.kind === "agent") return null;
    if (target.kind === "other") return `\`${target.name}\` is not a shell or a known agent`;
    return "could not tell what is running in the target";
  };

  let confirm: string | null = null;
  if (mode === "never") {
    confirm = null;
  } else if (mode === "always") {
    confirm = "confirm each send (--confirm always)";
  } else if (!multiline && !modes.bracketedPaste && text.includes("\t")) {
    confirm = "target has bracketed paste off: a tab may trigger completion";
  } else if (!multiline && !modes.bracketedPaste && target.subshell) {
    confirm = "a script may be waiting for input here, not a prompt (bracketed paste is off)";
  } else if (!multiline) {
    confirm = unsureTarget();
  } else if (!modes.bracketedPaste) {
    confirm = "target has bracketed paste off: every newline will run as Enter";
  } else {
    confirm = unsureTarget();
  }

  if (removed > 0 && mode !== "never") {
    if (confirm) {
      confirm = `${confirm}; also ${removed} control character(s) will be removed`;
    } else {
      confirm = `${removed} control character(s) (such as ESC) will be removed from the text`;
    }
  }

  return { text, enter, confirm, stripped: removed };
}

/** The paste landed but Enter failed. Sending again must not paste again. */
export class EnterError extends Error {}

export async function executeSend(
  transport: RexTransport,
  plan: SendPlan,
  enterDelayMs: number,
): Promise<void> {
  await transport.paste(plan.text);
  if (plan.enter) {
    if (enterDelayMs > 0) {
      await new Promise((resolve) => setTimeout(resolve, enterDelayMs));
    }
    try {
      await transport.pressEnter();
    } catch (err) {
      throw new EnterError(err instanceof Error ? err.message : String(err));
    }
  }
}

function unwrapResult<T>(value: unknown): T {
  if (
    value !== null &&
    typeof value === "object" &&
    !Array.isArray(value) &&
    Object.keys(value).length === 1 &&
    "result" in value
  ) {
    return (value as { result: T }).result;
  }
  return value as T;
}

/** Far above a normal call (milliseconds), so only a hung server reaches it. */
const CALL_LIMIT_MS = 10_000;

export class RexCliTransport implements RexTransport {
  private resolvedBin: string | null = null;

  constructor(
    public readonly session: string,
    public readonly target: string,
  ) {}

  private rexBin(): string {
    if (this.resolvedBin === null) {
      this.resolvedBin = resolveRexBin("rex");
    }
    return this.resolvedBin;
  }

  private run(args: string[], stdinData?: string): Promise<string> {
    const bin = this.rexBin();
    return new Promise((resolve, reject) => {
      const child = spawn(bin, args, {
        stdio: [stdinData !== undefined ? "pipe" : "ignore", "pipe", "pipe"],
        timeout: CALL_LIMIT_MS,
        killSignal: "SIGKILL",
      });
      // Decoded once at the end: a chunk may end in the middle of a character.
      const stdoutChunks: Buffer[] = [];
      const stderrChunks: Buffer[] = [];
      child.stdout?.on("data", (chunk: Buffer) => {
        stdoutChunks.push(chunk);
      });
      child.stderr?.on("data", (chunk: Buffer) => {
        stderrChunks.push(chunk);
      });
      child.on("error", (err) => reject(new Error(`spawning rex: ${err.message}`)));
      child.on("close", (code, signal) => {
        if (signal) {
          reject(new Error(`rex ${args[0] ?? ""}: killed by ${signal}; it may still have taken effect`));
          return;
        }
        if (code !== 0) {
          const stderr = Buffer.concat(stderrChunks).toString("utf8");
          reject(new Error(`rex ${args[0] ?? ""}: ${stderr.trim() || `exit ${code}`}`));
          return;
        }
        resolve(Buffer.concat(stdoutChunks).toString("utf8"));
      });
      if (stdinData !== undefined && child.stdin) {
        // Without a listener, EPIPE from a rex that exits early would end this
        // process and lose the draft. "close" reports the real failure.
        child.stdin.on("error", () => {});
        child.stdin.write(stdinData);
        child.stdin.end();
      }
    });
  }

  private call(method: string, payload: Record<string, unknown>): Promise<string> {
    const body = JSON.stringify({ ...payload, session_id: this.session });
    return this.run(["api", "call", "--session", this.session, method, "-"], body);
  }

  private async api(method: string, payload: Record<string, unknown>): Promise<unknown> {
    const out = await this.call(method, payload);
    if (!out.trim()) return null;
    try {
      return JSON.parse(out);
    } catch {
      throw new Error(`rex api ${method}: reply is not JSON`);
    }
  }

  async process(): Promise<ProcessReply> {
    const raw = await this.api("block.method", { block_id: this.target, method: "process" });
    return unwrapResult<ProcessReply>(raw) ?? {};
  }

  async modes(): Promise<Modes> {
    const raw = await this.api("block.method", { block_id: this.target, method: "modes" });
    const unwrapped = unwrapResult<{ modes?: Array<{ name: string; set?: boolean }> }>(raw);
    const list = Array.isArray(unwrapped?.modes) ? unwrapped.modes : [];
    const bp = list.some((m) => m.name === "bracketed_paste" && Boolean(m.set));
    return { bracketedPaste: bp };
  }

  // The reply to a paste or a focus is not used. Rex exited 0, so it took
  // effect: failing on what it printed would invite a second paste.
  async paste(text: string): Promise<void> {
    await this.call("block.event", {
      block_id: this.target,
      event: { type: "paste", payload: { text } },
    });
  }

  async pressEnter(): Promise<void> {
    await this.run(["send-key", "-s", this.session, "-b", this.target, "enter"]);
  }

  async focusOrigin(): Promise<void> {
    await this.call("session.focus_block", { block_id: this.target });
  }
}
