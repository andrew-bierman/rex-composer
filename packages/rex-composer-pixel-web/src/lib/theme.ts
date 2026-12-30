export interface ThemePalette {
  bg: string;
  surface: string;
  surfaceHover: string;
  border: string;
  text: string;
  textMuted: string;
  accent: string;
  success: string;
  danger: string;
  warn: string;
  isDark: boolean;
}

export type ThemePresetId =
  | "auto"
  | "dark"
  | "light"
  | "tokyo-night"
  | "catppuccin-mocha"
  | "gruvbox-dark"
  | "nord"
  | "rose-pine"
  | "solarized-dark"
  | "github-light";

export interface ThemePresetDefinition {
  label: string;
  palette?: ThemePalette;
}

export const THEME_PRESETS: Record<ThemePresetId, ThemePresetDefinition> = {
  auto: {
    label: "Auto",
  },
  dark: {
    label: "Dark",
    palette: {
      bg: "#0c0c0e",
      surface: "#141417",
      surfaceHover: "#1d1d22",
      border: "#25252b",
      text: "#ececf0",
      textMuted: "#9898a3",
      accent: "#3b82f6",
      success: "#22c55e",
      danger: "#ef4444",
      warn: "#f59e0b",
      isDark: true,
    },
  },
  light: {
    label: "Light",
    palette: {
      bg: "#ffffff",
      surface: "#f7f7f8",
      surfaceHover: "#ececef",
      border: "#e2e2e6",
      text: "#111114",
      textMuted: "#5c5c66",
      accent: "#2563eb",
      success: "#16a34a",
      danger: "#dc2626",
      warn: "#d97706",
      isDark: false,
    },
  },
  "tokyo-night": {
    label: "Tokyo Night",
    palette: {
      bg: "#1a1b26",
      surface: "#24283b",
      surfaceHover: "#2f3549",
      border: "#3b4261",
      text: "#c0caf5",
      textMuted: "#9aa5ce",
      accent: "#7aa2f7",
      success: "#9ece6a",
      danger: "#f7768e",
      warn: "#e0af68",
      isDark: true,
    },
  },
  "catppuccin-mocha": {
    label: "Catppuccin Mocha",
    palette: {
      bg: "#1e1e2e",
      surface: "#181825",
      surfaceHover: "#313244",
      border: "#45475a",
      text: "#cdd6f4",
      textMuted: "#a6adc8",
      accent: "#89b4fa",
      success: "#a6e3a1",
      danger: "#f38ba8",
      warn: "#f9e2af",
      isDark: true,
    },
  },
  "gruvbox-dark": {
    label: "Gruvbox Dark",
    palette: {
      bg: "#282828",
      surface: "#32302f",
      surfaceHover: "#3c3836",
      border: "#504945",
      text: "#ebdbb2",
      textMuted: "#a89984",
      accent: "#83a598",
      success: "#b8bb26",
      danger: "#fb4934",
      warn: "#fabd2f",
      isDark: true,
    },
  },
  nord: {
    label: "Nord",
    palette: {
      bg: "#2e3440",
      surface: "#3b4252",
      surfaceHover: "#434c5e",
      border: "#4c566a",
      text: "#eceff4",
      textMuted: "#d8dee9",
      accent: "#88c0d0",
      success: "#a3be8c",
      danger: "#bf616a",
      warn: "#ebcb8b",
      isDark: true,
    },
  },
  "rose-pine": {
    label: "Rosé Pine",
    palette: {
      bg: "#191724",
      surface: "#1f1d2e",
      surfaceHover: "#26233a",
      border: "#403d52",
      text: "#e0def4",
      textMuted: "#908caa",
      accent: "#c4a7e7",
      success: "#9ccfd8",
      danger: "#eb6f92",
      warn: "#f6c177",
      isDark: true,
    },
  },
  "solarized-dark": {
    label: "Solarized Dark",
    palette: {
      bg: "#002b36",
      surface: "#073642",
      surfaceHover: "#0e4654",
      border: "#1a5261",
      text: "#fdf6e3",
      textMuted: "#93a1a1",
      accent: "#268bd2",
      success: "#859900",
      danger: "#dc322f",
      warn: "#b58900",
      isDark: true,
    },
  },
  "github-light": {
    label: "GitHub Light",
    palette: {
      bg: "#ffffff",
      surface: "#f6f8fa",
      surfaceHover: "#eaeef2",
      border: "#d0d7de",
      text: "#1f2328",
      textMuted: "#656d76",
      accent: "#0969da",
      success: "#1a7f37",
      danger: "#cf222e",
      warn: "#9a6700",
      isDark: false,
    },
  },
};

export const THEME_PRESET_IDS = Object.keys(THEME_PRESETS) as ThemePresetId[];

export function isThemePresetId(value: string | null | undefined): value is ThemePresetId {
  return typeof value === "string" && Object.prototype.hasOwnProperty.call(THEME_PRESETS, value);
}

const UTF8_DECODER = new TextDecoder();

function decodeBase64Url(input: string): string {
  const normalized = input.replace(/-/g, "+").replace(/_/g, "/");
  const padLen = (4 - (normalized.length % 4)) % 4;
  const padded = normalized + "=".repeat(padLen);
  const binary = atob(padded);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) {
    bytes[i] = binary.charCodeAt(i);
  }
  return UTF8_DECODER.decode(bytes);
}

const REQUIRED_COLOR_KEYS: readonly (keyof Omit<ThemePalette, "isDark">)[] = [
  "bg",
  "surface",
  "surfaceHover",
  "border",
  "text",
  "textMuted",
  "accent",
  "success",
  "danger",
  "warn",
];

function isValidThemePalette(value: unknown): value is ThemePalette {
  if (!value || typeof value !== "object") return false;
  const record = value as Record<string, unknown>;
  for (const key of REQUIRED_COLOR_KEYS) {
    if (typeof record[key] !== "string" || record[key].length === 0) {
      return false;
    }
  }
  return typeof record.isDark === "boolean";
}

export interface ParsedThemeParams {
  terminalTheme?: ThemePalette;
  themePreset?: ThemePresetId;
}

export function parseThemeParams(search: string): ParsedThemeParams {
  const params = new URLSearchParams(search);
  const result: ParsedThemeParams = {};

  const rawTerminal = params.get("terminalTheme");
  if (rawTerminal) {
    try {
      const parsed: unknown = JSON.parse(decodeBase64Url(rawTerminal));
      if (isValidThemePalette(parsed)) {
        result.terminalTheme = parsed;
      }
    } catch {
      // Ignore malformed terminalTheme query param
    }
  }

  const rawPreset = params.get("themePreset");
  if (isThemePresetId(rawPreset)) {
    result.themePreset = rawPreset;
  }

  return result;
}

export function resolveTheme(
  presetId: ThemePresetId,
  terminalTheme?: ThemePalette,
  systemDark = true,
): ThemePalette {
  if (presetId === "auto") {
    if (terminalTheme) return terminalTheme;
    return systemDark ? THEME_PRESETS.dark.palette! : THEME_PRESETS.light.palette!;
  }
  return (
    THEME_PRESETS[presetId]?.palette ??
    (systemDark ? THEME_PRESETS.dark.palette! : THEME_PRESETS.light.palette!)
  );
}

const appliedThemes = new WeakMap<HTMLElement, ThemePalette>();

function palettesEqual(a: ThemePalette, b: ThemePalette): boolean {
  return (
    a === b ||
    (a.isDark === b.isDark &&
      a.bg === b.bg &&
      a.surface === b.surface &&
      a.surfaceHover === b.surfaceHover &&
      a.border === b.border &&
      a.text === b.text &&
      a.textMuted === b.textMuted &&
      a.accent === b.accent &&
      a.success === b.success &&
      a.danger === b.danger &&
      a.warn === b.warn)
  );
}

export function applyTheme(
  palette: ThemePalette,
  root: HTMLElement = document.documentElement,
): void {
  const prev = appliedThemes.get(root);
  if (prev && palettesEqual(prev, palette)) {
    return;
  }
  root.style.setProperty("--bg", palette.bg);
  root.style.setProperty("--surface", palette.surface);
  root.style.setProperty("--surface-hover", palette.surfaceHover);
  root.style.setProperty("--border", palette.border);
  root.style.setProperty("--text", palette.text);
  root.style.setProperty("--text-muted", palette.textMuted);
  root.style.setProperty("--accent", palette.accent);
  root.style.setProperty("--success", palette.success);
  root.style.setProperty("--danger", palette.danger);
  root.style.setProperty("--warn", palette.warn);
  root.classList.toggle("dark", palette.isDark);
  appliedThemes.set(root, palette);
}
