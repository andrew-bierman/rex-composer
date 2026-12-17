import crypto from "node:crypto";
import { createAssetResolver } from "./assets";
import {
  appendHistory,
  defaultHistoryFile,
  readHistory,
  shouldRecordHistory,
  type HistoryEntry,
} from "./history";
import {
  classifyTarget,
  displayCwd,
  executeSend,
  planSend,
  type ConfirmMode,
  type Modes,
  type RexTransport,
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
  onRequestClose?: () => void;
}

export interface BridgeServer {
  readonly port: number;
  readonly token: string;
  readonly url: string;
  readonly origin: string;
  stop(closeActiveConnections?: boolean): void;
}

function timingSafeEqualStr(a: string, b: string): boolean {
  const bufA = Buffer.from(a, "utf8");
  const bufB = Buffer.from(b, "utf8");
  if (bufA.length !== bufB.length) return false;
  return crypto.timingSafeEqual(bufA, bufB);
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

  let targetInfo: TargetInfo = { kind: "unknown", name: "?", cwd: null, home: null };
  let modes: Modes = { bracketedPaste: false };

  try {
    const [procReply, modesReply] = await Promise.all([
      options.transport.process().catch(() => ({})),
      options.transport.modes().catch(() => ({ bracketedPaste: false })),
    ]);
    targetInfo = classifyTarget(procReply, options.extraAgents ?? []);
    modes = modesReply;
  } catch {
    // Keep conservative unknown/false defaults
  }

  let history: HistoryEntry[] = historyEnabled ? readHistory(historyFile) : [];
  let status: ComposerState["status"] = "ready";
  let lastError: string | null = null;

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

  const broadcast = (event: string, data: unknown) => {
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
    const chunk = encoder.encode(": keepalive\n\n");
    for (const ctrl of sseClients) {
      try {
        ctrl.enqueue(chunk);
      } catch {
        sseClients.delete(ctrl);
      }
    }
  }, keepaliveMs);

  const isAuthorized = (req: Request, url: URL): boolean => {
    const headerToken = req.headers.get("X-Rex-Token");
    if (headerToken && timingSafeEqualStr(headerToken, token)) return true;
    const cookieToken = parseCookies(req.headers.get("Cookie")).rex_composer_token;
    if (cookieToken && timingSafeEqualStr(cookieToken, token)) return true;
    const queryToken = url.searchParams.get("token");
    if (queryToken && timingSafeEqualStr(queryToken, token)) return true;
    return false;
  };

  const triggerClose = () => {
    broadcast("close", { ok: true });
    setTimeout(() => {
      options.onRequestClose?.();
    }, 50);
  };

  const server = Bun.serve({
    hostname: "127.0.0.1",
    port: options.port ?? 0,
    async fetch(req) {
      const url = new URL(req.url);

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

        if (typeof body.text !== "string") {
          return jsonResponse(400, { ok: false, error: "Missing text field" });
        }

        const enter = typeof body.enter === "boolean" ? body.enter : defaultEnter;
        const force = body.force === true;

        // Refresh target info/modes before planning
        try {
          const [procReply, modesReply] = await Promise.all([
            options.transport.process().catch(() => null),
            options.transport.modes().catch(() => null),
          ]);
          if (procReply) targetInfo = classifyTarget(procReply, options.extraAgents ?? []);
          if (modesReply) modes = modesReply;
        } catch {
          // Use cached targetInfo/modes
        }

        const plan = planSend(body.text, targetInfo, modes, confirmMode, enter);
        if (!plan) {
          return jsonResponse(400, { ok: false, error: "Text is empty" });
        }

        if (plan.confirm && !force) {
          return jsonResponse(200, {
            ok: false,
            needsConfirm: true,
            confirmReason: plan.confirm,
            strippedCount: plan.stripped,
            sanitizedText: plan.text,
          });
        }

        status = "submitting";
        lastError = null;
        broadcast("state", getSnapshot());

        try {
          await options.transport.focusOrigin().catch(() => {});
          await executeSend(options.transport, plan, enterDelayMs);
          if (shouldRecordHistory(plan.text, targetInfo.kind, historyEnabled)) {
            try {
              appendHistory(historyFile, plan.text, targetInfo.cwd);
              history = readHistory(historyFile);
            } catch {
              // History write failure should not fail the send
            }
          }
          status = after === "close" ? "submitted" : "ready";
          broadcast("state", getSnapshot());

          if (after === "close") {
            await options.transport.focusOrigin().catch(() => {});
            triggerClose();
          }
          return jsonResponse(200, { ok: true, submitted: true });
        } catch (err) {
          status = "error";
          lastError = err instanceof Error ? err.message : String(err);
          broadcast("state", getSnapshot());
          return jsonResponse(500, { ok: false, error: lastError });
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
