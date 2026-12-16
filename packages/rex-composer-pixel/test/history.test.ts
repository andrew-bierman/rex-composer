import { describe, expect, test } from "bun:test";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { appendHistory, defaultHistoryFile, readHistory, shouldRecordHistory } from "../src/history";

describe("composer history", () => {
  test("defaultHistoryFile matches rex-composer paths", () => {
    expect(
      defaultHistoryFile({ platform: "darwin", home: "/Users/alice", xdgDataHome: "" }),
    ).toBe("/Users/alice/Library/Application Support/rex-composer/history.jsonl");
    expect(
      defaultHistoryFile({ platform: "darwin", home: "/Users/alice", xdgDataHome: "/xdg" }),
    ).toBe("/xdg/rex-composer/history.jsonl");
    expect(
      defaultHistoryFile({ platform: "linux", home: "/home/alice", xdgDataHome: "" }),
    ).toBe("/home/alice/.local/share/rex-composer/history.jsonl");
  });

  test("shouldRecordHistory respects enabled flag, leading whitespace, and target kind", () => {
    expect(shouldRecordHistory("git status", "shell", true)).toBe(true);
    expect(shouldRecordHistory("explain this", "agent", true)).toBe(true);
    expect(shouldRecordHistory(" secret", "shell", true)).toBe(false);
    expect(shouldRecordHistory("\tsecret", "shell", true)).toBe(false);
    expect(shouldRecordHistory("password", "other", true)).toBe(false);
    expect(shouldRecordHistory("git status", "shell", false)).toBe(false);
  });

  test("appendHistory and readHistory round-trip newest-first and deduplicate", () => {
    const base = path.join(os.homedir(), ".cache", "rex-pixel", "tmp");
    fs.mkdirSync(base, { recursive: true });
    const dir = fs.mkdtempSync(path.join(base, "hist-test-"));
    try {
      const file = path.join(dir, "history.jsonl");
      appendHistory(file, "first", "/tmp/a");
      appendHistory(file, "second", "/tmp/b");
      appendHistory(file, "first", "/tmp/c");
      const entries = readHistory(file);
      expect(entries.map((e) => e.text)).toEqual(["first", "second"]);
      expect(entries[0].cwd).toBe("/tmp/c");
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});
