import { describe, expect, test } from "bun:test";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { appendHistory, defaultHistoryFile, prependHistoryEntry, readHistory, shouldRecordHistory } from "../src/history";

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
    expect(shouldRecordHistory("git status", "shell", true, true)).toBe(true);
    expect(shouldRecordHistory("explain this", "agent", true, true)).toBe(true);
    expect(shouldRecordHistory(" secret", "shell", true, true)).toBe(false);
    expect(shouldRecordHistory("\tsecret", "shell", true, true)).toBe(false);
    expect(shouldRecordHistory("password", "other", true, true)).toBe(false);
    expect(shouldRecordHistory("git status", "shell", false, true)).toBe(false);
  });

  test("shouldRecordHistory leaves out a shell with bracketed paste off, as src/history.rs does", () => {
    expect(shouldRecordHistory("hunter2", "shell", true, false)).toBe(false);
    expect(shouldRecordHistory("explain this", "agent", true, false)).toBe(true);
    expect(shouldRecordHistory("x", "unknown", true, true)).toBe(false);
  });

  test("appendHistory after a torn last line starts a fresh line", () => {
    const base = path.join(os.homedir(), ".cache", "rex-pixel", "tmp");
    fs.mkdirSync(base, { recursive: true });
    const dir = fs.mkdtempSync(path.join(base, "hist-torn-"));
    try {
      const file = path.join(dir, "history.jsonl");
      fs.writeFileSync(file, '{"v":1,"ts":1,"text":"older","cwd":null}\n{"v":1,"ts":2,"te', { mode: 0o644 });
      appendHistory(file, "newer", "/w");
      appendHistory(file, "newest", null);
      const lines = fs.readFileSync(file, "utf8").split("\n");
      expect(lines.length).toBe(5);
      expect(lines[1]).toBe('{"v":1,"ts":2,"te');
      expect(JSON.parse(lines[2])).toMatchObject({ v: 1, text: "newer", cwd: "/w" });
      expect(JSON.parse(lines[3])).toMatchObject({ text: "newest", cwd: null });
      expect(lines[4]).toBe("");
      // The torn record is skipped, not offered as something the user sent
      expect(readHistory(file).map((e) => e.text)).toEqual(["newest", "newer", "older"]);
      // A file from before is tightened
      expect(fs.statSync(file).mode & 0o777).toBe(0o600);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("readHistory tolerates a missing file, a directory, an empty file, and bad records", () => {
    const base = path.join(os.homedir(), ".cache", "rex-pixel", "tmp");
    fs.mkdirSync(base, { recursive: true });
    const dir = fs.mkdtempSync(path.join(base, "hist-bad-"));
    try {
      expect(readHistory(path.join(dir, "absent.jsonl"))).toEqual([]);
      expect(readHistory(dir)).toEqual([]);
      const file = path.join(dir, "history.jsonl");
      fs.writeFileSync(file, "");
      expect(readHistory(file)).toEqual([]);
      fs.writeFileSync(
        file,
        ['{"v":1,"ts":1,"text":"kept"}', '{"v":1,"ts":2,"text":5}', '{"v":1,"ts":3,"text":""}', "", '{"ts":"x","text":"odd ts","cwd":7}'].join(
          "\r\n",
        ),
      );
      expect(readHistory(file)).toEqual([
        { text: "odd ts", ts: undefined, cwd: null, source: "composer" },
        { text: "kept", ts: 1, cwd: null, source: "composer" },
      ]);
      const many = Array.from({ length: 450 }, (_, i) => JSON.stringify({ v: 1, ts: i, text: `cmd ${i}` })).join("\n");
      fs.writeFileSync(file, many);
      const limited = readHistory(file);
      expect(limited.length).toBe(200);
      expect(limited[0].text).toBe("cmd 449");
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("readHistory skips newer schema versions, blank text, and lines that are not records", () => {
    const base = path.join(os.homedir(), ".cache", "rex-pixel", "tmp");
    fs.mkdirSync(base, { recursive: true });
    const dir = fs.mkdtempSync(path.join(base, "hist-schema-"));
    try {
      const file = path.join(dir, "history.jsonl");
      fs.writeFileSync(
        file,
        [
          '{"v":1,"ts":1,"text":"kept"}',
          '{"v":2,"ts":2,"text":"from the future"}',
          '{"v":1,"ts":3,"text":"  \\n"}',
          '{"v":1,"ts":1e999,"text":"no usable time"}',
          "null",
          "5",
          "t\":\"half a record\"}",
          "\0\0\0",
        ].join("\n"),
      );
      expect(readHistory(file)).toEqual([
        { text: "no usable time", ts: undefined, cwd: null, source: "composer" },
        { text: "kept", ts: 1, cwd: null, source: "composer" },
      ]);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("a history path that is a FIFO neither blocks nor has its mode changed", () => {
    const base = path.join(os.homedir(), ".cache", "rex-pixel", "tmp");
    fs.mkdirSync(base, { recursive: true });
    const dir = fs.mkdtempSync(path.join(base, "hist-fifo-"));
    try {
      const fifo = path.join(dir, "pipe");
      expect(Bun.spawnSync(["mkfifo", "-m", "644", fifo]).exitCode).toBe(0);
      expect(readHistory(fifo)).toEqual([]);
      // Opened for reading and writing, so this does not wait for a reader.
      appendHistory(fifo, "x", null);
      expect(fs.statSync(fifo).mode & 0o777).toBe(0o644);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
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

  test("readHistory short-circuits from the tail without parsing older lines beyond limit", () => {
    const base = path.join(os.homedir(), ".cache", "rex-pixel", "tmp");
    fs.mkdirSync(base, { recursive: true });
    const dir = fs.mkdtempSync(path.join(base, "hist-tail-"));
    try {
      const file = path.join(dir, "history.jsonl");
      const lines = [
        "{not-json-old",
        JSON.stringify({ v: 1, ts: 1, text: "oldest", cwd: "/a" }),
        JSON.stringify({ v: 1, ts: 2, text: "second", cwd: "/b" }),
        JSON.stringify({ v: 1, ts: 3, text: "newest", cwd: "/c" }),
        JSON.stringify({ v: 1, ts: 4, text: "second", cwd: "/d" }),
      ];
      fs.writeFileSync(file, `${lines.join("\n")}\n`, "utf8");
      const top2 = readHistory(file, 2);
      expect(top2.map((e) => e.text)).toEqual(["second", "newest"]);
      expect(top2[0].cwd).toBe("/d");
      expect(readHistory(file, 0)).toEqual([]);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("prependHistoryEntry deduplicates, keeps newest first, and respects limit", () => {
    const initial = [
      { text: "b", ts: 2, cwd: "/b", source: "composer" as const },
      { text: "a", ts: 1, cwd: "/a", source: "composer" as const },
    ];
    const deduped = prependHistoryEntry(initial, { text: "a", ts: 3, cwd: "/a2", source: "composer" }, 2);
    expect(deduped.map((e) => [e.text, e.cwd])).toEqual([
      ["a", "/a2"],
      ["b", "/b"],
    ]);
    const capped = prependHistoryEntry(deduped, { text: "c", ts: 4, cwd: "/c", source: "composer" }, 2);
    expect(capped.map((e) => e.text)).toEqual(["c", "a"]);
  });
});
