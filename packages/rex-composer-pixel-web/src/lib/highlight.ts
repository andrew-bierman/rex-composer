import { createHighlighterCore, type HighlighterCore } from "shiki/core";
import { createJavaScriptRegexEngine } from "shiki/engine/javascript";
import bash from "shiki/langs/bash.mjs";
import markdown from "shiki/langs/markdown.mjs";
import githubDark from "shiki/themes/github-dark.mjs";
import githubLight from "shiki/themes/github-light.mjs";
import type { HighlightLang } from "./composer-utils";

let highlighterPromise: Promise<HighlighterCore> | null = null;

export function getComposerHighlighter(): Promise<HighlighterCore> {
  if (!highlighterPromise) {
    highlighterPromise = createHighlighterCore({
      themes: [githubDark, githubLight],
      langs: [bash, markdown],
      engine: createJavaScriptRegexEngine(),
    });
  }
  return highlighterPromise;
}

export function escapeHtml(raw: string): string {
  return raw
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;");
}

/**
 * What the preview shows. Until the first highlight arrives there is only the
 * raw draft, and that is text, not markup.
 */
export function previewHtml(highlightedHtml: string, text: string): string {
  return (
    highlightedHtml ||
    `<pre class="shiki"><code>${escapeHtml(text) || "Nothing to preview"}</code></pre>`
  );
}

export async function highlightCode(
  code: string,
  lang: HighlightLang,
  isDark: boolean,
): Promise<string> {
  const normalized = code.endsWith("\n") ? `${code} ` : code;
  if (lang === "text" || normalized.length === 0) {
    return `<pre class="shiki"><code>${escapeHtml(normalized)}</code></pre>`;
  }
  const highlighter = await getComposerHighlighter();
  return highlighter.codeToHtml(normalized, {
    lang,
    theme: isDark ? "github-dark" : "github-light",
  });
}
