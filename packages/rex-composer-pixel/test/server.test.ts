import { afterEach, describe, expect, test } from "bun:test";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import type { RexTransport } from "../src/rex";
import { startBridgeServer, type BridgeServer } from "../src/server";

let server: BridgeServer | null = null;
let tempDir: string | null = null;

afterEach(() => {
  if (server) {
    server.stop(true);
    server = null;
  }
  if (tempDir) {
    fs.rmSync(tempDir, { recursive: true, force: true });
    tempDir = null;
  }
});

describe("bridge server", () => {
  test("enforces auth, handles submit confirmation, records history, and closes", async () => {
    const base = path.join(os.homedir(), ".cache", "rex-pixel", "tmp");
    fs.mkdirSync(base, { recursive: true });
    tempDir = fs.mkdtempSync(path.join(base, "srv-test-"));
    const historyFile = path.join(tempDir, "history.jsonl");

    const calls: string[] = [];
    let closed = false;
    const transport: RexTransport = {
      process: async () => ({ foreground: { name: "zsh", cwd: "/Users/test/project" }, home: "/Users/test" }),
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

    server = await startBridgeServer({
      transport,
      session: "session:1",
      target: "block:1",
      after: "close",
      confirm: "always",
      enterDelayMs: 0,
      historyFile,
      onRequestClose: () => {
        closed = true;
      },
    });

    // Unauthenticated request rejected
    const unauth = await fetch(`${server.origin}/api/state`);
    expect(unauth.status).toBe(401);
    expect(unauth.headers.get("X-Frame-Options")).toBe("DENY");

    // Authenticated state
    const stateRes = await fetch(`${server.origin}/api/state`, {
      headers: { "X-Rex-Token": server.token },
    });
    expect(stateRes.status).toBe(200);
    const state = (await stateRes.json()) as { target: { name: string; cwd: string } };
    expect(state.target.name).toBe("zsh");
    expect(state.target.cwd).toBe("~/project");

    // Submit without force triggers confirmation
    const confirmRes = await fetch(`${server.origin}/api/submit`, {
      method: "POST",
      headers: {
        "X-Rex-Token": server.token,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({ text: "echo hi", enter: true }),
    });
    const confirmBody = (await confirmRes.json()) as { needsConfirm?: boolean };
    expect(confirmBody.needsConfirm).toBe(true);
    expect(calls).toEqual([]);

    // Submit with force sends, records history, focuses origin, and requests close
    const sendRes = await fetch(`${server.origin}/api/submit`, {
      method: "POST",
      headers: {
        "X-Rex-Token": server.token,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({ text: "echo hi", enter: true, force: true }),
    });
    const sendBody = (await sendRes.json()) as { ok: boolean; submitted?: boolean };
    expect(sendBody.ok).toBe(true);
    expect(sendBody.submitted).toBe(true);
    expect(calls).toEqual(["focus", "paste:echo hi", "enter", "focus"]);
    expect(fs.readFileSync(historyFile, "utf8")).toContain("echo hi");

    await new Promise((r) => setTimeout(r, 80));
    expect(closed).toBe(true);
  });

  test("focusOrigin is called before paste and pressEnter on /api/submit", async () => {
    const base = path.join(os.homedir(), ".cache", "rex-pixel", "tmp");
    fs.mkdirSync(base, { recursive: true });
    tempDir = fs.mkdtempSync(path.join(base, "srv-focus-"));
    const historyFile = path.join(tempDir, "history.jsonl");

    const calls: string[] = [];
    const transport: RexTransport = {
      process: async () => ({ foreground: { name: "zsh", cwd: "/Users/test/project" }, home: "/Users/test" }),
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

    server = await startBridgeServer({
      transport,
      session: "session:1",
      target: "block:1",
      after: "stay",
      confirm: "never",
      enterDelayMs: 0,
      historyFile,
    });

    const res = await fetch(`${server.origin}/api/submit`, {
      method: "POST",
      headers: {
        "X-Rex-Token": server.token,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({ text: "ls -la", enter: true }),
    });
    const body = (await res.json()) as { ok: boolean; submitted?: boolean };
    expect(body.ok).toBe(true);
    expect(body.submitted).toBe(true);
    expect(calls).toEqual(["focus", "paste:ls -la", "enter"]);
  });

  async function start(overrides: Partial<RexTransport> = {}) {
    const base = path.join(os.homedir(), ".cache", "rex-pixel", "tmp");
    fs.mkdirSync(base, { recursive: true });
    tempDir = fs.mkdtempSync(path.join(base, "srv-send-"));
    const historyFile = path.join(tempDir, "history.jsonl");
    const calls: string[] = [];
    const running = await startBridgeServer({
      transport: {
        process: async () => ({ foreground: { name: "zsh", cwd: "/w" } }),
        modes: async () => ({ bracketedPaste: true }),
        paste: async (text) => {
          calls.push(`paste:${text}`);
        },
        pressEnter: async () => {
          calls.push("enter");
        },
        focusOrigin: async () => {},
        ...overrides,
      },
      session: "session:1",
      target: "block:1",
      after: "stay",
      enterDelayMs: 0,
      historyFile,
    });
    server = running;
    const submit = (text: string, headers: Record<string, string> = { "X-Rex-Token": running.token }) =>
      fetch(`${running.origin}/api/submit`, {
        method: "POST",
        headers,
        body: JSON.stringify({ text, enter: true }),
      });
    return { calls, submit, historyFile };
  }

  test("after a failed Enter, sending the same text again presses Enter only", async () => {
    let failures = 2;
    const enters: string[] = [];
    const { calls, submit, historyFile } = await start({
      pressEnter: async () => {
        if (failures > 0) {
          failures -= 1;
          throw new Error("pane busy");
        }
        enters.push("enter");
      },
    });
    for (let i = 0; i < 2; i += 1) {
      const res = await submit("ls");
      expect(res.status).toBe(500);
      expect(((await res.json()) as { error: string }).error).toContain("Pasted, but Enter failed: pane busy");
    }
    expect((await submit("ls")).status).toBe(200);
    expect(calls).toEqual(["paste:ls"]);
    expect(enters).toEqual(["enter"]);
    expect(fs.readFileSync(historyFile, "utf8").trim().split("\n").length).toBe(1);

    // That send is finished: the same text is a new command now.
    expect((await submit("ls")).status).toBe(200);
    expect(calls).toEqual(["paste:ls", "paste:ls"]);
  });

  test("an unreachable target gets nothing, whatever it was before", async () => {
    let up = true;
    const { calls, submit } = await start({
      process: async () => {
        if (!up) throw new Error("gone");
        return { foreground: { name: "zsh" } };
      },
    });
    up = false;
    const res = await submit("ls");
    expect(res.status).toBe(502);
    expect(((await res.json()) as { error: string }).error).toContain("draft kept: gone");
    expect(calls).toEqual([]);
  });

  test("a second send during the first is refused", async () => {
    let release = () => {};
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    let pasting = () => {};
    const started = new Promise<void>((resolve) => {
      pasting = resolve;
    });
    const pasted: string[] = [];
    const { submit } = await start({
      paste: async (text) => {
        pasted.push(text);
        pasting();
        await gate;
      },
    });
    const first = submit("one");
    await started;
    expect((await submit("two")).status).toBe(409);
    release();
    expect((await first).status).toBe(200);
    expect(pasted).toEqual(["one"]);
  });

  test("a page on another local port cannot submit with our cookie", async () => {
    const { calls, submit } = await start();
    const cookie = `rex_composer_token=${server!.token}`;
    expect((await submit("ls", { Cookie: cookie, Origin: "http://127.0.0.1:9" })).status).toBe(401);
    expect(calls).toEqual([]);
    expect((await submit("ls", { Cookie: cookie, Origin: server!.origin })).status).toBe(200);
  });
});
