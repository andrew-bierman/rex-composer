import React from "react";
import { createRoot, WebView, type EngineKeyEvent, type OpenWindowPolicy } from "@zenbu-labs/pixel";

export interface PixelAppConfig {
  bridgeUrl: string;
  transparent: boolean;
}

export function parsePixelAppConfig(
  argv: string[] = process.argv.slice(2),
  env: Record<string, string | undefined> = process.env,
): PixelAppConfig {
  let bridgeUrl = env.REX_COMPOSER_BRIDGE_URL ?? "";
  let transparent = env.REX_COMPOSER_TRANSPARENT === "1";

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--url" && i + 1 < argv.length) {
      bridgeUrl = argv[i + 1];
      i += 1;
    } else if (arg === "--transparent") {
      transparent = true;
    }
  }

  if (!bridgeUrl) {
    throw new Error("Missing bridge URL (--url or REX_COMPOSER_BRIDGE_URL).");
  }

  return { bridgeUrl, transparent };
}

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

  root.render(
    <WebView
      src={config.bridgeUrl}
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
