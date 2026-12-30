import { describe, expect, test } from "bun:test";
import {
  applyTheme,
  parseThemeParams,
  resolveTheme,
  THEME_PRESETS,
  THEME_PRESET_IDS,
  type ThemePalette,
} from "./lib/theme";

describe("theme", () => {
  test("THEME_PRESETS includes auto and all built-in presets", () => {
    expect(THEME_PRESET_IDS).toEqual([
      "auto",
      "dark",
      "light",
      "tokyo-night",
      "catppuccin-mocha",
      "gruvbox-dark",
      "nord",
      "rose-pine",
      "solarized-dark",
      "github-light",
    ]);
    expect(THEME_PRESETS.auto.palette).toBeUndefined();
    for (const id of THEME_PRESET_IDS) {
      if (id === "auto") continue;
      const palette = THEME_PRESETS[id].palette;
      expect(palette).toBeDefined();
      expect(palette!.bg).toMatch(/^#[0-9a-f]{6}$/i);
      expect(palette!.accent).toMatch(/^#[0-9a-f]{6}$/i);
      expect(typeof palette!.isDark).toBe("boolean");
    }
  });

  test("parseThemeParams decodes base64url terminalTheme and themePreset", () => {
    const sample: ThemePalette = {
      bg: "#101112",
      surface: "#18191a",
      surfaceHover: "#222325",
      border: "#2e3033",
      text: "#f0f2f5",
      textMuted: "#9aa0a6",
      accent: "#5d9cff",
      success: "#30a46c",
      danger: "#e5484d",
      warn: "#f5a524",
      isDark: true,
    };
    const b64 = Buffer.from(JSON.stringify(sample), "utf8").toString("base64url");
    const parsed = parseThemeParams(`?token=abc&terminalTheme=${b64}&themePreset=nord`);
    expect(parsed.terminalTheme).toEqual(sample);
    expect(parsed.themePreset).toBe("nord");
  });

  test("parseThemeParams ignores malformed terminalTheme and unknown presets", () => {
    const parsed = parseThemeParams("?terminalTheme=not-valid-json&themePreset=unknown-theme");
    expect(parsed.terminalTheme).toBeUndefined();
    expect(parsed.themePreset).toBeUndefined();
  });

  test("resolveTheme prefers terminalTheme in auto mode and falls back to system scheme", () => {
    const custom: ThemePalette = {
      ...THEME_PRESETS["tokyo-night"].palette!,
      bg: "#010203",
    };
    expect(resolveTheme("auto", custom, false)).toEqual(custom);
    expect(resolveTheme("auto", undefined, true)).toEqual(THEME_PRESETS.dark.palette!);
    expect(resolveTheme("auto", undefined, false)).toEqual(THEME_PRESETS.light.palette!);
    expect(resolveTheme("gruvbox-dark", custom, false)).toEqual(
      THEME_PRESETS["gruvbox-dark"].palette!,
    );
  });

  test("applyTheme sets all CSS custom properties and toggles .dark", () => {
    const props = new Map<string, string>();
    const classes = new Set<string>();
    const fakeRoot = {
      style: {
        setProperty(name: string, value: string) {
          props.set(name, value);
        },
      },
      classList: {
        toggle(name: string, force?: boolean) {
          if (force) classes.add(name);
          else classes.delete(name);
          return classes.has(name);
        },
      },
    } as unknown as HTMLElement;

    applyTheme(THEME_PRESETS["tokyo-night"].palette!, fakeRoot);
    expect(props.get("--bg")).toBe("#1a1b26");
    expect(props.get("--surface")).toBe("#24283b");
    expect(props.get("--surface-hover")).toBe("#2f3549");
    expect(props.get("--border")).toBe("#3b4261");
    expect(props.get("--text")).toBe("#c0caf5");
    expect(props.get("--text-muted")).toBe("#9aa5ce");
    expect(props.get("--accent")).toBe("#7aa2f7");
    expect(props.get("--success")).toBe("#9ece6a");
    expect(props.get("--danger")).toBe("#f7768e");
    expect(props.get("--warn")).toBe("#e0af68");
    expect(classes.has("dark")).toBe(true);

    applyTheme(THEME_PRESETS["github-light"].palette!, fakeRoot);
    expect(props.get("--bg")).toBe("#ffffff");
    expect(classes.has("dark")).toBe(false);
  });

  test("applyTheme skips redundant DOM writes when the palette is unchanged", () => {
    let propertyWrites = 0;
    let classWrites = 0;
    const fakeRoot = {
      style: {
        setProperty() {
          propertyWrites += 1;
        },
      },
      classList: {
        toggle() {
          classWrites += 1;
          return true;
        },
      },
    } as unknown as HTMLElement;

    const palette = THEME_PRESETS["tokyo-night"].palette!;
    applyTheme(palette, fakeRoot);
    expect(propertyWrites).toBe(10);
    expect(classWrites).toBe(1);

    // Same reference and structurally equal clone both skip DOM writes.
    applyTheme(palette, fakeRoot);
    applyTheme({ ...palette }, fakeRoot);
    expect(propertyWrites).toBe(10);
    expect(classWrites).toBe(1);

    // Switching to another palette writes again.
    applyTheme(THEME_PRESETS["github-light"].palette!, fakeRoot);
    expect(propertyWrites).toBe(20);
    expect(classWrites).toBe(2);
  });
});
