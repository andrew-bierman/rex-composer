import { afterEach, describe, expect, test } from "bun:test";
import fs from "node:fs";
import net from "node:net";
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

  /** A target the test can swap, and a submit that takes any body. */
  async function startMoving(name: string, bracketedPaste = true) {
    const now = { name, bracketedPaste, enterFails: false };
    const calls: string[] = [];
    const started = await start({
      process: async () => ({ foreground: { name: now.name } }),
      modes: async () => ({ bracketedPaste: now.bracketedPaste }),
      paste: async (text) => {
        calls.push(`paste:${text}`);
      },
      pressEnter: async () => {
        if (now.enterFails) throw new Error("pane busy");
        calls.push("enter");
      },
    });
    const post = async (body: Record<string, unknown>) => {
      const res = await fetch(`${server!.origin}/api/submit`, {
        method: "POST",
        headers: { "X-Rex-Token": server!.token },
        body: JSON.stringify(body),
      });
      const reply = (await res.json()) as { ok: boolean; needsConfirm?: boolean; confirmReason?: string; error?: string };
      return { status: res.status, ...reply };
    };
    return { ...started, calls, now, post };
  }

  test("a confirmation given for one program does not send to the one that replaced it", async () => {
    const { calls, now, post } = await startMoving("sudo");
    expect((await post({ text: "hunter2" })).confirmReason).toContain("`sudo` is not a shell");
    now.name = "zsh";
    // zsh alone would not ask, but the answer was about sudo.
    const moved = await post({ text: "hunter2", force: true });
    expect(moved.needsConfirm).toBe(true);
    expect(moved.confirmReason).toBe("the target changed from `sudo` to `zsh` before you confirmed");
    expect(calls).toEqual([]);
    // Answering the new question sends.
    expect((await post({ text: "hunter2", force: true })).ok).toBe(true);
    expect(calls).toEqual(["paste:hunter2", "enter"]);
  });

  test("a confirmation does not cover a new risk, other text, or a question never asked", async () => {
    const { calls, now, post } = await startMoving("vim");
    expect((await post({ text: "a\nb", force: true })).needsConfirm).toBe(true);
    now.bracketedPaste = false;
    const risk = await post({ text: "a\nb", force: true });
    expect(risk.needsConfirm).toBe(true);
    expect(risk.confirmReason).toContain("every newline will run as Enter");
    expect((await post({ text: "a\nb\nc", force: true })).needsConfirm).toBe(true);
    expect((await post({ text: "a\nb\nc", enter: false, force: true })).needsConfirm).toBe(true);
    expect(calls).toEqual([]);
    expect((await post({ text: "a\nb\nc", enter: false, force: true })).ok).toBe(true);
    expect(calls).toEqual(["paste:a\nb\nc"]);
    // The answer is used up.
    expect((await post({ text: "a\nb\nc", enter: false, force: true })).needsConfirm).toBe(true);
  });

  test("the Enter retry is not pressed into a different program", async () => {
    const { calls, now, post } = await startMoving("claude");
    now.enterFails = true;
    expect((await post({ text: "rm -rf x" })).error).toContain("Pasted, but Enter failed");
    now.enterFails = false;
    now.name = "zsh";
    const moved = await post({ text: "rm -rf x" });
    expect(moved.status).toBe(409);
    expect(moved.error).toContain("changed from `claude` to `zsh` after the paste, so Enter was not pressed");
    expect(calls).toEqual(["paste:rm -rf x"]);
    // From here on it is an ordinary send to the new target.
    expect((await post({ text: "rm -rf x" })).ok).toBe(true);
    expect(calls).toEqual(["paste:rm -rf x", "paste:rm -rf x", "enter"]);
  });

  test("a confirmed send whose Enter failed retries Enter only", async () => {
    const { calls, now, post } = await startMoving("vim");
    expect((await post({ text: ":w" })).needsConfirm).toBe(true);
    now.enterFails = true;
    expect((await post({ text: ":w", force: true })).status).toBe(500);
    now.enterFails = false;
    expect((await post({ text: ":w", force: true })).ok).toBe(true);
    expect(calls).toEqual(["paste::w", "enter"]);
  });

  test("force must be a boolean when given", async () => {
    const { calls, post } = await startMoving("vim");
    for (const force of ["true", 1, null]) {
      expect(await post({ text: "ls", force })).toMatchObject({ status: 400, error: "force must be a boolean" });
    }
    expect(calls).toEqual([]);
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

  function raw(port: number, request: string): Promise<string> {
    return new Promise((resolve, reject) => {
      const socket = net.connect(port, "127.0.0.1", () => socket.write(request));
      let out = "";
      socket.on("data", (chunk) => {
        out += chunk.toString("utf8");
      });
      socket.on("close", () => resolve(out));
      socket.on("error", reject);
    });
  }

  test("a rebound host name is refused even with the token", async () => {
    const { calls } = await start();
    const { port, token } = server!;
    const body = JSON.stringify({ text: "ls", enter: true });
    const post = (host: string) =>
      raw(
        port,
        `POST /api/submit HTTP/1.1\r\nHost: ${host}\r\nOrigin: http://${host}\r\nX-Rex-Token: ${token}\r\n` +
          `Content-Length: ${body.length}\r\nConnection: close\r\n\r\n${body}`,
      );
    expect(await post(`evil.example:${port}`)).toStartWith("HTTP/1.1 403");
    expect(await post(`127.0.0.1.evil.example:${port}`)).toStartWith("HTTP/1.1 403");
    expect(await post(`127.0.0.1:${port + 1}`)).toStartWith("HTTP/1.1 403");
    expect(calls).toEqual([]);
    expect(await post(`localhost:${port}`)).toStartWith("HTTP/1.1 200");
    expect(await post(`127.0.0.1:${port}`)).toStartWith("HTTP/1.1 200");
    expect(calls).toEqual(["paste:ls", "enter", "paste:ls", "enter"]);
  });

  test("a body of null, a request without Host, and a throwing transport all answer in JSON", async () => {
    const { calls } = await start({
      focusOrigin: () => {
        throw new Error("secret /home/someone/path");
      },
    });
    const { port, token, origin } = server!;
    const nul = await fetch(`${origin}/api/submit`, {
      method: "POST",
      headers: { "X-Rex-Token": token },
      body: "null",
    });
    expect(nul.status).toBe(400);
    expect(await nul.json()).toEqual({ ok: false, error: "Missing text field" });

    const noHost = await raw(port, `GET /api/state HTTP/1.0\r\nX-Rex-Token: ${token}\r\n\r\n`);
    expect(noHost).toStartWith("HTTP/1.1 400");
    expect(noHost).toContain('{"ok":false,"error":"Bad Request"}');

    // Anything the handler does not catch: this transport throws before it
    // returns a promise, which the cancel route does not expect.
    const thrown = await fetch(`${origin}/api/cancel`, { method: "POST", headers: { "X-Rex-Token": token } });
    expect(thrown.status).toBe(500);
    expect(thrown.headers.get("Content-Type")).toContain("application/json");
    expect(await thrown.json()).toEqual({ ok: false, error: "Internal error" });
    expect(calls).toEqual([]);
  });

  test("enter must be a boolean when given", async () => {
    const { calls } = await start();
    const send = (body: unknown) =>
      fetch(`${server!.origin}/api/submit`, {
        method: "POST",
        headers: { "X-Rex-Token": server!.token },
        body: JSON.stringify(body),
      });
    expect((await send({ text: "ls", enter: "false" })).status).toBe(400);
    expect((await send({ text: "ls", enter: 0 })).status).toBe(400);
    expect((await send({ text: "ls", enter: null })).status).toBe(400);
    expect(calls).toEqual([]);
    expect((await send({ text: "ls", enter: false })).status).toBe(200);
    expect((await send({ text: "ls" })).status).toBe(200);
    expect(calls).toEqual(["paste:ls", "paste:ls", "enter"]);
  });

  test("a cancel that lands while the target is being looked at stops that send", async () => {
    let release = () => {};
    let looking = () => {};
    let gated = false;
    const { calls, submit } = await start({
      modes: async () => {
        if (gated) {
          const asked = new Promise<void>((resolve) => {
            release = resolve;
          });
          looking();
          await asked;
        }
        return { bracketedPaste: true };
      },
    });
    gated = true;
    const started = new Promise<void>((resolve) => {
      looking = resolve;
    });
    const pending = submit("ls");
    await started;
    const cancel = await fetch(`${server!.origin}/api/cancel`, {
      method: "POST",
      headers: { "X-Rex-Token": server!.token },
    });
    expect(cancel.status).toBe(200);
    release();
    expect((await pending).status).toBe(409);
    expect((await submit("ls")).status).toBe(409);
    expect(calls).toEqual([]);
  });

  test("a shell with bracketed paste off is sent to but not remembered", async () => {
    const { calls, submit, historyFile } = await start({ modes: async () => ({ bracketedPaste: false }) });
    expect((await submit("hunter2")).status).toBe(200);
    expect(calls).toEqual(["paste:hunter2", "enter"]);
    expect(fs.existsSync(historyFile)).toBe(false);
  });

  test("a second server on the same port fails to start", async () => {
    await start();
    const first = server!;
    await expect(
      startBridgeServer({
        transport: {
          process: async () => ({}),
          modes: async () => ({ bracketedPaste: true }),
          paste: async () => {},
          pressEnter: async () => {},
          focusOrigin: async () => {},
        },
        session: "session:2",
        target: "block:2",
        port: first.port,
        noHistory: true,
      }),
    ).rejects.toThrow();
  });

  test("a page on another local port cannot submit with our cookie", async () => {
    const { calls, submit } = await start();
    const cookie = `rex_composer_token=${server!.token}`;
    expect((await submit("ls", { Cookie: cookie, Origin: "http://127.0.0.1:9" })).status).toBe(401);
    expect(calls).toEqual([]);
    expect((await submit("ls", { Cookie: cookie, Origin: server!.origin })).status).toBe(200);
  });

  test("reuses initialProcessReply and initialModes on startup while still refreshing on submit", async () => {
    let processCalls = 0;
    let modesCalls = 0;
    const calls: string[] = [];

    server = await startBridgeServer({
      transport: {
        process: async () => {
          processCalls += 1;
          return { foreground: { name: "zsh", cwd: "/Users/test/next" }, home: "/Users/test" };
        },
        modes: async () => {
          modesCalls += 1;
          return { bracketedPaste: true };
        },
        paste: async (text) => {
          calls.push(`paste:${text}`);
        },
        pressEnter: async () => {
          calls.push("enter");
        },
        focusOrigin: async () => {},
      },
      session: "session:1",
      target: "block:1",
      after: "stay",
      enterDelayMs: 0,
      noHistory: true,
      initialProcessReply: {
        foreground: { name: "claude", cwd: "/Users/test/project" },
        home: "/Users/test",
      },
      initialModes: { bracketedPaste: true },
    });

    // Startup reused pre-fetched target state without spawning extra transport probes.
    expect(processCalls).toBe(0);
    expect(modesCalls).toBe(0);

    const stateRes = await fetch(`${server.origin}/api/state`, {
      headers: { "X-Rex-Token": server.token },
    });
    expect(stateRes.status).toBe(200);
    const state = (await stateRes.json()) as {
      target: { name: string; kind: string; cwd: string; bracketedPaste: boolean };
    };
    expect(state.target).toMatchObject({
      name: "claude",
      kind: "agent",
      cwd: "~/project",
      bracketedPaste: true,
    });

    // Submitting must still perform fresh process + modes checks.
    const submitRes = await fetch(`${server.origin}/api/submit`, {
      method: "POST",
      headers: { "X-Rex-Token": server.token },
      body: JSON.stringify({ text: "ls", enter: true }),
    });
    expect(submitRes.status).toBe(200);
    expect(processCalls).toBe(1);
    expect(modesCalls).toBe(1);
    expect(calls).toEqual(["paste:ls", "enter"]);
  });
});
