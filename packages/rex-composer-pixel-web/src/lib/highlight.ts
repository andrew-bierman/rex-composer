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
    }).catch((err) => {
      // Allow a subsequent highlight call to retry after a transient failure.
      highlighterPromise = null;
      throw err;
    });
  }
  return highlighterPromise;
}

const HTML_ESCAPE_TEST_RE = /[&<>]/;
const HTML_ESCAPE_RE = /[&<>]/g;

export function escapeHtml(raw: string): string {
  if (!HTML_ESCAPE_TEST_RE.test(raw)) return raw;
  return raw.replace(HTML_ESCAPE_RE, (ch) =>
    ch === "&" ? "&amp;" : ch === "<" ? "&lt;" : "&gt;",
  );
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

/**
 * A draft up to this size is coloured without a delay: it costs a fraction of
 * a frame, so the colours may follow the typing.
 */
export const HIGHLIGHT_INSTANT_BYTES = 2048;

/**
 * How long the typing has to pause before a big draft is coloured. The colour
 * is a decoration; the draft the user is writing is not.
 */
export const HIGHLIGHT_DELAY_MS = 150;

/** How long to wait before colouring this draft. */
export function highlightDelayMs(text: string): number {
  return text.length <= HIGHLIGHT_INSTANT_BYTES ? 0 : HIGHLIGHT_DELAY_MS;
}

/** A highlight and the draft it was made from. */
export interface HighlightState {
  text: string;
  html: string;
}

/**
 * The colours for `text`, or nothing when they were made from another draft.
 * The draft on screen is then shown as it was typed, rather than under the
 * colours of text that is no longer there.
 */
export function highlightFor(state: HighlightState, text: string): string {
  return state.text === text ? state.html : "";
}

/** What the scheduler is asked to colour. */
export interface HighlightRequest {
  text: string;
  lang: HighlightLang;
  isDark: boolean;
}

export interface HighlightScheduler {
  /** Ask for a draft to be coloured. The newest request wins. */
  request(next: HighlightRequest): void;
  /** Stop pending work. */
  dispose(): void;
}

/**
 * Colours the newest draft, and only that one.
 *
 * A burst of typing is one job: the requests before the pause are dropped, so
 * a long draft is coloured once instead of once per keystroke. A result for a
 * draft that is no longer on screen is dropped too, and never shown.
 */
export function createHighlightScheduler(
  run: (request: HighlightRequest) => Promise<string>,
  onResult: (text: string, html: string) => void,
): HighlightScheduler {
  let timer: ReturnType<typeof setTimeout> | null = null;
  let pending: (HighlightRequest & { generation: number }) | null = null;
  let generation = 0;
  let disposed = false;

  const fire = () => {
    timer = null;
    const request = pending;
    pending = null;
    if (disposed || !request) return;
    Promise.resolve()
      .then(() => run(request))
      .then((html) => {
        // A newer draft was asked for while this one was being coloured: these
        // colours belong to text that is no longer on screen.
        if (disposed || request.generation !== generation) return;
        onResult(request.text, html);
      })
      .catch(() => {
        // A failed highlight leaves the draft as it was typed.
      });
  };

  return {
    request(next) {
      if (disposed) return;
      generation += 1;
      pending = { ...next, generation };
      if (timer !== null) clearTimeout(timer);
      timer = setTimeout(fire, highlightDelayMs(next.text));
    },
    dispose() {
      disposed = true;
      if (timer !== null) clearTimeout(timer);
      timer = null;
      pending = null;
    },
  };
}

const MAX_HIGHLIGHT_CACHE_ENTRIES = 32;
const MAX_HIGHLIGHT_CACHE_CHARS = 16_384;
const highlightCache = new Map<string, string>();

export async function highlightCode(
  code: string,
  lang: HighlightLang,
  isDark: boolean,
): Promise<string> {
  const normalized = code.endsWith("\n") ? `${code} ` : code;
  if (lang === "text" || normalized.length === 0) {
    return `<pre class="shiki"><code>${escapeHtml(normalized)}</code></pre>`;
  }
  const cacheable = normalized.length <= MAX_HIGHLIGHT_CACHE_CHARS;
  const cacheKey = cacheable ? `${isDark ? "d" : "l"}:${lang}:${normalized}` : "";
  if (cacheable) {
    const cached = highlightCache.get(cacheKey);
    if (cached !== undefined) {
      // Refresh LRU order
      highlightCache.delete(cacheKey);
      highlightCache.set(cacheKey, cached);
      return cached;
    }
  }
  const highlighter = await getComposerHighlighter();
  const html = highlighter.codeToHtml(normalized, {
    lang,
    theme: isDark ? "github-dark" : "github-light",
  });
  if (cacheable) {
    if (highlightCache.size >= MAX_HIGHLIGHT_CACHE_ENTRIES) {
      const oldest = highlightCache.keys().next().value;
      if (oldest !== undefined) highlightCache.delete(oldest);
    }
    highlightCache.set(cacheKey, html);
  }
  return html;
}
