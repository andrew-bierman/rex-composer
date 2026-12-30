import type { ComposerState, SubmitRequest, SubmitResponse } from "./types";

let cachedToken: string | null = null;

export function getAuthToken(): string {
  if (cachedToken !== null) return cachedToken;
  if (typeof window === "undefined") return "";
  const params = new URLSearchParams(window.location.search);
  const token = params.get("token") ?? "";
  cachedToken = token;
  return token;
}

const EMPTY_HEADERS: Record<string, string> = {};
const JSON_ONLY_HEADERS: Record<string, string> = { "Content-Type": "application/json" };
let cachedHeaderToken: string | null = null;
let cachedAuthHeaders: Record<string, string> = EMPTY_HEADERS;
let cachedJsonHeaders: Record<string, string> = JSON_ONLY_HEADERS;

function authHeaders(json = false): Record<string, string> {
  const token = getAuthToken();
  if (token !== cachedHeaderToken) {
    cachedHeaderToken = token;
    cachedAuthHeaders = token ? { "X-Rex-Token": token } : EMPTY_HEADERS;
    cachedJsonHeaders = token
      ? { "X-Rex-Token": token, "Content-Type": "application/json" }
      : JSON_ONLY_HEADERS;
  }
  return json ? cachedJsonHeaders : cachedAuthHeaders;
}

export async function fetchState(): Promise<ComposerState> {
  const res = await fetch("/api/state", {
    headers: authHeaders(),
  });
  if (!res.ok) {
    throw new Error(`Failed to fetch state (${res.status})`);
  }
  return (await res.json()) as ComposerState;
}

export async function submitText(payload: SubmitRequest): Promise<SubmitResponse> {
  const res = await fetch("/api/submit", {
    method: "POST",
    headers: authHeaders(true),
    body: JSON.stringify(payload),
  });
  let body: SubmitResponse | null = null;
  try {
    body = (await res.json()) as SubmitResponse;
  } catch {
    if (!res.ok) {
      throw new Error(`Submit failed (${res.status})`);
    }
    throw new Error("Invalid response from composer bridge");
  }
  if (!res.ok && !body.needsConfirm) {
    throw new Error(body.error ?? `Submit failed (${res.status})`);
  }
  return body;
}

export async function cancelComposer(): Promise<void> {
  await fetch("/api/cancel", {
    method: "POST",
    headers: authHeaders(),
  });
}

export function subscribeEvents(handlers: {
  onState: (state: ComposerState) => void;
  onClose?: () => void;
  onError?: () => void;
}): () => void {
  const token = getAuthToken();
  const url = token ? `/api/events?token=${encodeURIComponent(token)}` : "/api/events";
  const source = new EventSource(url);

  source.addEventListener("state", (event) => {
    try {
      const next = JSON.parse((event as MessageEvent<string>).data) as ComposerState;
      handlers.onState(next);
    } catch {
      // Ignore malformed SSE payload
    }
  });

  source.addEventListener("close", () => {
    source.close();
    handlers.onClose?.();
  });

  source.onerror = () => {
    handlers.onError?.();
  };

  return () => {
    source.close();
  };
}
