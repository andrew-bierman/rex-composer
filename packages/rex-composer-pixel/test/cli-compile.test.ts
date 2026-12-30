import { describe, expect, test } from "bun:test";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import {
  findJsRuntime,
  findPixelPackageDir,
  getLegacyPixelBootstrapDir,
  getPixelBootstrapDir,
  parseCliArgs,
  resolvePixelBinPath,
} from "../src/cli";
import {
  buildWebViewUrl,
  formatTerminalThemePayload,
  parsePixelAppConfig,
} from "../src/pixel-config";

const BINARY_PATH = path.resolve(import.meta.dir, "../dist/rex-composer-pixel");

describe("compiled dist/rex-composer-pixel binary & CLI", () => {
  test("dist/rex-composer-pixel --help and --version work", async () => {
    expect(fs.existsSync(BINARY_PATH)).toBe(true);

    const helpProc = Bun.spawn([BINARY_PATH, "--help"], {
      stdout: "pipe",
      stderr: "pipe",
    });
    const helpOut = await new Response(helpProc.stdout).text();
    expect(await helpProc.exited).toBe(0);
    expect(helpOut).toContain("Usage:");
    expect(helpOut).toContain("rex-composer-pixel serve");

    const verProc = Bun.spawn([BINARY_PATH, "--version"], {
      stdout: "pipe",
      stderr: "pipe",
    });
    const verOut = await new Response(verProc.stdout).text();
    expect(await verProc.exited).toBe(0);
    expect(verOut.trim()).toContain("rex-composer-pixel");
  });

  test("dist/rex-composer-pixel serve prints JSON and serves /api/state", async () => {
    const proc = Bun.spawn(
      [BINARY_PATH, "serve", "--target", "block:test", "--session", "session:test", "--no-history"],
      {
        stdout: "pipe",
        stderr: "pipe",
        // A bare PATH and HOME so no real `rex` can be found and queried.
        env: {
          PATH: "/usr/bin:/bin",
          HOME: "/nonexistent-rex-home",
          REX_BIN_DIR: "/nonexistent-rex-dir",
          ...(process.env.TMPDIR ? { TMPDIR: process.env.TMPDIR } : {}),
        },
      },
    );

    try {
      const reader = proc.stdout.getReader();
      const decoder = new TextDecoder();
      let line = "";
      while (!line.includes("\n")) {
        const { done, value } = await reader.read();
        if (done) break;
        line += decoder.decode(value, { stream: true });
      }
      reader.releaseLock();

      const info = JSON.parse(line.trim()) as { url: string; token: string; port: number };
      expect(info.port).toBeGreaterThan(0);
      expect(info.token.length).toBe(64);
      expect(info.url).toContain(`http://127.0.0.1:${info.port}/?token=${info.token}`);

      const res = await fetch(`http://127.0.0.1:${info.port}/api/state`, {
        headers: { "X-Rex-Token": info.token },
      });
      expect(res.status).toBe(200);
      const body = (await res.json()) as { target: { blockId: string; sessionId: string } };
      expect(body.target.blockId).toBe("block:test");
      expect(body.target.sessionId).toBe("session:test");
    } finally {
      proc.kill("SIGTERM");
      await proc.exited;
    }
  });

  test("parseCliArgs parses open, serve, setup, and flags", () => {
    expect(parseCliArgs(["setup"]).command).toBe("setup");
    const parsed = parseCliArgs([
      "open",
      "--target",
      "block:1",
      "--session",
      "session:1",
      "--after",
      "stay",
      "--confirm",
      "never",
      "--enter-delay-ms",
      "120",
      "--no-enter",
      "--transparent",
      "--no-history",
    ]);
    expect(parsed).toMatchObject({
      command: "open",
      target: "block:1",
      session: "session:1",
      after: "stay",
      confirm: "never",
      enterDelayMs: 120,
      enter: false,
      transparent: true,
      noHistory: true,
    });
  });

  test("parseCliArgs takes digits only for --port and --enter-delay-ms", () => {
    const base = ["serve", "--target", "block:1", "--session", "session:1"];
    for (const bad of ["", " ", "0x50", "1e3", "80.0", "+80", "-1", "65536", "8o"]) {
      expect(() => parseCliArgs([...base, "--port", bad])).toThrow(`Invalid port: ${bad}`);
    }
    for (const bad of ["", " ", "0x10", "1e3", "1.5", "-1"]) {
      expect(() => parseCliArgs([...base, "--enter-delay-ms", bad])).toThrow("Invalid --enter-delay-ms");
    }
    expect(parseCliArgs([...base, "--port", "0"]).port).toBe(0);
    expect(parseCliArgs([...base, "--port", "65535", "--enter-delay-ms", "0"])).toMatchObject({
      port: 65535,
      enterDelayMs: 0,
    });
  });

  test("parseCliArgs refuses IDs that are not Rex IDs, as the TUI does", () => {
    const parse = (target: string, session: string) => () =>
      parseCliArgs(["open", "--target", target, "--session", session]);
    expect(parse("session:s", "session:s")).toThrow('--target must start with "block:"');
    expect(parse("block:t", "block:t")).toThrow('--session must start with "session:"');
    for (const bad of ["block:", "block:a b", "block:a\nb", "block:a\u007f"]) {
      expect(parse(bad, "session:s")).toThrow("--target has an invalid identifier");
    }
    expect(parse("block:0c3-x_1", "session:s")).not.toThrow();
  });

  test("findPixelPackageDir respects PIXEL_PACKAGE_DIR and prefers <xdg>/rex-pixel", () => {
    const prevPkgDir = process.env.PIXEL_PACKAGE_DIR;
    const prevXdg = process.env.XDG_DATA_HOME;
    const cacheBase = path.join(os.homedir(), ".cache", "rex-pixel", "tmp");
    fs.mkdirSync(cacheBase, { recursive: true });
    const tmpXdg = fs.mkdtempSync(path.join(cacheBase, "rex-pixel-xdg-"));
    try {
      process.env.PIXEL_PACKAGE_DIR = path.join(tmpXdg, "custom-pixel-pkg");
      expect(findPixelPackageDir([])).toBe(path.join(tmpXdg, "custom-pixel-pkg"));
      delete process.env.PIXEL_PACKAGE_DIR;

      process.env.XDG_DATA_HOME = tmpXdg;
      expect(getPixelBootstrapDir()).toBe(path.join(tmpXdg, "rex-pixel"));
      expect(getLegacyPixelBootstrapDir()).toBe(path.join(tmpXdg, "rat-chat", "pixel"));

      const sharedPkg = path.join(tmpXdg, "rex-pixel", "node_modules", "@zenbu-labs", "pixel");
      const legacyPkg = path.join(tmpXdg, "rat-chat", "pixel", "node_modules", "@zenbu-labs", "pixel");
      fs.mkdirSync(path.join(sharedPkg, "dist"), { recursive: true });
      fs.mkdirSync(path.join(legacyPkg, "dist"), { recursive: true });
      fs.writeFileSync(path.join(sharedPkg, "dist", "bootstrap.js"), "");
      fs.writeFileSync(path.join(legacyPkg, "dist", "bootstrap.js"), "");

      expect(findPixelPackageDir([])).toBe(sharedPkg);

      fs.rmSync(path.join(tmpXdg, "rex-pixel"), { recursive: true, force: true });
      expect(findPixelPackageDir([])).toBe(legacyPkg);
    } finally {
      fs.rmSync(tmpXdg, { recursive: true, force: true });
      if (prevPkgDir !== undefined) process.env.PIXEL_PACKAGE_DIR = prevPkgDir;
      else delete process.env.PIXEL_PACKAGE_DIR;
      if (prevXdg !== undefined) process.env.XDG_DATA_HOME = prevXdg;
      else delete process.env.XDG_DATA_HOME;
    }
  });

  test("resolvePixelBinPath returns dist/bin.js when present and null when missing", () => {
    const cacheBase = path.join(os.homedir(), ".cache", "rex-pixel", "tmp");
    fs.mkdirSync(cacheBase, { recursive: true });
    const tmpDir = fs.mkdtempSync(path.join(cacheBase, "rex-pixel-bin-"));
    try {
      expect(resolvePixelBinPath(tmpDir)).toBeNull();
      const distDir = path.join(tmpDir, "dist");
      fs.mkdirSync(distDir, { recursive: true });
      const binPath = path.join(distDir, "bin.js");
      fs.writeFileSync(binPath, "#!/usr/bin/env node\n");
      expect(resolvePixelBinPath(tmpDir)).toBe(binPath);
    } finally {
      fs.rmSync(tmpDir, { recursive: true, force: true });
    }
  });

  test("findJsRuntime finds executable bun or node in PATH", () => {
    const prevPath = process.env.PATH;
    const cacheBase = path.join(os.homedir(), ".cache", "rex-pixel", "tmp");
    fs.mkdirSync(cacheBase, { recursive: true });
    const tmpBin = fs.mkdtempSync(path.join(cacheBase, "rex-pixel-runtime-"));
    try {
      const fakeBun = path.join(tmpBin, "bun");
      fs.writeFileSync(fakeBun, "#!/bin/sh\nexit 0\n");
      // Non-executable file should be ignored in PATH
      fs.chmodSync(fakeBun, 0o644);

      const nodeOnlyDir = path.join(tmpBin, "node-only");
      fs.mkdirSync(nodeOnlyDir, { recursive: true });
      const fakeNode = path.join(nodeOnlyDir, "node");
      fs.writeFileSync(fakeNode, "#!/bin/sh\nexit 0\n");
      fs.chmodSync(fakeNode, 0o755);

      process.env.PATH = `${tmpBin}${path.delimiter}${nodeOnlyDir}`;
      expect(findJsRuntime()).toBe(fakeNode);

      fs.chmodSync(fakeBun, 0o755);
      expect(findJsRuntime()).toBe(fakeBun);
    } finally {
      fs.rmSync(tmpBin, { recursive: true, force: true });
      if (prevPath !== undefined) process.env.PATH = prevPath;
      else delete process.env.PATH;
    }
  });

  test("findJsRuntime deduplicates repeated PATH entries and fallback candidates", () => {
    const probes: string[] = [];
    const target = "/usr/local/bin/node";
    const found = findJsRuntime({
      pathEnv: ["/custom/bin", "/custom/bin/", "/opt/homebrew/bin", "/fake-home/.bun/bin", "/custom/bin"].join(
        path.delimiter,
      ),
      home: "/fake-home",
      exists: (candidate) => {
        probes.push(candidate);
        return candidate === target;
      },
    });
    expect(found).toBe(target);
    // Each unique candidate path is probed at most once across PATH + fallbacks.
    expect(new Set(probes).size).toBe(probes.length);
    expect(probes).toEqual([
      "/custom/bin/bun",
      "/opt/homebrew/bin/bun",
      "/fake-home/.bun/bin/bun",
      "/custom/bin/node",
      "/opt/homebrew/bin/node",
      "/fake-home/.bun/bin/node",
      "/usr/local/bin/node",
    ]);
  });

  test("findPixelPackageDir deduplicates shared upward ancestors and extra candidates", () => {
    const prevPkgDir = process.env.PIXEL_PACKAGE_DIR;
    const prevXdg = process.env.XDG_DATA_HOME;
    try {
      delete process.env.PIXEL_PACKAGE_DIR;
      process.env.XDG_DATA_HOME = "/fake-xdg";
      const probes: string[] = [];
      const targetPkg = "/fake-xdg/rex-pixel/node_modules/@zenbu-labs/pixel";
      const targetBootstrap = path.join(targetPkg, "dist", "bootstrap.js");

      const found = findPixelPackageDir(
        ["/workspace/apps/a/sub", "/workspace/apps/b/sub", "/workspace/apps/a/sub"],
        (candidate) => {
          probes.push(candidate);
          return candidate === targetBootstrap;
        },
      );
      expect(found).toBe(targetPkg);
      // Shared ancestors (/workspace/apps, /workspace, /) are checked once, not once per root.
      expect(new Set(probes).size).toBe(probes.length);
      expect(probes.filter((p) => p === "/workspace/node_modules/@zenbu-labs/pixel/dist/bootstrap.js").length).toBe(1);
    } finally {
      if (prevPkgDir !== undefined) process.env.PIXEL_PACKAGE_DIR = prevPkgDir;
      else delete process.env.PIXEL_PACKAGE_DIR;
      if (prevXdg !== undefined) process.env.XDG_DATA_HOME = prevXdg;
      else delete process.env.XDG_DATA_HOME;
    }
  });

  test("parseCliArgs and parsePixelAppConfig handle --theme and REX_COMPOSER_THEME", () => {
    const cliOpen = parseCliArgs([
      "open",
      "--target",
      "block:1",
      "--session",
      "session:1",
      "--theme",
      "tokyo-night",
    ]);
    expect(cliOpen.theme).toBe("tokyo-night");

    const cliServe = parseCliArgs([
      "serve",
      "--target",
      "block:1",
      "--session",
      "session:1",
      "--theme",
      "nord",
    ]);
    expect(cliServe.theme).toBe("nord");

    expect(() =>
      parseCliArgs(["open", "--target", "block:1", "--session", "session:1", "--theme"]),
    ).toThrow("--theme requires a theme name");

    const appFromEnv = parsePixelAppConfig([], {
      REX_COMPOSER_BRIDGE_URL: "http://127.0.0.1:4321/?token=abc",
      REX_COMPOSER_THEME: "gruvbox-dark",
    });
    expect(appFromEnv.theme).toBe("gruvbox-dark");

    const appFromArg = parsePixelAppConfig(
      ["--url", "http://127.0.0.1:4321/?token=abc", "--theme", "catppuccin-mocha"],
      { REX_COMPOSER_THEME: "gruvbox-dark" },
    );
    expect(appFromArg.theme).toBe("catppuccin-mocha");
  });

  test("formatTerminalThemePayload and buildWebViewUrl encode terminalTheme and themePreset", () => {
    const payload = formatTerminalThemePayload({
      bg: [26, 27, 38, 255],
      fg: [192, 202, 245, 255],
      muted: [154, 165, 206, 255],
      disabled: [86, 95, 137, 255],
      accent: [122, 162, 247, 255],
      field: [36, 40, 59, 255],
      fieldBorder: [59, 66, 97, 255],
      hover: [47, 53, 73, 255],
      hoverStrong: [65, 72, 104, 255],
      hairline: [47, 53, 73, 255],
      selection: [51, 70, 124, 255],
      red: [247, 118, 142, 255],
      green: [158, 206, 106, 255],
      yellow: [224, 175, 104, 255],
      magenta: [187, 154, 247, 255],
      cyan: [125, 207, 255, 255],
    });

    expect(payload.bg).toBe("#1a1b26");
    expect(payload.text).toBe("#c0caf5");
    expect(payload.accent).toBe("#7aa2f7");
    expect(payload.danger).toBe("#f7768e");
    expect(payload.success).toBe("#9ece6a");
    expect(payload.warn).toBe("#e0af68");
    expect(payload.isDark).toBe(true);

    const urlStr = buildWebViewUrl("http://127.0.0.1:4321/?token=abc", {
      terminalTheme: payload,
      themePreset: "tokyo-night",
    });
    const parsed = new URL(urlStr);
    expect(parsed.searchParams.get("token")).toBe("abc");
    expect(parsed.searchParams.get("themePreset")).toBe("tokyo-night");
    const encoded = parsed.searchParams.get("terminalTheme");
    expect(encoded).toBeTruthy();
    const decoded = JSON.parse(Buffer.from(encoded!, "base64url").toString("utf8"));
    expect(decoded).toEqual(payload);
  });
});
