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
  CornerDownLeft,
  Eye,
  History,
  Moon,
  Send,
  Sun,
  Terminal,
  X,
} from "lucide-react";
import { cancelComposer, fetchState, submitText, subscribeEvents } from "../api/client";
import type { ComposerState, TargetKind } from "../api/types";
import {
  countTextMetrics,
  defaultLangForTarget,
  filterHistory,
  formatRelativeTime,
  isOnFirstLine,
  isOnLastLine,
  type HighlightLang,
} from "../lib/composer-utils";
import { glassVariants } from "../lib/glass-variants";
import { highlightCode } from "../lib/highlight";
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

function TargetIcon({ kind }: { kind: TargetKind }) {
  if (kind === "agent") return <Bot className="size-3.5 text-sky-400" />;
  if (kind === "shell") return <Terminal className="size-3.5 text-emerald-400" />;
  return <AlertTriangle className="size-3.5 text-amber-400" />;
}

export function ComposerApp() {
  const [state, setState] = useState<ComposerState>(INITIAL_STATE);
  const [text, setText] = useState("");
  const [enter, setEnter] = useState(true);
  const [lang, setLang] = useState<HighlightLang>("bash");
  const [langTouched, setLangTouched] = useState(false);
  const [previewMode, setPreviewMode] = useState(false);
  const [highlightedHtml, setHighlightedHtml] = useState("");
  const [isDark, setIsDark] = useState(() =>
    typeof window !== "undefined"
      ? window.matchMedia("(prefers-color-scheme: dark)").matches
      : true,
  );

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

  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const backdropRef = useRef<HTMLDivElement>(null);

  // Apply dark/light and transparent window classes
  useEffect(() => {
    const root = document.documentElement;
    root.classList.toggle("dark", isDark);
  }, [isDark]);

  useEffect(() => {
    const root = document.documentElement;
    root.classList.toggle("transparent-window", state.transparent);
  }, [state.transparent]);

  // Initial fetch + SSE subscription
  useEffect(() => {
    let active = true;
    fetchState()
      .then((initial) => {
        if (!active) return;
        setState(initial);
        setEnter(initial.defaultEnter);
        if (!langTouched) {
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
  }, [langTouched]);

  // Focus textarea on mount
  useEffect(() => {
    textareaRef.current?.focus();
  }, []);

  // Shiki async highlight (keeps typing lag-free)
  useEffect(() => {
    let cancelled = false;
    const timer = setTimeout(() => {
      highlightCode(text, lang, isDark)
        .then((html) => {
          if (!cancelled) setHighlightedHtml(html);
        })
        .catch(() => {
          // Keep previous highlight on transient error
        });
    }, 16);
    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  }, [text, lang, isDark]);

  const syncScroll = useCallback(() => {
    if (textareaRef.current && backdropRef.current) {
      backdropRef.current.scrollTop = textareaRef.current.scrollTop;
      backdropRef.current.scrollLeft = textareaRef.current.scrollLeft;
    }
  }, []);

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

  const handleSubmit = useCallback(
    async (force = false) => {
      if (submitting) return;
      if (!text.trim()) return;
      setSubmitting(true);
      setErrorMsg(null);
      try {
        const res = await submitText({ text, enter, force });
        if (res.needsConfirm) {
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
          setText("");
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

  const handleKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
      e.preventDefault();
      void handleSubmit(Boolean(confirmPrompt));
      return;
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
    const el = e.currentTarget;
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
    <div className="flex h-full w-full flex-col p-2.5 select-none">
      <div
        className={cn(
          glassVariants({ variant: "material", intensity: "strong" }),
          "rat-glass-surface flex h-full w-full flex-col overflow-hidden rounded-[20px]",
        )}
      >
        {/* Header Bar */}
        <header className="flex items-center justify-between gap-2 border-b border-glass-border px-3.5 py-2.5">
          <div className="flex min-w-0 items-center gap-2">
            <div className="glass-liquid flex items-center gap-1.5 rounded-full px-2.5 py-1 text-xs font-medium text-glass-label">
              <TargetIcon kind={state.target.kind} />
              <span className="truncate font-semibold">{state.target.name}</span>
              <span className="text-glass-label-tertiary">·</span>
              <span className="max-w-[180px] truncate text-glass-label-secondary font-mono text-[11px]">
                {state.target.cwd}
              </span>
              {!state.target.bracketedPaste && (
                <span
                  title="Bracketed paste is off in target"
                  className="ml-1 rounded-full bg-amber-500/20 px-1.5 py-0.5 text-[10px] text-amber-400"
                >
                  raw
                </span>
              )}
            </div>

            {sentFlash && (
              <span className="flex items-center gap-1 rounded-full bg-emerald-500/20 px-2 py-0.5 text-[11px] font-medium text-emerald-400">
                <Check className="size-3" /> Sent
              </span>
            )}
          </div>

          <div className="flex items-center gap-1.5">
            {/* Syntax Language Selector */}
            <div className="glass-liquid flex items-center rounded-full p-0.5 text-[11px]">
              {(["bash", "markdown", "text"] as const).map((mode) => (
                <button
                  key={mode}
                  type="button"
                  onClick={() => {
                    setLang(mode);
                    setLangTouched(true);
                  }}
                  className={cn(
                    "rounded-full px-2 py-0.5 font-medium transition-colors",
                    lang === mode
                      ? "bg-fill-strong text-glass-label"
                      : "text-glass-label-secondary hover:text-glass-label",
                  )}
                >
                  {mode === "bash" ? "Shell" : mode === "markdown" ? "MD" : "Plain"}
                </button>
              ))}
            </div>

            {/* Code / Preview Toggle */}
            <button
              type="button"
              onClick={() => setPreviewMode((p) => !p)}
              title={previewMode ? "Switch to editor" : "Preview highlighted output"}
              className={cn(
                "glass-liquid flex items-center gap-1 rounded-full px-2.5 py-1 text-[11px] font-medium transition-colors",
                previewMode ? "text-primary-label" : "text-glass-label-secondary hover:text-glass-label",
              )}
            >
              {previewMode ? <Code2 className="size-3" /> : <Eye className="size-3" />}
              <span>{previewMode ? "Edit" : "Preview"}</span>
            </button>

            {/* History Toggle */}
            <button
              type="button"
              onClick={() => setHistoryOpen((o) => !o)}
              title="Composer history (⌘H)"
              className={cn(
                "glass-liquid flex items-center gap-1 rounded-full px-2.5 py-1 text-[11px] font-medium transition-colors",
                historyOpen ? "text-primary-label" : "text-glass-label-secondary hover:text-glass-label",
              )}
            >
              <History className="size-3" />
              <span>{state.history.length}</span>
            </button>

            {/* Theme Toggle */}
            <button
              type="button"
              onClick={() => setIsDark((d) => !d)}
              title="Toggle light/dark glass"
              className="glass-liquid flex size-7 items-center justify-center rounded-full text-glass-label-secondary hover:text-glass-label"
            >
              {isDark ? <Sun className="size-3.5" /> : <Moon className="size-3.5" />}
            </button>

            {/* Cancel / Close */}
            <button
              type="button"
              onClick={() => void handleCancel()}
              title="Cancel (Esc)"
              className="glass-liquid flex size-7 items-center justify-center rounded-full text-glass-label-secondary hover:text-glass-label"
            >
              <X className="size-3.5" />
            </button>
          </div>
        </header>

        {/* Confirmation Banner */}
        {confirmPrompt && (
          <div className="flex items-center justify-between gap-3 border-b border-amber-500/30 bg-amber-500/15 px-3.5 py-2 text-xs">
            <div className="flex min-w-0 items-center gap-2 text-amber-200">
              <AlertTriangle className="size-4 shrink-0 text-amber-400" />
              <span className="truncate font-medium">
                {confirmPrompt.reason}
                {confirmPrompt.strippedCount > 0 &&
                  ` (${confirmPrompt.strippedCount} control char(s) stripped)`}
              </span>
            </div>
            <div className="flex shrink-0 items-center gap-1.5">
              <button
                type="button"
                onClick={() => setConfirmPrompt(null)}
                className="rounded-full bg-fill px-2.5 py-1 text-[11px] font-medium text-glass-label hover:bg-fill-strong"
              >
                Dismiss
              </button>
              <button
                type="button"
                onClick={() => void handleSubmit(true)}
                className="rounded-full bg-amber-500 px-3 py-1 text-[11px] font-semibold text-black hover:bg-amber-400"
              >
                Confirm & Send
              </button>
            </div>
          </div>
        )}

        {/* Error Banner */}
        {errorMsg && (
          <div className="flex items-center justify-between gap-2 border-b border-red-500/30 bg-red-500/15 px-3.5 py-1.5 text-xs text-red-300">
            <span className="truncate">{errorMsg}</span>
            <button
              type="button"
              onClick={() => setErrorMsg(null)}
              className="text-red-200 hover:text-white"
            >
              <X className="size-3.5" />
            </button>
          </div>
        )}

        {/* Main Body: Editor + Optional History Drawer */}
        <div className="relative flex min-h-0 flex-1">
          <div className="relative min-w-0 flex-1">
            {previewMode ? (
              <div
                className="composer-editor-layer composer-shiki-pre h-full w-full overflow-auto p-3.5 select-text"
                dangerouslySetInnerHTML={{
                  __html:
                    highlightedHtml ||
                    `<pre class="shiki"><code>${text || "Nothing to preview"}</code></pre>`,
                }}
              />
            ) : (
              <>
                <div
                  ref={backdropRef}
                  aria-hidden="true"
                  className="composer-editor-layer composer-shiki-pre pointer-events-none absolute inset-0 overflow-hidden p-3.5"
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
                  placeholder="Compose multi-line prompt or command… (⌘Enter to send, ↑/↓ for history)"
                  className="composer-editor-layer relative z-10 h-full w-full resize-none bg-transparent p-3.5 text-transparent caret-glass-label outline-none placeholder:text-glass-label-quaternary selection:bg-sky-500/30"
                />
              </>
            )}
          </div>

          {/* History Picker Sidebar */}
          {historyOpen && (
            <aside className="flex w-72 shrink-0 flex-col border-l border-glass-border bg-fill-faint">
              <div className="border-b border-glass-border p-2">
                <input
                  type="text"
                  value={historyQuery}
                  onChange={(e) => setHistoryQuery(e.target.value)}
                  placeholder="Filter history…"
                  className="w-full rounded-lg bg-fill px-2.5 py-1.5 text-xs text-glass-label outline-none placeholder:text-glass-label-quaternary"
                />
              </div>
              <div className="flex-1 overflow-y-auto p-1.5 space-y-1">
                {filteredHistory.length === 0 ? (
                  <p className="px-2 py-4 text-center text-xs text-glass-label-tertiary">
                    {state.historyEnabled ? "No matching history entries" : "History disabled"}
                  </p>
                ) : (
                  filteredHistory.map((entry, idx) => (
                    <button
                      key={`${entry.ts ?? idx}-${idx}`}
                      type="button"
                      onClick={() => applyHistoryText(entry.text)}
                      className="w-full rounded-lg p-2 text-left transition-colors hover:bg-fill"
                    >
                      <div className="line-clamp-2 font-mono text-[11px] text-glass-label">
                        {entry.text}
                      </div>
                      <div className="mt-1 flex items-center justify-between text-[10px] text-glass-label-tertiary">
                        <span className="truncate">{entry.cwd ?? ""}</span>
                        <span>{formatRelativeTime(entry.ts)}</span>
                      </div>
                    </button>
                  ))
                )}
              </div>
            </aside>
          )}
        </div>

        {/* Footer Toolbar */}
        <footer className="flex items-center justify-between gap-2 border-t border-glass-border px-3.5 py-2">
          <div className="flex items-center gap-3 text-[11px] text-glass-label-secondary">
            {/* Paste-only vs Send+Enter toggle */}
            <div className="glass-liquid flex items-center rounded-full p-0.5">
              <button
                type="button"
                onClick={() => setEnter(true)}
                className={cn(
                  "flex items-center gap-1 rounded-full px-2.5 py-0.5 font-medium transition-colors",
                  enter ? "bg-fill-strong text-glass-label" : "text-glass-label-secondary",
                )}
              >
                <CornerDownLeft className="size-3" />
                <span>Send + Enter</span>
              </button>
              <button
                type="button"
                onClick={() => setEnter(false)}
                className={cn(
                  "rounded-full px-2.5 py-0.5 font-medium transition-colors",
                  !enter ? "bg-fill-strong text-glass-label" : "text-glass-label-secondary",
                )}
              >
                Paste only
              </button>
            </div>

            <span className="font-mono text-glass-label-tertiary">
              {metrics.lines} {metrics.lines === 1 ? "line" : "lines"} · {metrics.chars} chars
            </span>
          </div>

          <div className="flex items-center gap-2">
            <span className="hidden text-[11px] text-glass-label-tertiary sm:inline">
              Esc cancel · ⌘Enter send
            </span>
            <button
              type="button"
              disabled={submitting || !text.trim()}
              onClick={() => void handleSubmit(Boolean(confirmPrompt))}
              className={cn(
                "flex items-center gap-1.5 rounded-full px-3.5 py-1.5 text-xs font-semibold transition-all",
                "bg-primary text-primary-foreground shadow-sm hover:opacity-95 disabled:opacity-40",
              )}
            >
              <Send className="size-3" />
              <span>{confirmPrompt ? "Confirm" : enter ? "Send" : "Paste"}</span>
            </button>
          </div>
        </footer>
      </div>
    </div>
  );
}
