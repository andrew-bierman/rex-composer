import crypto from "node:crypto";
import { createAssetResolver } from "./assets";
import {
  appendHistory,
  defaultHistoryFile,
  prependHistoryEntry,
  readHistory,
  shouldRecordHistory,
  type HistoryEntry,
} from "./history";
import {
  classifyTarget,
  displayCwd,
  EnterError,
  executeSend,
  planSend,
  samePlan,
  sameTarget,
  type ConfirmMode,
  type Modes,
  type ProcessReply,
  type RexTransport,
  type SendPlan,
  type TargetInfo,
} from "./rex";

const CSP_HEADER =
  "default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; connect-src 'self'";

export interface ComposerState {
  target: {
    blockId: string;
    sessionId: string;
    name: string;
    kind: TargetInfo["kind"];
    cwd: string;
    bracketedPaste: boolean;
  };
  after: "close" | "stay";
  confirmMode: ConfirmMode;
  defaultEnter: boolean;
  transparent: boolean;
  historyEnabled: boolean;
  history: HistoryEntry[];
  status: "ready" | "submitting" | "submitted" | "cancelled" | "error";
  lastError: string | null;
}

export interface BridgeServerOptions {
  transport: RexTransport;
  session: string;
  target: string;
  after?: "close" | "stay";
  confirm?: ConfirmMode;
  enter?: boolean;
  enterDelayMs?: number;
  transparent?: boolean;
  extraAgents?: string[];
  historyFile?: string;
  noHistory?: boolean;
  port?: number;
  token?: string;
  webDistDir?: string;
  keepaliveMs?: number;
  initialProcessReply?: ProcessReply;
  initialModes?: Modes;
  onRequestClose?: () => void;
}

export interface BridgeServer {
  readonly port: number;
  readonly token: string;
  readonly url: string;
  readonly origin: string;
  stop(closeActiveConnections?: boolean): void;
}

function timingSafeEqualBuf(candidate: string, expectedBuf: Buffer): boolean {
  const bufA = Buffer.from(candidate, "utf8");
  if (bufA.length !== expectedBuf.length) return false;
  return crypto.timingSafeEqual(bufA, expectedBuf);
}

function parseCookies(header: string | null): Record<string, string> {
  const out: Record<string, string> = {};
  if (!header) return out;
  for (const part of header.split(";")) {
    const idx = part.indexOf("=");
    if (idx <= 0) continue;
    const k = part.slice(0, idx).trim();
    const v = part.slice(idx + 1).trim();
    out[k] = v;
  }
  return out;
}

function securityHeaders(extra: Record<string, string> = {}): Record<string, string> {
  return {
    "Cache-Control": "no-store",
    "Content-Security-Policy": CSP_HEADER,
    "Referrer-Policy": "no-referrer",
    "X-Content-Type-Options": "nosniff",
    "X-Frame-Options": "DENY",
    ...extra,
  };
}

function jsonResponse(
  status: number,
  body: unknown,
  extraHeaders: Record<string, string> = {},
): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: securityHeaders({
      "Content-Type": "application/json; charset=utf-8",
      ...extraHeaders,
    }),
  });
}

export async function startBridgeServer(options: BridgeServerOptions): Promise<BridgeServer> {
  const token = options.token ?? crypto.randomBytes(32).toString("hex");
  const resolveAsset = createAssetResolver(options.webDistDir);
  const after = options.after ?? "close";
  const confirmMode = options.confirm ?? "auto";
  const defaultEnter = options.enter ?? true;
  const enterDelayMs = options.enterDelayMs ?? 80;
  const transparent = options.transparent ?? false;
  const historyEnabled = !options.noHistory;
  const historyFile = options.historyFile ?? defaultHistoryFile();
  const keepaliveMs = options.keepaliveMs ?? 15_000;

  let targetInfo: TargetInfo = { kind: "unknown", name: "?", cwd: null, home: null, subshell: false };
  let modes: Modes = { bracketedPaste: false };

  try {
    const [procReply, modesReply] =
      options.initialProcessReply !== undefined && options.initialModes !== undefined
        ? [options.initialProcessReply, options.initialModes]
        : await Promise.all([
            options.initialProcessReply !== undefined
              ? Promise.resolve(options.initialProcessReply)
              : options.transport.process().catch(() => ({})),
            options.initialModes !== undefined
              ? Promise.resolve(options.initialModes)
              : options.transport.modes().catch(() => ({ bracketedPaste: false })),
          ]);
    targetInfo = classifyTarget(procReply, options.extraAgents ?? []);
    modes = modesReply;
  } catch {
    // Keep conservative unknown/false defaults
  }

  let history: HistoryEntry[] = historyEnabled ? readHistory(historyFile) : [];
  let status: ComposerState["status"] = "ready";
  let lastError: string | null = null;
  let sending = false;
  // Text that reached the target without its Enter. Sending it again presses
  // Enter only, and only into the target that got the text.
  let awaitingEnter: { text: string; target: TargetInfo } | null = null;
  // The last question put to the user. `force` answers this one and no other.
  let asked: { plan: SendPlan; target: TargetInfo } | null = null;
  // Set once the window was told to close. Nothing may reach the target after
  // a cancel, or after a send that closes the composer.
  let closing = false;

  const getSnapshot = (): ComposerState => ({
    target: {
      blockId: options.target,
      sessionId: options.session,
      name: targetInfo.name,
      kind: targetInfo.kind,
      cwd: displayCwd(targetInfo.cwd, targetInfo.home),
      bracketedPaste: modes.bracketedPaste,
    },
    after,
    confirmMode,
    defaultEnter,
    transparent,
    historyEnabled,
    history,
    status,
    lastError,
  });

  const sseClients = new Set<ReadableStreamDefaultController<Uint8Array>>();
  const encoder = new TextEncoder();
  const keepaliveChunk = encoder.encode(": keepalive\n\n");
  const tokenBuf = Buffer.from(token, "utf8");

  const broadcast = (event: string, data: unknown) => {
    if (sseClients.size === 0) return;
    const chunk = encoder.encode(`event: ${event}\ndata: ${JSON.stringify(data)}\n\n`);
    for (const ctrl of sseClients) {
      try {
        ctrl.enqueue(chunk);
      } catch {
        sseClients.delete(ctrl);
      }
    }
  };

  const keepaliveTimer = setInterval(() => {
    if (sseClients.size === 0) return;
    for (const ctrl of sseClients) {
      try {
        ctrl.enqueue(keepaliveChunk);
      } catch {
        sseClients.delete(ctrl);
      }
    }
  }, keepaliveMs);

  const isAuthorized = (req: Request, url: URL): boolean => {
    // Cookies ignore the port, so a page on another local port would otherwise
    // be able to submit with ours.
    const reqOrigin = req.headers.get("Origin");
    if (reqOrigin && reqOrigin !== url.origin) return false;
    const headerToken = req.headers.get("X-Rex-Token");
    if (headerToken && timingSafeEqualBuf(headerToken, tokenBuf)) return true;
    const cookieToken = parseCookies(req.headers.get("Cookie")).rex_composer_token;
    if (cookieToken && timingSafeEqualBuf(cookieToken, tokenBuf)) return true;
    const queryToken = url.searchParams.get("token");
    if (queryToken && timingSafeEqualBuf(queryToken, tokenBuf)) return true;
    return false;
  };

  // The request URL is built from the Host header. A page that rebinds its
  // own name to 127.0.0.1 arrives with that name, and would otherwise pass the
  // Origin check below as "same origin".
  const isLocalHost = (url: URL, port: number): boolean =>
    (url.hostname === "127.0.0.1" || url.hostname === "localhost") &&
    Number(url.port || 80) === port;

  const triggerClose = () => {
    closing = true;
    broadcast("close", { ok: true });
    setTimeout(() => {
      options.onRequestClose?.();
    }, 50);
  };

  const server = Bun.serve({
    hostname: "127.0.0.1",
    port: options.port ?? 0,
    // Bun's default of 10 s is shorter than the keepalive and drops the event stream.
    idleTimeout: 0,
    // The default error page prints the stack and source paths.
    development: false,
    // Bun shares the port between processes once development is off. A second
    // composer asked for a taken port must fail, not split requests with us.
    reusePort: false,
    error() {
      return jsonResponse(500, { ok: false, error: "Internal error" });
    },
    async fetch(req, srv) {
      let url: URL;
      try {
        url = new URL(req.url);
      } catch {
        // No Host header, or one that is not a host
        return jsonResponse(400, { ok: false, error: "Bad Request" });
      }
      if (!isLocalHost(url, srv.port ?? 0)) {
        return jsonResponse(403, { ok: false, error: "Forbidden host" });
      }

      // Static assets & root HTML
      if (!url.pathname.startsWith("/api/")) {
        if (url.pathname === "/" || url.pathname === "/index.html") {
          if (!isAuthorized(req, url)) {
            return new Response("Unauthorized", { status: 401, headers: securityHeaders() });
          }
        }
        const asset = resolveAsset(url.pathname);
        if (!asset) {
          return new Response("Not Found", { status: 404, headers: securityHeaders() });
        }
        const headers: Record<string, string> = {
          "Content-Type": asset.mime,
        };
        if (url.pathname === "/" || url.pathname === "/index.html") {
          headers["Set-Cookie"] = `rex_composer_token=${token}; HttpOnly; SameSite=Strict; Path=/`;
        }
        return new Response(new Uint8Array(asset.body), {
          status: 200,
          headers: securityHeaders(headers),
        });
      }

      if (!isAuthorized(req, url)) {
        return jsonResponse(401, { ok: false, error: "Unauthorized" });
      }

      if (req.method === "GET" && url.pathname === "/api/state") {
        return jsonResponse(200, getSnapshot());
      }

      if (req.method === "POST" && url.pathname === "/api/cancel") {
        status = "cancelled";
        broadcast("state", getSnapshot());
        await options.transport.focusOrigin().catch(() => {});
        triggerClose();
        return jsonResponse(200, { ok: true });
      }

      if (req.method === "POST" && url.pathname === "/api/submit") {
        let body: { text?: unknown; enter?: unknown; force?: unknown };
        try {
          body = (await req.json()) as { text?: unknown; enter?: unknown; force?: unknown };
        } catch {
          return jsonResponse(400, { ok: false, error: "Invalid JSON body" });
        }

        // `null` is valid JSON too
        if (body === null || typeof body !== "object" || typeof body.text !== "string") {
          return jsonResponse(400, { ok: false, error: "Missing text field" });
        }
        // A mistyped "false" must not fall back to pressing Enter.
        if (body.enter !== undefined && typeof body.enter !== "boolean") {
          return jsonResponse(400, { ok: false, error: "enter must be a boolean" });
        }
        if (body.force !== undefined && typeof body.force !== "boolean") {
          return jsonResponse(400, { ok: false, error: "force must be a boolean" });
        }
        if (closing) {
          return jsonResponse(409, { ok: false, error: "Composer is closing" });
        }

        const enter = typeof body.enter === "boolean" ? body.enter : defaultEnter;
        const force = body.force === true;

        // The target may have changed since the last look, and that decides
        // whether to ask. Without a fresh answer, send nothing.
        try {
          const [procReply, modesReply] = await Promise.all([
            options.transport.process(),
            options.transport.modes(),
          ]);
          targetInfo = classifyTarget(procReply, options.extraAgents ?? []);
          modes = modesReply;
        } catch (err) {
          const reason = err instanceof Error ? err.message : String(err);
          return jsonResponse(502, { ok: false, error: `Target unreachable, draft kept: ${reason}` });
        }

        const plan = planSend(body.text, targetInfo, modes, confirmMode, enter);
        if (!plan) {
          return jsonResponse(400, { ok: false, error: "Text is empty" });
        }

        // The failed Enter may have landed after all, or the program that got
        // the text may be gone: never press it into something else.
        if (
          !sending &&
          plan.enter &&
          awaitingEnter?.text === plan.text &&
          !sameTarget(awaitingEnter.target, targetInfo)
        ) {
          const before = awaitingEnter.target.name;
          awaitingEnter = null;
          asked = null;
          return jsonResponse(409, {
            ok: false,
            error:
              `The target changed from \`${before}\` to \`${targetInfo.name}\` after the paste, so Enter was not pressed. ` +
              "Sending again pastes the text into the new target",
          });
        }

        // An answer covers the target and the risk the question named. If
        // either changed while it was open, ask again and name the change.
        const movedFrom =
          force && confirmMode !== "never" && asked && !sameTarget(asked.target, targetInfo)
            ? asked.target.name
            : null;
        const answered = force && asked !== null && movedFrom === null && samePlan(asked.plan, plan);
        if (movedFrom !== null || (plan.confirm && !answered)) {
          asked = { plan, target: targetInfo };
          const reasons = [
            movedFrom !== null
              ? `the target changed from \`${movedFrom}\` to \`${targetInfo.name}\` before you confirmed`
              : null,
            plan.confirm,
          ];
          return jsonResponse(200, {
            ok: false,
            needsConfirm: true,
            confirmReason: reasons.filter(Boolean).join("; "),
            strippedCount: plan.stripped,
            sanitizedText: plan.text,
          });
        }

        // A cancel may have landed while the target was being looked at.
        if (closing) {
          return jsonResponse(409, { ok: false, error: "Composer is closing" });
        }

        // Two sends at once would interleave as paste, paste, Enter, Enter.
        if (sending) {
          return jsonResponse(409, { ok: false, error: "Another send is in progress" });
        }
        sending = true;
        status = "submitting";
        lastError = null;
        broadcast("state", getSnapshot());

        // What this send saw: a refused concurrent request refreshes the
        // shared copies.
        const sentTo = targetInfo;
        const sentModes = modes;
        const record = () => {
          if (!shouldRecordHistory(plan.text, sentTo.kind, historyEnabled, sentModes.bracketedPaste)) return;
          try {
            const entry = appendHistory(historyFile, plan.text, sentTo.cwd);
            if (entry) {
              history = prependHistoryEntry(history, entry);
            }
          } catch {
            // History write failure should not fail the send
          }
        };

        try {
          await options.transport.focusOrigin().catch(() => {});
          if (plan.enter && awaitingEnter?.text === plan.text) {
            await options.transport.pressEnter().catch((err: unknown) => {
              throw new EnterError(err instanceof Error ? err.message : String(err));
            });
          } else {
            awaitingEnter = null;
            try {
              await executeSend(options.transport, plan, enterDelayMs);
            } catch (err) {
              if (err instanceof EnterError) {
                awaitingEnter = { text: plan.text, target: sentTo };
                record();
              }
              throw err;
            }
            record();
          }
          awaitingEnter = null;
          asked = null;
          status = after === "close" ? "submitted" : "ready";
          broadcast("state", getSnapshot());

          if (after === "close") {
            await options.transport.focusOrigin().catch(() => {});
            triggerClose();
          }
          return jsonResponse(200, { ok: true, submitted: true });
        } catch (err) {
          status = "error";
          const reason = err instanceof Error ? err.message : String(err);
          lastError =
            err instanceof EnterError
              ? `Pasted, but Enter failed: ${reason}. Sending the same text again presses Enter only`
              : reason;
          broadcast("state", getSnapshot());
          return jsonResponse(500, { ok: false, error: lastError });
        } finally {
          sending = false;
        }
      }

      if (req.method === "GET" && url.pathname === "/api/events") {
        let controllerRef: ReadableStreamDefaultController<Uint8Array> | null = null;
        const stream = new ReadableStream<Uint8Array>({
          start(controller) {
            controllerRef = controller;
            sseClients.add(controller);
            controller.enqueue(
              encoder.encode(`event: state\ndata: ${JSON.stringify(getSnapshot())}\n\n`),
            );
          },
          cancel() {
            if (controllerRef) {
              sseClients.delete(controllerRef);
            }
          },
        });

        return new Response(stream, {
          status: 200,
          headers: securityHeaders({
            "Content-Type": "text/event-stream; charset=utf-8",
            Connection: "keep-alive",
          }),
        });
      }

      return jsonResponse(404, { ok: false, error: "Not Found" });
    },
  });

  const port = server.port ?? 0;
  const origin = `http://127.0.0.1:${port}`;
  const url = `${origin}/?token=${token}`;

  return {
    port,
    token,
    url,
    origin,
    stop(closeActiveConnections = false) {
      clearInterval(keepaliveTimer);
      for (const ctrl of sseClients) {
        try {
          ctrl.close();
        } catch {
          // Ignore
        }
      }
      sseClients.clear();
      server.stop(closeActiveConnections);
    },
  };
}
