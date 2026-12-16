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

export function isOnFirstLine(text: string, selectionStart: number): boolean {
  return text.lastIndexOf("\n", Math.max(0, selectionStart - 1)) === -1;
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
