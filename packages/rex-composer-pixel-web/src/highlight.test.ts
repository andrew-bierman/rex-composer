import { describe, expect, test } from "bun:test";
import { highlightCode, previewHtml } from "./lib/highlight";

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
});
