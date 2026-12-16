import type { Theme } from "@zenbu-labs/pixel";

export interface PixelAppConfig {
  bridgeUrl: string;
  transparent: boolean;
  theme?: string;
}

export interface TerminalThemePayload {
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

function rgbaToHex(rgba: readonly [number, number, number, number]): string {
  const toHex = (n: number) =>
    Math.max(0, Math.min(255, Math.round(n)))
      .toString(16)
      .padStart(2, "0");
  return `#${toHex(rgba[0])}${toHex(rgba[1])}${toHex(rgba[2])}`;
}

function isColorDark(rgba: readonly [number, number, number, number]): boolean {
  const [r, g, b] = rgba;
  return (0.299 * r + 0.587 * g + 0.114 * b) / 255 < 0.5;
}

export function formatTerminalThemePayload(t: Theme): TerminalThemePayload {
  return {
    bg: rgbaToHex(t.bg),
    surface: rgbaToHex(t.field),
    surfaceHover: rgbaToHex(t.hover),
    border: rgbaToHex(t.fieldBorder),
    text: rgbaToHex(t.fg),
    textMuted: rgbaToHex(t.muted),
    accent: rgbaToHex(t.accent),
    success: rgbaToHex(t.green),
    danger: rgbaToHex(t.red),
    warn: rgbaToHex(t.yellow),
    isDark: isColorDark(t.bg),
  };
}

export function buildWebViewUrl(
  bridgeUrl: string,
  opts: {
    terminalTheme?: TerminalThemePayload;
    themePreset?: string;
  } = {},
): string {
  const url = new URL(bridgeUrl);
  if (opts.terminalTheme) {
    const b64 = Buffer.from(JSON.stringify(opts.terminalTheme), "utf8").toString("base64url");
    url.searchParams.set("terminalTheme", b64);
  }
  if (opts.themePreset) {
    url.searchParams.set("themePreset", opts.themePreset);
  }
  return url.toString();
}

export function parsePixelAppConfig(
  argv: string[] = process.argv.slice(2),
  env: Record<string, string | undefined> = process.env,
): PixelAppConfig {
  let bridgeUrl = env.REX_COMPOSER_BRIDGE_URL ?? "";
  let transparent = env.REX_COMPOSER_TRANSPARENT === "1";
  let theme = env.REX_COMPOSER_THEME || undefined;

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--url" && i + 1 < argv.length) {
      bridgeUrl = argv[i + 1];
      i += 1;
    } else if (arg === "--transparent") {
      transparent = true;
    } else if (arg === "--theme" && i + 1 < argv.length) {
      theme = argv[i + 1] || undefined;
      i += 1;
    }
  }

  if (!bridgeUrl) {
    throw new Error("Missing bridge URL (--url or REX_COMPOSER_BRIDGE_URL).");
  }

  return { bridgeUrl, transparent, theme };
}
