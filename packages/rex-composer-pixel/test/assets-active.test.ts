import { describe, expect, test } from "bun:test";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { activeDirFor, isActiveComposer, registerActive } from "../src/active";
import { createAssetResolver, mimeForPath } from "../src/assets";

describe("pixel assets and active-composer markers", () => {
  test("createAssetResolver serves disk files, rejects path traversal, and reuses placeholder", () => {
    const base = path.join(os.homedir(), ".cache", "rex-pixel", "tmp");
    fs.mkdirSync(base, { recursive: true });
    const dir = fs.mkdtempSync(path.join(base, "assets-test-"));
    try {
      fs.writeFileSync(path.join(dir, "index.html"), "<h1>ok</h1>", "utf8");
      const resolveDisk = createAssetResolver(dir);
      const hit = resolveDisk("/");
      expect(hit).not.toBeNull();
      expect(hit!.mime).toBe("text/html; charset=utf-8");
      expect(Buffer.from(hit!.body).toString("utf8")).toBe("<h1>ok</h1>");
      expect(resolveDisk("/../secret")).toBeNull();
      expect(resolveDisk("/\0bad")).toBeNull();
      expect(resolveDisk("/missing.js")).toBeNull();

      const resolveEmpty = createAssetResolver(path.join(dir, "does-not-exist"));
      const p1 = resolveEmpty("/");
      const p2 = resolveEmpty("/index.html");
      expect(p1).not.toBeNull();
      expect(p1).toBe(p2);
      expect(mimeForPath("app.mjs")).toBe("text/javascript; charset=utf-8");
      expect(mimeForPath("unknown.bin")).toBe("application/octet-stream");
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("registerActive enforces private permissions and cleans up on release", () => {
    const base = path.join(os.homedir(), ".cache", "rex-pixel", "tmp");
    fs.mkdirSync(base, { recursive: true });
    const dir = fs.mkdtempSync(path.join(base, "active-test-"));
    try {
      const historyFile = path.join(dir, "history.jsonl");
      const activeDir = activeDirFor(historyFile);
      fs.mkdirSync(activeDir, { recursive: true, mode: 0o755 });
      if (process.platform !== "win32") {
        fs.chmodSync(activeDir, 0o755);
      }
      const release = registerActive(activeDir, "block:abc");
      try {
        expect(isActiveComposer(activeDir, "block:abc")).toBe(true);
        if (process.platform !== "win32") {
          expect(fs.statSync(activeDir).mode & 0o777).toBe(0o700);
          const marker = path.join(activeDir, "block_abc");
          expect(fs.statSync(marker).mode & 0o777).toBe(0o600);
        }
      } finally {
        release();
      }
      expect(isActiveComposer(activeDir, "block:abc")).toBe(false);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});
