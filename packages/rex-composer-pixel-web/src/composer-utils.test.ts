import { describe, expect, test } from "bun:test";
import {
  countTextMetrics,
  defaultLangForTarget,
  enterAction,
  escapeAction,
  filterHistory,
  isOnFirstLine,
  isOnLastLine,
  moveSelection,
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

  test("filterHistory requires every term, in any order", () => {
    const entries = [
      { text: "git commit --amend", source: "composer" as const },
      { text: "git status", source: "composer" as const },
      { text: "Explain this\ncommit in Git terms", source: "composer" as const },
    ];
    expect(filterHistory(entries, "commit git").map((e) => e.text)).toEqual([
      "git commit --amend",
      "Explain this\ncommit in Git terms",
    ]);
    expect(filterHistory(entries, "  GIT \t stat ").map((e) => e.text)).toEqual(["git status"]);
    expect(filterHistory(entries, "git cargo")).toEqual([]);
    expect(filterHistory(entries, "   ")).toEqual(entries);
  });

  test("moveSelection stays inside the list", () => {
    expect(moveSelection(0, 1, 3)).toBe(1);
    expect(moveSelection(2, 1, 3)).toBe(2);
    expect(moveSelection(0, -1, 3)).toBe(0);
    // The list shrank under the selection
    expect(moveSelection(9, 0, 3)).toBe(2);
    expect(moveSelection(-1, 0, 3)).toBe(0);
  });

  test("moveSelection has nothing to select in an empty list", () => {
    expect(moveSelection(0, 0, 0)).toBe(-1);
    expect(moveSelection(0, 1, 0)).toBe(-1);
    expect(moveSelection(-1, -1, 0)).toBe(-1);
  });

  test("escapeAction needs a second press to drop an unsent draft", () => {
    const idle = { confirmOpen: false, historyOpen: false, hasDraft: false, discardArmed: false };
    expect(escapeAction(idle)).toBe("cancel");
    expect(escapeAction({ ...idle, hasDraft: true })).toBe("arm-discard");
    expect(escapeAction({ ...idle, hasDraft: true, discardArmed: true })).toBe("cancel");
  });

  test("escapeAction closes the confirmation, then history, before the draft", () => {
    const all = { confirmOpen: true, historyOpen: true, hasDraft: true, discardArmed: true };
    expect(escapeAction(all)).toBe("dismiss-confirm");
    expect(escapeAction({ ...all, confirmOpen: false })).toBe("close-history");
    expect(escapeAction({ ...all, confirmOpen: false, historyOpen: false })).toBe("cancel");
    // An empty draft does not skip the open layers
    expect(escapeAction({ ...all, hasDraft: false })).toBe("dismiss-confirm");
    expect(escapeAction({ ...all, confirmOpen: false, hasDraft: false })).toBe("close-history");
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
