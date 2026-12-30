import { describe, expect, test } from "bun:test";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import {
  classifyTarget,
  executeSend,
  isComposerProcess,
  normalize,
  planSend,
  resolveRexBin,
  RexCliTransport,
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
    const shell = { kind: "shell" as const, name: "zsh", cwd: "/tmp", home: "/home/u", subshell: false };
    const agent = { kind: "agent" as const, agentName: "claude", name: "claude", cwd: null, home: null, subshell: false };
    const other = { kind: "other" as const, name: "vim", cwd: null, home: null, subshell: false };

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

  test("a shell running a script is neither a prompt nor an agent", () => {
    expect(classifyTarget({ foreground: { name: "bash", script: "/x/deploy.sh" } }).kind).toBe("other");
    expect(
      classifyTarget({ foreground: { name: "bash", argv0: "claude", script: "/x/claude" } }).kind,
    ).toBe("other");
    expect(classifyTarget({ child: { name: "bash", cwd: "/a" }, foreground: { name: "bash" } }).cwd).toBe("/a");
  });

  // The cases of src/target.rs and src/send.rs: both renderers must ask alike.
  test("a shell started by the pane's shell is marked and asks when bracketed paste is off", () => {
    const cases: Array<[Parameters<typeof classifyTarget>[0], boolean]> = [
      [{ child: { pid: 7, name: "bash" }, foreground: { pid: 7, name: "bash" } }, false],
      [{ child: { pid: 7, name: "bash" }, foreground: { pid: 9, name: "bash", argv0: "sh" } }, true],
      [{ child: { pid: 7, name: "login" }, foreground: { pid: 9, name: "zsh", argv0: "-zsh" } }, false],
      [{ child: { name: "bash" }, foreground: { name: "bash" } }, false],
      [{ foreground: { pid: "9", name: "bash" } }, false],
    ];
    for (const [reply, subshell] of cases) {
      expect(classifyTarget(reply)).toMatchObject({ kind: "shell", subshell });
    }
    expect(classifyTarget({ child: { pid: 7, name: "bash" }, foreground: { pid: 9, name: "sleep" } })).toMatchObject({
      kind: "other",
      subshell: false,
    });

    const script = classifyTarget(cases[1][0]);
    const ask = (bracketedPaste: boolean, mode: "auto" | "never") =>
      planSend("y", script, { bracketedPaste }, mode, true)?.confirm;
    expect(ask(false, "auto")).toContain("a script may be waiting");
    expect(ask(true, "auto")).toBeNull();
    expect(ask(false, "never")).toBeNull();
  });

  test("a tab is only safe inside a bracketed paste", () => {
    const shell = classifyTarget({ foreground: { name: "zsh" } });
    expect(planSend("echo on\tly", shell, { bracketedPaste: false }, "auto", true)?.confirm).toContain("tab");
    expect(planSend("echo on\tly", shell, { bracketedPaste: true }, "auto", true)?.confirm).toBeNull();
  });

  test("normalize keeps an escaped trailing space", () => {
    expect(normalize("ls dir\\ ")).toBe("ls dir\\ ");
    expect(normalize("ls dir\\  \n")).toBe("ls dir\\ ");
    expect(normalize("ls dir\\\\ ")).toBe("ls dir\\\\");
    expect(normalize("ls dir\\\n")).toBe("ls dir\\");
  });

  test("a composer whose name Linux cut to 15 bytes is still a composer", () => {
    expect(isComposerProcess({ foreground: { name: "rex-composer-pi" } })).toBe(true);
    expect(isComposerProcess({ foreground: { name: "rex-composer-helper" } })).toBe(false);
  });

  test("resolveRexBin skips a file that cannot be executed", () => {
    const base = path.join(os.homedir(), ".cache", "rex-pixel", "tmp");
    fs.mkdirSync(base, { recursive: true });
    const dir = fs.mkdtempSync(path.join(base, "rex-xok-"));
    try {
      const [first, second] = ["a", "b"].map((d) => path.join(dir, d));
      fs.mkdirSync(first);
      fs.mkdirSync(second);
      fs.writeFileSync(path.join(first, "rex"), "", { mode: 0o644 });
      fs.writeFileSync(path.join(second, "rex"), "#!/bin/sh\n", { mode: 0o755 });
      expect(resolveRexBin("rex", { rexBinDir: first, pathEnv: `${first}:${second}`, home: dir })).toBe(
        path.join(second, "rex"),
      );
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("a rex that exits without reading stdin rejects instead of crashing", async () => {
    const base = path.join(os.homedir(), ".cache", "rex-pixel", "tmp");
    fs.mkdirSync(base, { recursive: true });
    const dir = fs.mkdtempSync(path.join(base, "rex-epipe-"));
    const saved = process.env.REX_BIN_DIR;
    try {
      fs.writeFileSync(path.join(dir, "rex"), "#!/bin/sh\nexec 0<&-\necho nope >&2\nexit 3\n", { mode: 0o755 });
      process.env.REX_BIN_DIR = dir;
      const transport = new RexCliTransport("session:1", "block:1");
      await expect(transport.paste("x".repeat(300_000))).rejects.toThrow("nope");
    } finally {
      if (saved === undefined) delete process.env.REX_BIN_DIR;
      else process.env.REX_BIN_DIR = saved;
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("a paste that rex accepted succeeds whatever rex printed; a reply that is read must be JSON", async () => {
    const base = path.join(os.homedir(), ".cache", "rex-pixel", "tmp");
    fs.mkdirSync(base, { recursive: true });
    const dir = fs.mkdtempSync(path.join(base, "rex-reply-"));
    const saved = process.env.REX_BIN_DIR;
    try {
      fs.writeFileSync(path.join(dir, "rex"), "#!/bin/sh\ncat >/dev/null\necho 'ok, done'\n", { mode: 0o755 });
      process.env.REX_BIN_DIR = dir;
      const transport = new RexCliTransport("session:1", "block:1");
      await expect(transport.paste("ls")).resolves.toBeUndefined();
      await expect(transport.focusOrigin()).resolves.toBeUndefined();
      await expect(transport.process()).rejects.toThrow("rex api block.method: reply is not JSON");
      await expect(transport.modes()).rejects.toThrow("rex api block.method: reply is not JSON");
    } finally {
      if (saved === undefined) delete process.env.REX_BIN_DIR;
      else process.env.REX_BIN_DIR = saved;
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("a reply split in the middle of a character is decoded whole", async () => {
    const base = path.join(os.homedir(), ".cache", "rex-pixel", "tmp");
    fs.mkdirSync(base, { recursive: true });
    const dir = fs.mkdtempSync(path.join(base, "rex-utf8-"));
    const saved = process.env.REX_BIN_DIR;
    try {
      // {"result":{"foreground":{"name":"zsh","cwd":"/caf\xc3 | \xa9"}}}
      fs.writeFileSync(
        path.join(dir, "rex"),
        `#!/bin/sh\ncat >/dev/null\nprintf '{"result":{"foreground":{"name":"zsh","cwd":"/caf\\303'\nsleep 0.2\nprintf '\\251"}}}'\n`,
        { mode: 0o755 },
      );
      process.env.REX_BIN_DIR = dir;
      const reply = await new RexCliTransport("session:1", "block:1").process();
      expect(reply.foreground?.cwd).toBe("/caf\u00e9");
    } finally {
      if (saved === undefined) delete process.env.REX_BIN_DIR;
      else process.env.REX_BIN_DIR = saved;
      fs.rmSync(dir, { recursive: true, force: true });
    }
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

  test("sanitize fast path preserves clean Unicode and slow path strips C0/DEL/C1 controls", () => {
    const clean = "echo café 日本語 🎉\n\tline two";
    expect(sanitize(clean)).toEqual({ clean, removed: 0 });
    expect(sanitize("a\x00b\x1b[201~c\x7fd\u0085e\u009ff\n\tg")).toEqual({
      clean: "ab[201~cdef\n\tg",
      removed: 5,
    });
  });
});
