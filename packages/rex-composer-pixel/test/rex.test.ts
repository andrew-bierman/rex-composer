import { describe, expect, test } from "bun:test";
import {
  classifyTarget,
  executeSend,
  isComposerProcess,
  normalize,
  planSend,
  resolveRexBin,
  sanitize,
  type RexTransport,
} from "../src/rex";

describe("rex sanitization, normalization, and confirmation policy", () => {
  test("sanitize strips ESC, C0 (except \\n and \\t), DEL, and C1 controls", () => {
    const { clean, removed } = sanitize("a\x1b[201~\nrm -rf\tx\x03\x7f\u009b");
    expect(clean).toBe("a[201~\nrm -rf\tx");
    expect(removed).toBe(4);
  });

  test("normalize unifies line endings and rejects whitespace-only", () => {
    expect(normalize("a\r\nb\r\n  ")).toBe("a\nb");
    expect(normalize("  \n\t ")).toBeNull();
  });

  test("planSend enforces confirmation policy", () => {
    const shell = { kind: "shell" as const, name: "zsh", cwd: "/tmp", home: "/home/u" };
    const agent = { kind: "agent" as const, agentName: "claude", name: "claude", cwd: null, home: null };
    const other = { kind: "other" as const, name: "vim", cwd: null, home: null };

    // Single-line to shell/agent is silent in auto
    expect(planSend("ls -la", shell, { bracketedPaste: false }, "auto", true)?.confirm).toBeNull();
    expect(planSend("explain", agent, { bracketedPaste: false }, "auto", true)?.confirm).toBeNull();

    // Multi-line without bracketed paste asks confirmation in auto
    const ml = planSend("a\nb", shell, { bracketedPaste: false }, "auto", true);
    expect(ml?.confirm).toContain("bracketed paste off");

    // Multi-line with bracketed paste is silent for shell/agent
    expect(planSend("a\nb", shell, { bracketedPaste: true }, "auto", true)?.confirm).toBeNull();

    // Other target asks confirmation in auto
    expect(planSend("ls", other, { bracketedPaste: true }, "auto", true)?.confirm).toContain("vim");

    // Always & Never modes
    expect(planSend("ls", shell, { bracketedPaste: true }, "always", true)?.confirm).toContain("--confirm always");
    expect(planSend("a\x1b[201~b", other, { bracketedPaste: false }, "never", true)?.confirm).toBeNull();

    // Stripped control characters force confirm in auto
    const stripped = planSend("ls\x1b[201~", shell, { bracketedPaste: true }, "auto", true);
    expect(stripped?.stripped).toBe(1);
    expect(stripped?.confirm).toContain("control character");
  });

  test("classifyTarget and isComposerProcess", () => {
    expect(classifyTarget({ foreground: { name: "zsh", cwd: "/a" } }).kind).toBe("shell");
    expect(classifyTarget({ foreground: { name: "login", cwd: "/a" } })).toMatchObject({
      kind: "shell",
      name: "login",
    });
    expect(classifyTarget({ foreground: { name: "agy", cwd: "/a" } })).toMatchObject({
      kind: "agent",
      agentName: "agy",
      name: "agy",
    });
    expect(
      classifyTarget({
        foreground: { name: "node", script: "/usr/lib/node_modules/@anthropic-ai/claude-code/cli.js" },
      }),
    ).toMatchObject({ kind: "agent", name: "claude" });
    expect(classifyTarget({}).kind).toBe("unknown");

    expect(isComposerProcess({ foreground: { name: "rex-composer" } })).toBe(true);
    expect(isComposerProcess({ child: { argv0: "/opt/bin/rex-composer-pixel" } })).toBe(true);
    expect(isComposerProcess({ foreground: { name: "zsh" } })).toBe(false);
  });

  test("resolveRexBin prefers REX_BIN_DIR then PATH then fallbacks", () => {
    const existing = new Set(["/bundle/rex", "/home/u/.local/bin/rex"]);
    const exists = (p: string) => existing.has(p);
    expect(resolveRexBin("rex", { rexBinDir: "/bundle", pathEnv: "/usr/bin", home: "/home/u", exists })).toBe(
      "/bundle/rex",
    );
    expect(resolveRexBin("rex", { pathEnv: "/usr/bin", home: "/home/u", exists })).toBe(
      "/home/u/.local/bin/rex",
    );
  });

  test("executeSend calls paste and pressEnter via mock RexTransport", async () => {
    const calls: string[] = [];
    const transport: RexTransport = {
      process: async () => ({}),
      modes: async () => ({ bracketedPaste: true }),
      paste: async (text) => {
        calls.push(`paste:${text}`);
      },
      pressEnter: async () => {
        calls.push("enter");
      },
      focusOrigin: async () => {
        calls.push("focus");
      },
    };

    await executeSend(transport, { text: "hello", enter: true, confirm: null, stripped: 0 }, 0);
    expect(calls).toEqual(["paste:hello", "enter"]);

    calls.length = 0;
    await executeSend(transport, { text: "paste-only", enter: false, confirm: null, stripped: 0 }, 0);
    expect(calls).toEqual(["paste:paste-only"]);
  });
});
