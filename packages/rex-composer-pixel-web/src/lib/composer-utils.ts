import type { HistoryEntry, TargetKind } from "../api/types";

export type HighlightLang = "bash" | "markdown" | "text";

export interface TextMetrics {
  lines: number;
  chars: number;
}

export function countTextMetrics(text: string): TextMetrics {
  if (text.length === 0) {
    return { lines: 1, chars: 0 };
  }
  let lines = 1;
  for (let i = 0; i < text.length; i += 1) {
    if (text.charCodeAt(i) === 10) {
      lines += 1;
    }
  }
  return { lines, chars: text.length };
}

export function defaultLangForTarget(kind: TargetKind): HighlightLang {
  if (kind === "agent") return "markdown";
  if (kind === "shell") return "bash";
  return "text";
}

export function filterHistory(entries: HistoryEntry[], query: string): HistoryEntry[] {
  const needle = query.trim().toLowerCase();
  if (!needle) return entries;
  return entries.filter((entry) => entry.text.toLowerCase().includes(needle));
}

/**
 * What Enter does. While a confirmation is open, plain Enter and key repeat do
 * nothing: the user has just pressed Enter to submit, and a double tap must not
 * approve a send that was flagged as risky.
 */
export function enterAction(key: {
  confirmOpen: boolean;
  modifier: boolean;
  repeat: boolean;
}): "send" | "confirm" | "ignore" {
  if (key.repeat) return "ignore";
  if (!key.confirmOpen) return "send";
  return key.modifier ? "confirm" : "ignore";
}

export function isOnFirstLine(text: string, selectionStart: number): boolean {
  // lastIndexOf(…, 0) still looks at index 0, so a draft that starts with a
  // newline needs the cursor-at-start case spelled out.
  if (selectionStart <= 0) return true;
  return text.lastIndexOf("\n", selectionStart - 1) === -1;
}

export function isOnLastLine(text: string, selectionEnd: number): boolean {
  return text.indexOf("\n", selectionEnd) === -1;
}

export function formatRelativeTime(ts?: number): string {
  if (!ts || !Number.isFinite(ts)) return "";
  const diffSec = Math.max(0, Math.floor(Date.now() / 1000 - ts));
  if (diffSec < 60) return "just now";
  if (diffSec < 3600) return `${Math.floor(diffSec / 60)}m ago`;
  if (diffSec < 86400) return `${Math.floor(diffSec / 3600)}h ago`;
  return `${Math.floor(diffSec / 86400)}d ago`;
}
