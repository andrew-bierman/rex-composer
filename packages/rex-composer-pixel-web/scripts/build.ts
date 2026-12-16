import fs from "node:fs";
import path from "node:path";
import tailwind from "bun-plugin-tailwind";

const ROOT = path.resolve(import.meta.dir, "..");
const OUTDIR = path.join(ROOT, "dist");

fs.rmSync(OUTDIR, { recursive: true, force: true });

const result = await Bun.build({
  entrypoints: [path.join(ROOT, "index.html")],
  outdir: OUTDIR,
  target: "browser",
  minify: true,
  splitting: false,
  publicPath: "/",
  plugins: [tailwind],
});

if (!result.success) {
  for (const log of result.logs) {
    console.error(log);
  }
  process.exit(1);
}

console.log(`Built ${result.outputs.length} files to ${OUTDIR}`);
