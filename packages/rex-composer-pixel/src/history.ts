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

export function readHistory(filePath: string, limit = 200): HistoryEntry[] {
  if (!filePath || !fs.existsSync(filePath)) return [];
  let raw: string;
  try {
    raw = fs.readFileSync(filePath, "utf8");
  } catch {
    return [];
  }

  const parsed: HistoryEntry[] = [];
  for (const line of raw.split("\n")) {
    const trimmed = line.trim();
    if (!trimmed) continue;
    if (trimmed.startsWith("{")) {
      try {
        const rec = JSON.parse(trimmed) as SavedHistoryRecord;
        if (typeof rec.text === "string" && rec.text.length > 0) {
          parsed.push({
            text: rec.text,
            ts: typeof rec.ts === "number" ? rec.ts : undefined,
            cwd: typeof rec.cwd === "string" ? rec.cwd : null,
            source: "composer",
          });
        }
        continue;
      } catch {
        // Fall through to plain-line fallback
      }
    }
    parsed.push({ text: trimmed, source: "composer" });
  }

  // Newest first, deduplicated by text
  const seen = new Set<string>();
  const deduped: HistoryEntry[] = [];
  for (let i = parsed.length - 1; i >= 0; i -= 1) {
    const item = parsed[i];
    if (seen.has(item.text)) continue;
    seen.add(item.text);
    deduped.push(item);
    if (deduped.length >= limit) break;
  }
  return deduped;
}

export function shouldRecordHistory(
  text: string,
  kind: TargetKind,
  enabled: boolean,
): boolean {
  return (
    enabled &&
    !text.startsWith(" ") &&
    !text.startsWith("\t") &&
    (kind === "shell" || kind === "agent")
  );
}

export function appendHistory(
  filePath: string,
  text: string,
  cwd: string | null,
): void {
  const dir = path.dirname(filePath);
  if (dir && dir !== ".") {
    fs.mkdirSync(dir, { recursive: true, mode: 0o700 });
  }
  const rec = JSON.stringify({
    v: 1,
    ts: Date.now() / 1000,
    text,
    cwd,
  });
  const fd = fs.openSync(filePath, "a", 0o600);
  try {
    fs.writeSync(fd, `${rec}\n`, undefined, "utf8");
    if (process.platform !== "win32") {
      try {
        fs.fchmodSync(fd, 0o600);
      } catch {
        // Ignore chmod errors on non-standard filesystems
      }
    }
  } finally {
    fs.closeSync(fd);
  }
}
