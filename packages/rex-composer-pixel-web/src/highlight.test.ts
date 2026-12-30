import { describe, expect, test } from "bun:test";
import {
  createHighlightScheduler,
  escapeHtml,
  highlightCode,
  highlightDelayMs,
  highlightFor,
  HIGHLIGHT_DELAY_MS,
  HIGHLIGHT_INSTANT_BYTES,
  previewHtml,
} from "./lib/highlight";

/** A draft big enough that colouring it has to wait for a pause. */
const BIG = "echo hello\n".repeat(HIGHLIGHT_INSTANT_BYTES / 6);

describe("highlightCode (Shiki JS engine)", () => {
  test("highlights bash and markdown without WASM", async () => {
    const bashHtml = await highlightCode("echo hello && ls -la", "bash", true);
    expect(bashHtml).toContain("<pre");
    expect(bashHtml).toContain("echo");

    const mdHtml = await highlightCode("# Heading\n- item", "markdown", false);
    expect(mdHtml).toContain("<pre");
    expect(mdHtml).toContain("Heading");
  });

  test("escapes HTML in plain text mode", async () => {
    const html = await highlightCode("<script>alert(1)</script>", "text", true);
    expect(html).toContain("&lt;script&gt;alert(1)&lt;/script&gt;");
    expect(html).not.toContain("<script>");
  });

  test("previewHtml never turns the raw draft into markup", () => {
    const draft = '<img src=x onerror="fetch(1)"><script>alert(1)</script> a && b';
    // Before the first highlight arrives there is nothing but the draft
    const early = previewHtml("", draft);
    expect(early).not.toContain("<img");
    expect(early).not.toContain("<script");
    expect(early).toBe(
      '<pre class="shiki"><code>&lt;img src=x onerror="fetch(1)"&gt;&lt;script&gt;alert(1)&lt;/script&gt; a &amp;&amp; b</code></pre>',
    );
    expect(previewHtml("", "")).toBe('<pre class="shiki"><code>Nothing to preview</code></pre>');
    expect(previewHtml("<pre>done</pre>", draft)).toBe("<pre>done</pre>");
  });

  test("highlightCode escapes markup in every language", async () => {
    const draft = '</code></pre><img src=x onerror=alert(1)> `<b>` "q" &amp;';
    for (const lang of ["text", "bash", "markdown"] as const) {
      const html = await highlightCode(draft, lang, true);
      expect(html).not.toContain("<img");
      expect(html).not.toContain("<b>");
      expect(html.match(/<\/pre>/g)?.length).toBe(1);
    }
  });

  test("escapeHtml returns clean strings unchanged and escapes special characters in one pass", () => {
    expect(escapeHtml("echo hello world")).toBe("echo hello world");
    expect(escapeHtml("a < b && c > d")).toBe("a &lt; b &amp;&amp; c &gt; d");
  });

  test("highlightCode caches identical inputs per language and theme", async () => {
    const dark1 = await highlightCode("git status --short", "bash", true);
    const dark2 = await highlightCode("git status --short", "bash", true);
    const light = await highlightCode("git status --short", "bash", false);
    const md = await highlightCode("git status --short", "markdown", true);
    expect(dark2).toBe(dark1);
    expect(light).not.toBe(dark1);
    expect(md).not.toBe(dark1);
  });
});

describe("the highlight scheduler", () => {
  test("a short draft is coloured without a delay, a big one after a pause", () => {
    expect(highlightDelayMs("echo hello")).toBe(0);
    expect(highlightDelayMs("x".repeat(HIGHLIGHT_INSTANT_BYTES))).toBe(0);
    expect(highlightDelayMs("x".repeat(HIGHLIGHT_INSTANT_BYTES + 1))).toBe(HIGHLIGHT_DELAY_MS);
  });

  test("the colours of another draft are not shown", () => {
    expect(highlightFor({ text: "echo", html: "<pre>echo</pre>" }, "echo")).toBe("<pre>echo</pre>");
    expect(highlightFor({ text: "echo", html: "<pre>echo</pre>" }, "echo ")).toBe("");
  });

  test("a burst of typing is coloured once", async () => {
    let runs = 0;
    const results: string[] = [];
    const scheduler = createHighlightScheduler(
      async (request) => {
        runs += 1;
        return `<pre>${request.text}</pre>`;
      },
      (_text, html) => results.push(html),
    );
    for (let i = 0; i < 10; i += 1) {
      scheduler.request({ text: `${BIG}${i}`, lang: "bash", isDark: true });
    }
    expect(runs).toBe(0);
    await new Promise((resolve) => setTimeout(resolve, HIGHLIGHT_DELAY_MS + 60));
    expect(runs).toBe(1);
    expect(results).toHaveLength(1);
    expect(results[0]).toContain("9");
    scheduler.dispose();
  });

  test("the colours of a draft that is gone are dropped", async () => {
    const results: string[] = [];
    const scheduler = createHighlightScheduler(
      async (request) => {
        await new Promise((resolve) => setTimeout(resolve, 20));
        return `<pre>${request.text}</pre>`;
      },
      (_text, html) => results.push(html),
    );
    scheduler.request({ text: `${BIG}old`, lang: "bash", isDark: true });
    await new Promise((resolve) => setTimeout(resolve, HIGHLIGHT_DELAY_MS + 10));
    scheduler.request({ text: `${BIG}new`, lang: "bash", isDark: true });
    await new Promise((resolve) => setTimeout(resolve, 120));
    expect(results).toHaveLength(0);
    await new Promise((resolve) => setTimeout(resolve, HIGHLIGHT_DELAY_MS + 120));
    expect(results).toHaveLength(1);
    expect(results[0]).toContain("new");
    scheduler.dispose();
  });

  test("a failed highlight leaves the draft as it was typed", async () => {
    const results: string[] = [];
    const scheduler = createHighlightScheduler(
      async () => {
        throw new Error("no highlighter");
      },
      (_text, html) => results.push(html),
    );
    scheduler.request({ text: "echo hello", lang: "bash", isDark: true });
    await new Promise((resolve) => setTimeout(resolve, 60));
    expect(results).toHaveLength(0);
    scheduler.dispose();
  });
});
