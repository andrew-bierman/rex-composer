import fs from "node:fs";
import path from "node:path";
import { GENERATED_ASSETS, type EmbeddedAsset } from "./assets.generated";

export interface ResolvedAsset {
  mime: string;
  body: Uint8Array;
}

const MIME_TYPES: Record<string, string> = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".mjs": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".json": "application/json; charset=utf-8",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".jpg": "image/jpeg",
  ".jpeg": "image/jpeg",
  ".webp": "image/webp",
  ".woff2": "font/woff2",
  ".woff": "font/woff",
  ".txt": "text/plain; charset=utf-8",
};

const PLACEHOLDER_HTML = `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <title>Rex Composer</title>
</head>
<body>
  <div id="root">Rex Composer Web UI not built yet.</div>
</body>
</html>
`;

const TEXT_ENCODER = new TextEncoder();
const PLACEHOLDER_ASSET: ResolvedAsset = {
  mime: "text/html; charset=utf-8",
  body: TEXT_ENCODER.encode(PLACEHOLDER_HTML),
};

export function mimeForPath(filePath: string): string {
  const ext = path.extname(filePath).toLowerCase();
  return MIME_TYPES[ext] ?? "application/octet-stream";
}

function decodeEmbedded(asset: EmbeddedAsset): ResolvedAsset {
  const body =
    asset.encoding === "base64"
      ? new Uint8Array(Buffer.from(asset.content, "base64"))
      : TEXT_ENCODER.encode(asset.content);
  return { mime: asset.mime, body };
}

export function createAssetResolver(webDistDir?: string): (requestPath: string) => ResolvedAsset | null {
  const hasGenerated = Object.keys(GENERATED_ASSETS).length > 0;
  const decodedCache = new Map<string, ResolvedAsset>();
  const distRoot = webDistDir
    ? path.resolve(webDistDir)
    : path.resolve(import.meta.dir, "../../rex-composer-pixel-web/dist");
  const diskExists = !hasGenerated && fs.existsSync(distRoot) && fs.statSync(distRoot).isDirectory();

  return (requestPath: string): ResolvedAsset | null => {
    const cleanPath = requestPath === "/" ? "/index.html" : requestPath;
    if (!cleanPath.startsWith("/") || cleanPath.includes("..") || cleanPath.includes("\0")) {
      return null;
    }

    if (hasGenerated) {
      const cached = decodedCache.get(cleanPath);
      if (cached) return cached;
      const hit = GENERATED_ASSETS[cleanPath] ?? (requestPath === "/" ? GENERATED_ASSETS["/"] : undefined);
      if (!hit) return null;
      const decoded = decodeEmbedded(hit);
      decodedCache.set(cleanPath, decoded);
      return decoded;
    }

    if (diskExists) {
      const rel = cleanPath.slice(1);
      const fullPath = path.resolve(distRoot, rel);
      if (
        fullPath.startsWith(distRoot + path.sep) &&
        fs.existsSync(fullPath) &&
        fs.statSync(fullPath).isFile()
      ) {
        const bytes = fs.readFileSync(fullPath);
        return {
          mime: mimeForPath(fullPath),
          body: new Uint8Array(bytes),
        };
      }
      return null;
    }

    if (cleanPath === "/index.html") {
      return PLACEHOLDER_ASSET;
    }

    return null;
  };
}
