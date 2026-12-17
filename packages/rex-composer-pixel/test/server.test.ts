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
});
