import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import type { TargetKind } from "./rex";

export interface HistoryEntry {
  text: string;
  ts?: number;
  cwd?: string | null;
  source: "composer";
}

interface SavedHistoryRecord {
  v?: number;
  ts?: number;
  text?: string;
  cwd?: string | null;
}

export function defaultHistoryFile(
  env: {
    platform?: NodeJS.Platform;
    xdgDataHome?: string;
    home?: string;
  } = {},
): string {
  const platform = env.platform ?? process.platform;
  const home = env.home ?? process.env.HOME ?? os.homedir();
  const xdg = env.xdgDataHome ?? process.env.XDG_DATA_HOME;

  if (platform === "darwin") {
    if (xdg) {
      return path.join(xdg, "rex-composer", "history.jsonl");
    }
    return path.join(home, "Library", "Application Support", "rex-composer", "history.jsonl");
  }

  const dataDir = xdg || path.join(home, ".local", "share");
  return path.join(dataDir, "rex-composer", "history.jsonl");
}

export function prependHistoryEntry(
  history: HistoryEntry[],
  entry: HistoryEntry,
  limit = 200,
): HistoryEntry[] {
  if (limit <= 0) return [];
  const next: HistoryEntry[] = [entry];
  for (const item of history) {
    if (next.length >= limit) break;
    if (item.text === entry.text) continue;
    next.push(item);
  }
  return next;
}

export function readHistory(filePath: string, limit = 200): HistoryEntry[] {
  if (!filePath || limit <= 0) return [];
  let raw: string;
  try {
    // Reading a FIFO waits for a writer that may never come.
    if (!fs.statSync(filePath).isFile()) return [];
    raw = fs.readFileSync(filePath, "utf8");
  } catch {
    return [];
  }

  // Scan backwards from the end so large histories only JSON.parse enough tail
  // lines to fill `limit` unique entries.
  const lines = raw.split("\n");
  const seen = new Set<string>();
  const deduped: HistoryEntry[] = [];
  for (let i = lines.length - 1; i >= 0; i -= 1) {
    const trimmed = lines[i].trim();
    if (!trimmed) continue;
    let rec: SavedHistoryRecord | null;
    try {
      rec = JSON.parse(trimmed) as SavedHistoryRecord | null;
    } catch {
      // A torn record is not something the user sent.
      continue;
    }
    if (rec === null || typeof rec !== "object") continue;
    // Written by a newer version, whose fields may mean something else
    if (typeof rec.v === "number" && rec.v > 1) continue;
    if (typeof rec.text !== "string" || rec.text.trim() === "") continue;
    if (seen.has(rec.text)) continue;
    seen.add(rec.text);
    deduped.push({
      text: rec.text,
      ts: Number.isFinite(rec.ts) ? rec.ts : undefined,
      cwd: typeof rec.cwd === "string" ? rec.cwd : null,
      source: "composer",
    });
    if (deduped.length >= limit) break;
  }
  return deduped;
}

/**
 * As in src/history.rs: sends are stored in plaintext, so a shell with
 * bracketed paste off is left out. A `bash -c` script reading a password
 * looks like a prompt otherwise.
 */
export function shouldRecordHistory(
  text: string,
  kind: TargetKind,
  enabled: boolean,
  bracketedPaste: boolean,
): boolean {
  return (
    enabled &&
    !text.startsWith(" ") &&
    !text.startsWith("\t") &&
    ((kind === "shell" && bracketedPaste) || kind === "agent")
  );
}

/** Whether the last line was torn: the file does not end in a newline. */
function endsMidLine(fd: number, size: number): boolean {
  if (size === 0) return false;
  const last = Buffer.alloc(1);
  fs.readSync(fd, last, 0, 1, size - 1);
  return last[0] !== 0x0a;
}

export function appendHistory(
  filePath: string,
  text: string,
  cwd: string | null,
): HistoryEntry | null {
  const dir = path.dirname(filePath);
  if (dir && dir !== ".") {
    fs.mkdirSync(dir, { recursive: true, mode: 0o700 });
  }
  const ts = Date.now() / 1000;
  const rec = JSON.stringify({
    v: 1,
    ts,
    text,
    cwd,
  });
  // Read access shows whether the last line was torn.
  const fd = fs.openSync(filePath, "a+", 0o600);
  try {
    // A history file pointed at /dev/null must not change the mode of the
    // device, and only a regular file has a last line to look at.
    const stat = fs.fstatSync(fd);
    const regular = stat.isFile();
    // After a torn last line, start on a fresh line, or both records would be
    // unreadable. One write, so composers sending at once do not interleave.
    fs.writeSync(fd, `${regular && endsMidLine(fd, stat.size) ? "\n" : ""}${rec}\n`, undefined, "utf8");
    if (regular && process.platform !== "win32") {
      try {
        fs.fchmodSync(fd, 0o600);
      } catch {
        // Ignore chmod errors on non-standard filesystems
      }
    }
    return regular ? { text, ts, cwd, source: "composer" } : null;
  } finally {
    fs.closeSync(fd);
  }
}
