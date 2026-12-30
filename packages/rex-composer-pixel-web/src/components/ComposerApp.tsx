import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent,
} from "react";
import {
  AlertTriangle,
  Bot,
  Check,
  Code2,
  Copy,
  CornerDownLeft,
  Eye,
  History,
  Send,
  Terminal,
  Trash2,
  X,
} from "lucide-react";
import { cancelComposer, fetchState, submitText, subscribeEvents } from "../api/client";
import type { ComposerState, TargetKind } from "../api/types";
import {
  countTextMetrics,
  defaultLangForTarget,
  enterAction,
  filterHistory,
  formatRelativeTime,
  isOnFirstLine,
  isOnLastLine,
  type HighlightLang,
} from "../lib/composer-utils";
import {
  createHighlightScheduler,
  highlightFor,
  highlightCode,
  previewHtml,
  type HighlightScheduler,
  type HighlightState,
} from "../lib/highlight";
import {
  applyTheme,
  parseThemeParams,
  resolveTheme,
} from "../lib/theme";
import { cn } from "../lib/utils";

const INITIAL_STATE: ComposerState = {
  target: {
    blockId: "",
    sessionId: "",
    name: "connecting…",
    kind: "unknown",
    cwd: "~",
    bracketedPaste: true,
  },
  after: "close",
  confirmMode: "auto",
  defaultEnter: true,
  transparent: true,
  historyEnabled: true,
  history: [],
  status: "ready",
  lastError: null,
};

async function copyTextToClipboard(value: string): Promise<boolean> {
  if (!value) return false;
  try {
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(value);
      return true;
    }
  } catch {
    // Fall through to execCommand fallback
  }
  try {
    const el = document.createElement("textarea");
    el.value = value;
    el.style.position = "fixed";
    el.style.opacity = "0";
    document.body.appendChild(el);
    el.select();
    const ok = document.execCommand("copy");
    document.body.removeChild(el);
    return ok;
  } catch {
    return false;
  }
}

function TargetIcon({ kind }: { kind: TargetKind }) {
  if (kind === "agent") return <Bot className="size-3.5 shrink-0 text-sky-500 dark:text-sky-400" />;
  if (kind === "shell") return <Terminal className="size-3.5 shrink-0 text-emerald-500 dark:text-emerald-400" />;
  return <AlertTriangle className="size-3.5 shrink-0 text-amber-500 dark:text-amber-400" />;
}

export function ComposerApp() {
  const [state, setState] = useState<ComposerState>(INITIAL_STATE);
  const [text, setText] = useState("");
  const [enter, setEnter] = useState(true);
  const [lang, setLang] = useState<HighlightLang>("bash");
  const [langTouched, setLangTouched] = useState(false);
  const [previewMode, setPreviewMode] = useState(false);
  const [highlight, setHighlight] = useState<HighlightState>({ text: "", html: "" });
  const themeParams = useMemo(
    () => parseThemeParams(typeof window !== "undefined" ? window.location.search : ""),
    [],
  );
  const [systemDark, setSystemDark] = useState(() =>
    typeof window !== "undefined"
      ? window.matchMedia("(prefers-color-scheme: dark)").matches
      : true,
  );
  const activeTheme = useMemo(
    () => resolveTheme(themeParams.themePreset ?? "auto", themeParams.terminalTheme, systemDark),
    [themeParams.themePreset, themeParams.terminalTheme, systemDark],
  );
  const isDark = activeTheme.isDark;

  // History navigation & picker
  const [historyOpen, setHistoryOpen] = useState(false);
  const [historyQuery, setHistoryQuery] = useState("");
  const [historyIndex, setHistoryIndex] = useState<number>(-1);
  const draftBeforeHistoryRef = useRef("");

  // Confirmation & status
  const [confirmPrompt, setConfirmPrompt] = useState<{
    reason: string;
    strippedCount: number;
    sanitizedText: string;
  } | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [sentFlash, setSentFlash] = useState(false);
  const [copiedFlash, setCopiedFlash] = useState(false);

  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const backdropRef = useRef<HTMLDivElement>(null);

  // Track system color scheme changes for Auto fallback
  useEffect(() => {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") return;
    const mq = window.matchMedia("(prefers-color-scheme: dark)");
    const onChange = (event: MediaQueryListEvent) => setSystemDark(event.matches);
    mq.addEventListener("change", onChange);
    return () => mq.removeEventListener("change", onChange);
  }, []);

  // Apply resolved theme variables and .dark class
  useEffect(() => {
    applyTheme(activeTheme);
  }, [activeTheme]);

  useEffect(() => {
    document.documentElement.classList.toggle("transparent-window", state.transparent);
  }, [state.transparent]);

  // Read through a ref: picking a language must not run the effect below
  // again, which would reset the Enter toggle to the server default.
  const langTouchedRef = useRef(langTouched);
  langTouchedRef.current = langTouched;

  // Initial fetch + SSE subscription
  useEffect(() => {
    let active = true;
    fetchState()
      .then((initial) => {
        if (!active) return;
        setState(initial);
        setEnter(initial.defaultEnter);
        if (!langTouchedRef.current) {
          setLang(defaultLangForTarget(initial.target.kind));
        }
      })
      .catch((err) => {
        if (!active) return;
        setErrorMsg(err instanceof Error ? err.message : String(err));
      });

    const unsubscribe = subscribeEvents({
      onState: (next) => {
        if (!active) return;
        setState(next);
        if (next.lastError) setErrorMsg(next.lastError);
      },
      onClose: () => {
        window.close();
      },
    });

    return () => {
      active = false;
      unsubscribe();
    };
  }, []);

  // Focus textarea on mount
  useEffect(() => {
    textareaRef.current?.focus();
  }, []);

  // Shiki async highlight. A burst of typing is one job: the draft is coloured
  // once it settles, so a long draft no longer colours itself on every
  // keystroke, and the draft is shown as it was typed until it is coloured.
  const schedulerRef = useRef<HighlightScheduler | null>(null);
  useEffect(() => {
    const scheduler = createHighlightScheduler(
      (request) => highlightCode(request.text, request.lang, request.isDark),
      (highlightedText, html) => setHighlight({ text: highlightedText, html }),
    );
    schedulerRef.current = scheduler;
    scheduler.request({ text, lang, isDark });
    return () => {
      scheduler.dispose();
      schedulerRef.current = null;
    };
  }, []);
  useEffect(() => {
    schedulerRef.current?.request({ text, lang, isDark });
  }, [text, lang, isDark]);
  // The colours are for another draft, so the draft is shown as it was typed.
  const highlightedHtml = highlightFor(highlight, text);
  const draftUncoloured = highlight.text !== text;

  const syncScroll = useCallback(() => {
    if (textareaRef.current && backdropRef.current) {
      backdropRef.current.scrollTop = textareaRef.current.scrollTop;
      backdropRef.current.scrollLeft = textareaRef.current.scrollLeft;
    }
  }, []);
  // New colours mean a new backdrop: put it back where the draft is scrolled.
  useEffect(() => {
    syncScroll();
  }, [highlight, syncScroll]);

  const metrics = useMemo(() => countTextMetrics(text), [text]);
  const filteredHistory = useMemo(
    () => filterHistory(state.history, historyQuery),
    [state.history, historyQuery],
  );

  const handleCancel = useCallback(async () => {
    try {
      await cancelComposer();
    } catch {
      // Ignore network errors on cancel
    }
    window.close();
  }, []);

  const latestTextRef = useRef(text);
  latestTextRef.current = text;

  const handleSubmit = useCallback(
    async (force = false) => {
      if (submitting) return;
      if (!text.trim()) return;
      setSubmitting(true);
      setErrorMsg(null);
      try {
        const res = await submitText({ text, enter, force });
        if (res.needsConfirm) {
          // Edited meanwhile: the question is about text that is gone.
          if (latestTextRef.current !== text) return;
          setConfirmPrompt({
            reason: res.confirmReason ?? "Confirm send to target pane",
            strippedCount: res.strippedCount ?? 0,
            sanitizedText: res.sanitizedText ?? text,
          });
          return;
        }
        setConfirmPrompt(null);
        setHistoryIndex(-1);
        if (state.after === "stay") {
          // Keep anything typed while the send was in flight.
          setText((current) => (current === text ? "" : current));
          setSentFlash(true);
          setTimeout(() => setSentFlash(false), 1400);
          textareaRef.current?.focus();
        }
      } catch (err) {
        setErrorMsg(err instanceof Error ? err.message : String(err));
      } finally {
        setSubmitting(false);
      }
    },
    [enter, state.after, submitting, text],
  );

  const applyHistoryText = useCallback((entryText: string) => {
    setText(entryText);
    setConfirmPrompt(null);
    setHistoryOpen(false);
    requestAnimationFrame(() => {
      const el = textareaRef.current;
      if (el) {
        el.focus();
        el.setSelectionRange(entryText.length, entryText.length);
      }
    });
  }, []);

  const handleCopyAll = useCallback(async () => {
    if (!text) return;
    const ok = await copyTextToClipboard(text);
    if (ok) {
      setCopiedFlash(true);
      setTimeout(() => setCopiedFlash(false), 1200);
    }
    textareaRef.current?.focus();
  }, [text]);

  const handleClear = useCallback(() => {
    setText("");
    setConfirmPrompt(null);
    setHistoryIndex(-1);
    textareaRef.current?.focus();
  }, []);

  const insertNewlineAtCursor = (el: HTMLTextAreaElement) => {
    const start = el.selectionStart ?? text.length;
    const end = el.selectionEnd ?? start;
    const next = `${text.slice(0, start)}\n${text.slice(end)}`;
    setText(next);
    setConfirmPrompt(null);
    requestAnimationFrame(() => {
      textareaRef.current?.setSelectionRange(start + 1, start + 1);
    });
  };

  const handleKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    const el = e.currentTarget;

    if (e.ctrlKey && !e.metaKey && !e.altKey) {
      const lowerKey = e.key.toLowerCase();
      if (lowerKey === "a") {
        e.preventDefault();
        el.select();
        return;
      }
      if (lowerKey === "j") {
        e.preventDefault();
        insertNewlineAtCursor(el);
        return;
      }
      if (lowerKey === "c") {
        const start = el.selectionStart ?? 0;
        const end = el.selectionEnd ?? 0;
        if (start !== end) {
          e.preventDefault();
          void copyTextToClipboard(text.slice(start, end));
        }
        return;
      }
      if (lowerKey === "x") {
        const start = el.selectionStart ?? 0;
        const end = el.selectionEnd ?? 0;
        if (start !== end) {
          e.preventDefault();
          void copyTextToClipboard(text.slice(start, end));
          const next = text.slice(0, start) + text.slice(end);
          setText(next);
          setConfirmPrompt(null);
          requestAnimationFrame(() => {
            textareaRef.current?.setSelectionRange(start, start);
          });
        }
        return;
      }
    }

    if (e.key === "Enter" && !e.nativeEvent.isComposing) {
      if (e.altKey && !e.metaKey && !e.ctrlKey) {
        e.preventDefault();
        insertNewlineAtCursor(el);
        return;
      }
      if (e.metaKey || e.ctrlKey || (!e.shiftKey && !e.altKey)) {
        e.preventDefault();
        const action = enterAction({
          confirmOpen: Boolean(confirmPrompt),
          modifier: e.metaKey || e.ctrlKey,
          repeat: e.repeat,
        });
        if (action !== "ignore") void handleSubmit(action === "confirm");
        return;
      }
    }

    if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "h") {
      e.preventDefault();
      setHistoryOpen((prev) => !prev);
      return;
    }

    if (e.key === "Escape") {
      e.preventDefault();
      if (confirmPrompt) {
        setConfirmPrompt(null);
        return;
      }
      if (historyOpen) {
        setHistoryOpen(false);
        return;
      }
      void handleCancel();
      return;
    }

    // History cycling with Up/Down on first/last line
    if (
      e.key === "ArrowUp" &&
      !e.shiftKey &&
      !e.altKey &&
      state.history.length > 0 &&
      (e.metaKey || e.ctrlKey || isOnFirstLine(text, el.selectionStart))
    ) {
      e.preventDefault();
      if (historyIndex === -1) {
        draftBeforeHistoryRef.current = text;
      }
      const nextIdx = Math.min(historyIndex + 1, state.history.length - 1);
      setHistoryIndex(nextIdx);
      setText(state.history[nextIdx].text);
      return;
    }

    if (
      e.key === "ArrowDown" &&
      !e.shiftKey &&
      !e.altKey &&
      historyIndex >= 0 &&
      (e.metaKey || e.ctrlKey || isOnLastLine(text, el.selectionEnd))
    ) {
      e.preventDefault();
      const nextIdx = historyIndex - 1;
      setHistoryIndex(nextIdx);
      if (nextIdx === -1) {
        setText(draftBeforeHistoryRef.current);
      } else {
        setText(state.history[nextIdx].text);
      }
    }
  };

  return (
    <div className="composer-root composer-root-pad flex h-full w-full flex-col select-none">
      <div className="flex min-h-0 w-full flex-1 flex-col overflow-hidden rounded-[6px] border border-border bg-bg text-text">
        {/* Minimal 1-row Top Bar */}
        <header className="composer-bar composer-hide-short flex shrink-0 items-center justify-between gap-1.5 border-b border-border bg-surface px-2.5">
          <div className="flex min-w-0 items-center gap-1.5">
            <div className="flex min-w-0 items-center gap-1.5 rounded-[6px] border border-border bg-bg px-2 py-0.5 text-xs">
              <TargetIcon kind={state.target.kind} />
              <span className="truncate font-mono font-medium text-text">
                {state.target.name}
              </span>
              <span className="composer-hide-narrow text-text-subtle">·</span>
              <span className="composer-hide-narrow max-w-[160px] truncate font-mono text-[11px] text-text-muted">
                {state.target.cwd}
              </span>
              {!state.target.bracketedPaste && (
                <span
                  title="Bracketed paste is off in target"
                  className="composer-hide-tiny rounded-[4px] bg-amber-500/15 px-1 py-px font-mono text-[10px] text-amber-600 dark:text-amber-400"
                >
                  raw
                </span>
              )}
            </div>

            {sentFlash && (
              <span className="composer-hide-tiny flex shrink-0 items-center gap-1 rounded-[6px] bg-emerald-500/15 px-1.5 py-0.5 text-[11px] font-medium text-emerald-600 dark:text-emerald-400">
                <Check className="size-3" />
                <span className="composer-hide-narrow">Sent</span>
              </span>
            )}
          </div>

          <div className="flex shrink-0 items-center gap-1">
            {/* Language Selector (hidden on narrow splits) */}
            <div className="composer-hide-narrow flex items-center rounded-[6px] border border-border bg-bg p-0.5 text-[11px]">
              {(["bash", "markdown", "text"] as const).map((mode) => (
                <button
                  key={mode}
                  type="button"
                  onClick={() => {
                    setLang(mode);
                    setLangTouched(true);
                  }}
                  className={cn(
                    "rounded-[4px] px-1.5 py-0.5 font-medium transition-colors",
                    lang === mode
                      ? "bg-surface-active text-text"
                      : "text-text-muted hover:text-text",
                  )}
                >
                  {mode === "bash" ? "SH" : mode === "markdown" ? "MD" : "TXT"}
                </button>
              ))}
            </div>

            {/* Edit / Preview Toggle */}
            <button
              type="button"
              onClick={() => setPreviewMode((p) => !p)}
              title={previewMode ? "Switch to editor" : "Preview highlighted output"}
              className={cn(
                "composer-hide-tiny flex h-6 items-center gap-1 rounded-[6px] border border-border px-2 text-[11px] font-medium transition-colors",
                previewMode
                  ? "bg-surface-active text-text"
                  : "bg-bg text-text-muted hover:bg-surface-hover hover:text-text",
              )}
            >
              {previewMode ? <Code2 className="size-3" /> : <Eye className="size-3" />}
              <span className="composer-hide-narrow">
                {previewMode ? "Edit" : "Preview"}
              </span>
            </button>

            {/* History Toggle */}
            <button
              type="button"
              onClick={() => setHistoryOpen((o) => !o)}
              title={`Composer history (⌘H) · ${state.history.length}`}
              className={cn(
                "flex h-6 items-center gap-1 rounded-[6px] border border-border px-2 text-[11px] font-medium transition-colors",
                historyOpen
                  ? "bg-surface-active text-text"
                  : "bg-bg text-text-muted hover:bg-surface-hover hover:text-text",
              )}
            >
              <History className="size-3" />
              <span className="composer-hide-narrow tabular-nums">{state.history.length}</span>
            </button>
          </div>
        </header>

        {/* Confirmation Banner */}
        {confirmPrompt && (
          <div className="flex flex-wrap items-center justify-between gap-2 border-b border-amber-500/30 bg-amber-500/10 px-2.5 py-1.5 text-xs">
            <div className="flex min-w-0 items-center gap-1.5 text-amber-700 dark:text-amber-300">
              <AlertTriangle className="size-3.5 shrink-0 text-amber-500" />
              <span className="truncate font-medium">
                {confirmPrompt.reason}
                {confirmPrompt.strippedCount > 0 &&
                  ` (${confirmPrompt.strippedCount} stripped)`}
              </span>
            </div>
            <div className="flex shrink-0 items-center gap-1.5">
              <button
                type="button"
                onClick={() => setConfirmPrompt(null)}
                className="rounded-[6px] border border-border bg-surface px-2 py-0.5 text-[11px] font-medium text-text hover:bg-surface-hover"
              >
                Dismiss
              </button>
              <button
                type="button"
                onClick={() => void handleSubmit(true)}
                title="Confirm and send (⌘↵ or Ctrl+↵)"
                className="rounded-[6px] bg-amber-500 px-2.5 py-0.5 text-[11px] font-semibold text-black hover:bg-amber-400"
              >
                Confirm & Send
              </button>
            </div>
          </div>
        )}

        {/* Error Banner */}
        {errorMsg && (
          <div className="flex items-center justify-between gap-2 border-b border-red-500/30 bg-red-500/10 px-2.5 py-1 text-xs text-red-600 dark:text-red-300">
            <span className="truncate">{errorMsg}</span>
            <button
              type="button"
              onClick={() => setErrorMsg(null)}
              className="shrink-0 text-red-500 hover:text-red-700 dark:hover:text-red-100"
            >
              <X className="size-3.5" />
            </button>
          </div>
        )}

        {/* Main Body: Editor + Responsive History Drawer */}
        <div className="relative flex min-h-0 flex-1 bg-bg">
          <div className="relative flex min-h-0 min-w-0 flex-1 flex-col">
            {previewMode ? (
              <div
                className="composer-editor-layer composer-shiki-pre composer-editor-pad min-h-0 w-full flex-1 overflow-auto select-text"
                dangerouslySetInnerHTML={{
                  __html: previewHtml(highlightedHtml, text),
                }}
              />
            ) : (
              <>
                <div
                  ref={backdropRef}
                  aria-hidden="true"
                  className="composer-editor-layer composer-shiki-pre composer-editor-pad pointer-events-none absolute inset-0 overflow-hidden"
                  dangerouslySetInnerHTML={{ __html: highlightedHtml }}
                />
                <textarea
                  ref={textareaRef}
                  value={text}
                  onChange={(e) => {
                    setText(e.target.value);
                    setConfirmPrompt(null);
                  }}
                  onScroll={syncScroll}
                  onKeyDown={handleKeyDown}
                  spellCheck={false}
                  autoCapitalize="off"
                  autoCorrect="off"
                  placeholder="Compose prompt or command… (↵ send, Shift+↵ newline, ↑/↓ history)"
                  className={cn(
                    "composer-editor-layer composer-editor-pad relative z-10 min-h-0 w-full flex-1 resize-none caret-text outline-none placeholder:text-text-subtle selection:bg-sky-500/25",
                    // The colours under the draft are for an older draft, so the
                    // draft is shown as it was typed until they catch up.
                    draftUncoloured ? "bg-bg text-text" : "bg-transparent text-transparent",
                  )}
                />
              </>
            )}
          </div>

          {/* History Picker Drawer */}
          {historyOpen && (
            <aside className="absolute inset-y-0 right-0 z-20 flex w-full flex-col border-l border-border bg-surface sm:static sm:w-64 sm:shrink-0">
              <div className="flex items-center gap-1.5 border-b border-border p-1.5">
                <input
                  type="text"
                  value={historyQuery}
                  onChange={(e) => setHistoryQuery(e.target.value)}
                  placeholder="Filter history…"
                  className="w-full rounded-[6px] border border-border bg-bg px-2 py-1 text-xs text-text outline-none placeholder:text-text-subtle focus:border-accent"
                />
                <button
                  type="button"
                  onClick={() => setHistoryOpen(false)}
                  title="Close history"
                  className="flex size-6 shrink-0 items-center justify-center rounded-[6px] border border-border bg-bg text-text-muted hover:text-text sm:hidden"
                >
                  <X className="size-3.5" />
                </button>
              </div>
              <div className="flex-1 space-y-1 overflow-y-auto p-1.5">
                {filteredHistory.length === 0 ? (
                  <p className="px-2 py-4 text-center text-xs text-text-muted">
                    {state.historyEnabled ? "No matching history entries" : "History disabled"}
                  </p>
                ) : (
                  filteredHistory.map((entry, idx) => (
                    <button
                      key={`${entry.ts ?? idx}-${idx}`}
                      type="button"
                      onClick={() => applyHistoryText(entry.text)}
                      className="w-full rounded-[6px] border border-transparent p-2 text-left transition-colors hover:border-border hover:bg-surface-hover"
                    >
                      <div className="line-clamp-2 font-mono text-[11px] text-text">
                        {entry.text}
                      </div>
                      <div className="mt-1 flex items-center justify-between text-[10px] text-text-muted">
                        <span className="truncate">{entry.cwd ?? ""}</span>
                        <span className="shrink-0">{formatRelativeTime(entry.ts)}</span>
                      </div>
                    </button>
                  ))
                )}
              </div>
            </aside>
          )}
        </div>

        {/* Slim Bottom Action Bar */}
        <footer className="composer-bar flex shrink-0 items-center justify-between gap-1.5 border-t border-border bg-surface px-2.5 text-[11px]">
          <div className="flex min-w-0 items-center gap-2">
            {/* Paste-only Toggle */}
            <button
              type="button"
              onClick={() => setEnter((e) => !e)}
              title={enter ? "Sending with Enter (click for Paste only)" : "Paste only (click for Send + Enter)"}
              className={cn(
                "flex h-6 shrink-0 items-center gap-1 rounded-[6px] border border-border px-2 font-medium transition-colors",
                !enter
                  ? "bg-surface-active text-text"
                  : "bg-bg text-text-muted hover:bg-surface-hover hover:text-text",
              )}
            >
              <CornerDownLeft className="size-3" />
              <span className="composer-hide-tiny">{enter ? "Send+↵" : "Paste only"}</span>
            </button>

            <span className="composer-hide-tiny truncate font-mono tabular-nums text-text-muted">
              {metrics.lines}L · {metrics.chars}C
            </span>

            <button
              type="button"
              disabled={!text}
              onClick={() => void handleCopyAll()}
              title="Copy all (Ctrl+C)"
              className="composer-hide-tiny flex h-6 shrink-0 items-center gap-1 rounded-[6px] border border-border bg-bg px-1.5 font-medium text-text-muted transition-colors hover:bg-surface-hover hover:text-text disabled:opacity-40"
            >
              {copiedFlash ? <Check className="size-3" /> : <Copy className="size-3" />}
              <span className="composer-hide-narrow">{copiedFlash ? "Copied" : "Copy"}</span>
            </button>

            <button
              type="button"
              disabled={!text}
              onClick={handleClear}
              title="Clear composer"
              className="composer-hide-tiny flex h-6 shrink-0 items-center gap-1 rounded-[6px] border border-border bg-bg px-1.5 font-medium text-text-muted transition-colors hover:bg-surface-hover hover:text-text disabled:opacity-40"
            >
              <Trash2 className="size-3" />
              <span className="composer-hide-narrow">Clear</span>
            </button>
          </div>

          <div className="flex shrink-0 items-center gap-1.5">
            <button
              type="button"
              onClick={() => void handleCancel()}
              title="Cancel (Esc)"
              className="composer-hide-tiny flex h-6 items-center gap-1 rounded-[6px] border border-border bg-bg px-2 font-medium text-text-muted transition-colors hover:bg-surface-hover hover:text-text"
            >
              <span className="composer-hide-narrow">Esc</span>
              <span>Cancel</span>
            </button>

            <button
              type="button"
              disabled={submitting || !text.trim()}
              onClick={() => void handleSubmit(Boolean(confirmPrompt))}
              title={
                enter
                  ? "Send (↵ or ⌘↵ · Shift+↵ newline)"
                  : "Paste (↵ or ⌘↵ · Shift+↵ newline)"
              }
              className="flex h-6 items-center gap-1 rounded-[6px] bg-accent px-2.5 font-semibold text-accent-fg transition-opacity hover:opacity-90 disabled:opacity-40"
            >
              <Send className="size-3" />
              <span>{confirmPrompt ? "Confirm" : enter ? "↵ Send" : "↵ Paste"}</span>
            </button>
          </div>
        </footer>
      </div>
    </div>
  );
}
