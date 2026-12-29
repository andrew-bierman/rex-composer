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

/** Entries that contain every whitespace-separated term, in any order. */
export function filterHistory(entries: HistoryEntry[], query: string): HistoryEntry[] {
  const terms = query.toLowerCase().split(/\s+/).filter(Boolean);
  if (terms.length === 0) return entries;
  return entries.filter((entry) => {
    const text = entry.text.toLowerCase();
    return terms.every((term) => text.includes(term));
  });
}

/** Move a list selection, clamped to the list. -1 when the list is empty. */
export function moveSelection(index: number, delta: number, length: number): number {
  if (length <= 0) return -1;
  return Math.max(0, Math.min(index + delta, length - 1));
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

/**
 * What Esc (or the Cancel button) does. It closes the topmost thing first, and
 * an unsent draft takes a second press.
 */
export function escapeAction(ui: {
  confirmOpen: boolean;
  historyOpen: boolean;
  hasDraft: boolean;
  discardArmed: boolean;
}): "dismiss-confirm" | "close-history" | "arm-discard" | "cancel" {
  if (ui.confirmOpen) return "dismiss-confirm";
  if (ui.historyOpen) return "close-history";
  if (ui.hasDraft && !ui.discardArmed) return "arm-discard";
  return "cancel";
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
