import { describe, expect, test } from "bun:test";
import { highlightCode } from "./lib/highlight";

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
});
