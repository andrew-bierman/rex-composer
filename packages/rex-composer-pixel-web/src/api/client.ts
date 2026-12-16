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

function authHeaders(extra: Record<string, string> = {}): Record<string, string> {
  const token = getAuthToken();
  return token
    ? { "X-Rex-Token": token, ...extra }
    : { ...extra };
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
    headers: authHeaders({ "Content-Type": "application/json" }),
    body: JSON.stringify(payload),
  });
  const body = (await res.json()) as SubmitResponse;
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
