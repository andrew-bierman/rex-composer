import { describe, expect, test } from "bun:test";
import {
  countTextMetrics,
  defaultLangForTarget,
  enterAction,
  filterHistory,
  isOnFirstLine,
  isOnLastLine,
} from "./lib/composer-utils";

describe("composer-utils", () => {
  test("countTextMetrics counts lines and characters accurately", () => {
    expect(countTextMetrics("")).toEqual({ lines: 1, chars: 0 });
    expect(countTextMetrics("hello")).toEqual({ lines: 1, chars: 5 });
    expect(countTextMetrics("line1\nline2\nline3")).toEqual({ lines: 3, chars: 17 });
  });

  test("defaultLangForTarget maps target kind to syntax mode", () => {
    expect(defaultLangForTarget("agent")).toBe("markdown");
    expect(defaultLangForTarget("shell")).toBe("bash");
    expect(defaultLangForTarget("other")).toBe("text");
    expect(defaultLangForTarget("unknown")).toBe("text");
  });

  test("filterHistory filters case-insensitively", () => {
    const entries = [
      { text: "git status", source: "composer" as const },
      { text: "Explain the architecture", source: "composer" as const },
      { text: "cargo test --locked", source: "composer" as const },
    ];
    expect(filterHistory(entries, "").length).toBe(3);
    expect(filterHistory(entries, "CARGO").map((e) => e.text)).toEqual(["cargo test --locked"]);
  });

  test("plain or repeated Enter never approves an open confirmation", () => {
    expect(enterAction({ confirmOpen: false, modifier: false, repeat: false })).toBe("send");
    expect(enterAction({ confirmOpen: true, modifier: false, repeat: false })).toBe("ignore");
    expect(enterAction({ confirmOpen: true, modifier: true, repeat: false })).toBe("confirm");
    expect(enterAction({ confirmOpen: true, modifier: true, repeat: true })).toBe("ignore");
    expect(enterAction({ confirmOpen: false, modifier: false, repeat: true })).toBe("ignore");
  });

  test("isOnFirstLine and isOnLastLine detect cursor line boundaries", () => {
    const text = "first\nsecond\nthird";
    expect(isOnFirstLine(text, 0)).toBe(true);
    expect(isOnFirstLine(text, 5)).toBe(true);
    expect(isOnFirstLine(text, 6)).toBe(false);
    expect(isOnLastLine(text, 6)).toBe(false);
    expect(isOnLastLine(text, 13)).toBe(true);
    expect(isOnLastLine(text, text.length)).toBe(true);
  });

  test("isOnFirstLine at the very start of a draft that begins with a newline", () => {
    expect(isOnFirstLine("\nsecond", 0)).toBe(true);
    expect(isOnFirstLine("\nsecond", 1)).toBe(false);
    expect(isOnFirstLine("", 0)).toBe(true);
    expect(isOnLastLine("first\n", 5)).toBe(false);
    expect(isOnLastLine("first\n", 6)).toBe(true);
  });
});
