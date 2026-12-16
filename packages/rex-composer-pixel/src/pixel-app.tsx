import React from "react";
import {
  createRoot,
  makeTheme,
  WebView,
  type EngineKeyEvent,
  type OpenWindowPolicy,
} from "@zenbu-labs/pixel";
import {
  buildWebViewUrl,
  formatTerminalThemePayload,
  parsePixelAppConfig,
  type PixelAppConfig,
  type TerminalThemePayload,
} from "./pixel-config";

export {
  buildWebViewUrl,
  formatTerminalThemePayload,
  parsePixelAppConfig,
  type PixelAppConfig,
  type TerminalThemePayload,
};

const denyExternalWindows: OpenWindowPolicy = "deny";

export function startPixelApp(config: PixelAppConfig = parsePixelAppConfig()): void {
  const root = createRoot({
    name: "rex-composer",
    onKey: (event: EngineKeyEvent) => {
      if (
        event.kind === "press" &&
        event.mods.ctrl &&
        !event.mods.alt &&
        !event.mods.super &&
        event.key.toLowerCase() === "q"
      ) {
        root.stop(0);
        return true;
      }
      return false;
    },
    onQuit: () => {
      root.stop(0);
    },
  });

  let terminalTheme: TerminalThemePayload | undefined;
  try {
    const colors = root.info?.colors;
    if (colors) {
      terminalTheme = formatTerminalThemePayload(makeTheme(colors));
    }
  } catch {
    // Ignore if terminal colors are unavailable
  }

  const webViewSrc = buildWebViewUrl(config.bridgeUrl, {
    terminalTheme,
    themePreset: config.theme,
  });

  root.render(
    <WebView
      src={webViewSrc}
      style={{ width: "100%", height: "100%" }}
      autoFocus
      clipboardRead
      onOpenWindow={denyExternalWindows}
      browserWindowOptions={config.transparent ? { transparent: true } : undefined}
    />,
  );
}

if (
  Boolean(process.versions?.electron) ||
  (typeof require !== "undefined" && typeof module !== "undefined" && require.main === module) ||
  import.meta.main
) {
  startPixelApp();
}
