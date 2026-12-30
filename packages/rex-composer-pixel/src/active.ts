import fs from "node:fs";
import path from "node:path";

// Markers for panes that hold a composer: `active/<block>` next to the history
// file, with the composer's PID. The TUI (src/main.rs) and the Lua plugin read
// and write the same files, so each sees the others' composers.

export function activeDirFor(historyFile: string): string {
  return path.join(path.dirname(historyFile), "active");
}

function markerPath(activeDir: string, blockId: string): string {
  return path.join(activeDir, blockId.replace(/[^A-Za-z0-9_-]/gu, "_"));
}

function pidAlive(pid: number): boolean {
  // 0 would address the process group, and nothing past pid_t is a process.
  if (pid === 0 || pid > 0x7fffffff) return false;
  try {
    process.kill(pid, 0);
    return true;
  } catch (err) {
    // It exists but belongs to someone else
    return (err as NodeJS.ErrnoException).code === "EPERM";
  }
}

function readPid(file: string): number | null {
  try {
    const raw = fs.readFileSync(file, "utf8").trim();
    return /^\d+$/.test(raw) ? Number(raw) : null;
  } catch {
    return null;
  }
}

/** Whether a live composer runs in `blockId`. Removes the marker of a dead one. */
export function isActiveComposer(activeDir: string, blockId: string): boolean {
  const file = markerPath(activeDir, blockId);
  const pid = readPid(file);
  if (pid === null) return false;
  if (pidAlive(pid)) return true;
  fs.rmSync(file, { force: true });
  return false;
}

/**
 * Mark `blockId` as holding this composer. Returns what removes the marker. A
 * marker that cannot be written must not keep the composer from opening.
 */
export function registerActive(activeDir: string, blockId: string): () => void {
  const file = markerPath(activeDir, blockId);
  try {
    // Runs before the first history write, so this creates the data directory.
    fs.mkdirSync(activeDir, { recursive: true, mode: 0o700 });
    if (process.platform !== "win32") {
      try {
        if ((fs.statSync(activeDir).mode & 0o077) !== 0) {
          fs.chmodSync(activeDir, 0o700);
        }
      } catch {
        // Ignore chmod errors on non-standard filesystems
      }
    }
    fs.writeFileSync(file, String(process.pid), { mode: 0o600 });
    if (process.platform !== "win32") {
      try {
        if ((fs.statSync(file).mode & 0o077) !== 0) {
          fs.chmodSync(file, 0o600);
        }
      } catch {
        // Ignore chmod errors on non-standard filesystems
      }
    }
  } catch {
    return () => {};
  }
  return () => {
    if (readPid(file) !== process.pid) return;
    try {
      fs.rmSync(file, { force: true });
    } catch {
      // The next composer sees a dead PID
    }
  };
}
