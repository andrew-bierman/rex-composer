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
  escapeAction,
  filterHistory,
  formatRelativeTime,
  isOnFirstLine,
  isOnLastLine,
  moveSelection,
  type HighlightLang,
} from "../lib/composer-utils";
import { highlightCode, previewHtml } from "../lib/highlight";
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

/** How long the first Esc on an unsent draft stays armed. */
const DISCARD_ARMED_MS = 4000;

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
  const [highlightedHtml, setHighlightedHtml] = useState("");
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
  const [historyActive, setHistoryActive] = useState(0);
  const draftBeforeHistoryRef = useRef("");

  // Confirmation & status
  const [confirmPrompt, setConfirmPrompt] = useState<{
    reason: string;
    strippedCount: number;
    sanitizedText: string;
    /** Set when the send that asked was a one-off, such as Ctrl+O. */
    enterOverride?: boolean;
  } | null>(null);
  const [discardArmed, setDiscardArmed] = useState(false);
  const [connectionLost, setConnectionLost] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [sentFlash, setSentFlash] = useState(false);
  const [copiedFlash, setCopiedFlash] = useState(false);

  const rootRef = useRef<HTMLDivElement>(null);
  const historyInputRef = useRef<HTMLInputElement>(null);
  const activeRowRef = useRef<HTMLButtonElement>(null);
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
        setConnectionLost(false);
        if (next.lastError) setErrorMsg(next.lastError);
      },
      onError: () => {
        if (active) setConnectionLost(true);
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

  // The shortcuts live on the root, so focus must stay inside it when the
  // focused control goes away. Preview has no textarea.
  const focusEditor = useCallback(() => {
    (textareaRef.current ?? rootRef.current)?.focus();
  }, []);

  // Focus textarea on mount and when leaving Preview
  useEffect(() => {
    if (!previewMode) focusEditor();
  }, [previewMode, focusEditor]);

  // Any edit, or a few seconds, makes the next Esc ask again
  useEffect(() => {
    setDiscardArmed(false);
  }, [text]);
  useEffect(() => {
    if (!discardArmed) return;
    const timer = setTimeout(() => setDiscardArmed(false), DISCARD_ARMED_MS);
    return () => clearTimeout(timer);
  }, [discardArmed]);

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
  const activeRow = moveSelection(historyActive, 0, filteredHistory.length);
  // An edited entry is a draft of its own: Up and Down must not replace it.
  const browseIndex = state.history[historyIndex]?.text === text ? historyIndex : -1;

  useEffect(() => {
    if (historyOpen) historyInputRef.current?.focus();
  }, [historyOpen]);
  useEffect(() => {
    if (historyOpen) activeRowRef.current?.scrollIntoView({ block: "nearest" });
  }, [historyOpen, activeRow, filteredHistory]);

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
    async (force = false, enterOverride = confirmPrompt?.enterOverride) => {
      if (submitting) return;
      if (!text.trim()) return;
      setSubmitting(true);
      setDiscardArmed(false);
      setErrorMsg(null);
      try {
        const res = await submitText({ text, enter: enterOverride ?? enter, force });
        if (res.needsConfirm) {
          // Edited meanwhile: the question is about text that is gone.
          if (latestTextRef.current !== text) return;
          setConfirmPrompt({
            reason: res.confirmReason ?? "Confirm send to target pane",
            strippedCount: res.strippedCount ?? 0,
            sanitizedText: res.sanitizedText ?? text,
            enterOverride,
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
        }
      } catch (err) {
        setErrorMsg(err instanceof Error ? err.message : String(err));
      } finally {
        setSubmitting(false);
        focusEditor();
      }
    },
    [confirmPrompt, enter, focusEditor, state.after, submitting, text],
  );

  const applyHistoryText = useCallback(
    (entryText: string) => {
      // Down from the loaded entry leads back to the draft it replaced.
      if (browseIndex === -1) draftBeforeHistoryRef.current = text;
      setHistoryIndex(state.history.findIndex((entry) => entry.text === entryText));
      setText(entryText);
      setConfirmPrompt(null);
      setHistoryOpen(false);
      requestAnimationFrame(() => {
        focusEditor();
        textareaRef.current?.setSelectionRange(entryText.length, entryText.length);
      });
    },
    [browseIndex, focusEditor, state.history, text],
  );

  const toggleHistory = useCallback(() => {
    if (historyOpen) {
      setHistoryOpen(false);
      focusEditor();
      return;
    }
    setHistoryQuery("");
    setHistoryActive(0);
    setHistoryOpen(true);
  }, [focusEditor, historyOpen]);

  /** Esc and the Cancel button. */
  const handleEscape = useCallback(() => {
    const action = escapeAction({
      confirmOpen: Boolean(confirmPrompt),
      historyOpen,
      hasDraft: text.trim().length > 0,
      discardArmed,
    });
    setDiscardArmed(action === "arm-discard");
    if (action === "cancel") {
      void handleCancel();
      return;
    }
    if (action === "dismiss-confirm") setConfirmPrompt(null);
    if (action === "close-history") setHistoryOpen(false);
    focusEditor();
  }, [confirmPrompt, discardArmed, focusEditor, handleCancel, historyOpen, text]);

  const handleCopyAll = useCallback(async () => {
    if (!text) return;
    const ok = await copyTextToClipboard(text);
    if (ok) {
      setCopiedFlash(true);
      setTimeout(() => setCopiedFlash(false), 1200);
    }
    focusEditor();
  }, [focusEditor, text]);

  const handleClear = useCallback(() => {
    setText("");
    setConfirmPrompt(null);
    setHistoryIndex(-1);
    focusEditor();
  }, [focusEditor]);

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

  /** Keys that work wherever the focus is: editor, Preview or history filter. */
  const handleRootKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    // Handled by the focused control, or meant for the input method
    if (e.defaultPrevented || e.nativeEvent.isComposing) return;

    if (e.key === "Escape") {
      e.preventDefault();
      // A held key is one press: it must not arm the discard and confirm it.
      if (!e.repeat) handleEscape();
      return;
    }

    if (!e.metaKey && !e.ctrlKey) return;

    if (e.key === "Enter") {
      e.preventDefault();
      const action = enterAction({
        confirmOpen: Boolean(confirmPrompt),
        modifier: true,
        repeat: e.repeat,
      });
      if (action !== "ignore") void handleSubmit(action === "confirm");
      return;
    }

    const lowerKey = e.key.toLowerCase();
    // Ctrl+R would reload the page and drop the draft.
    if (lowerKey === "h" || lowerKey === "r") {
      e.preventDefault();
      if (!e.repeat) toggleHistory();
      return;
    }

    if (lowerKey === "o" && e.ctrlKey && !e.metaKey && !e.altKey) {
      e.preventDefault();
      const action = enterAction({
        confirmOpen: Boolean(confirmPrompt),
        modifier: false,
        repeat: e.repeat,
      });
      if (action === "send") void handleSubmit(false, false);
    }
  };

  const handleHistoryKeyDown = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.nativeEvent.isComposing || e.metaKey || e.ctrlKey || e.altKey || e.shiftKey) return;
    if (e.key === "ArrowUp" || e.key === "ArrowDown") {
      e.preventDefault();
      setHistoryActive(
        moveSelection(activeRow, e.key === "ArrowUp" ? -1 : 1, filteredHistory.length),
      );
      return;
    }
    if (e.key === "Enter") {
      e.preventDefault();
      if (!e.repeat && activeRow >= 0) applyHistoryText(filteredHistory[activeRow].text);
    }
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
      // Cmd/Ctrl+Enter is handled on the root.
      if (!e.metaKey && !e.ctrlKey && !e.shiftKey && !e.altKey) {
        e.preventDefault();
        const action = enterAction({
          confirmOpen: Boolean(confirmPrompt),
          modifier: false,
          repeat: e.repeat,
        });
        if (action !== "ignore") void handleSubmit(action === "confirm");
        return;
      }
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
      if (browseIndex === -1) {
        draftBeforeHistoryRef.current = text;
      }
      const nextIdx = Math.min(browseIndex + 1, state.history.length - 1);
      setHistoryIndex(nextIdx);
      setText(state.history[nextIdx].text);
      return;
    }

    if (
      e.key === "ArrowDown" &&
      !e.shiftKey &&
      !e.altKey &&
      browseIndex >= 0 &&
      (e.metaKey || e.ctrlKey || isOnLastLine(text, el.selectionEnd))
    ) {
      e.preventDefault();
      const nextIdx = browseIndex - 1;
      setHistoryIndex(nextIdx);
      if (nextIdx === -1) {
        setText(draftBeforeHistoryRef.current);
      } else {
        setText(state.history[nextIdx].text);
      }
    }
  };

  return (
    <div
      ref={rootRef}
      tabIndex={-1}
      onKeyDown={handleRootKeyDown}
      className="composer-root composer-root-pad flex h-full w-full flex-col outline-none select-none"
    >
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
              onClick={toggleHistory}
              title={`Composer history (Ctrl+R or ⌘H) · ${state.history.length}`}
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
                onClick={() => {
                  setConfirmPrompt(null);
                  focusEditor();
                }}
                title="Dismiss (Esc)"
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
                {(confirmPrompt.enterOverride ?? enter) ? "Confirm & Send" : "Confirm & Paste"}
              </button>
            </div>
          </div>
        )}

        {/* First Esc on an unsent draft */}
        {discardArmed && (
          <div
            role="status"
            className="border-b border-amber-500/30 bg-amber-500/10 px-2.5 py-1 text-xs font-medium text-amber-700 dark:text-amber-300"
          >
            Esc again to discard draft
          </div>
        )}

        {/* Bridge gone: EventSource keeps retrying, and a state event clears this */}
        {connectionLost && (
          <div
            role="alert"
            className="border-b border-red-500/30 bg-red-500/10 px-2.5 py-1 text-xs text-red-600 dark:text-red-300"
          >
            Connection lost, your draft is still here
          </div>
        )}

        {/* Error Banner */}
        {errorMsg && (
          <div className="flex items-center justify-between gap-2 border-b border-red-500/30 bg-red-500/10 px-2.5 py-1 text-xs text-red-600 dark:text-red-300">
            <span className="truncate">{errorMsg}</span>
            <button
              type="button"
              onClick={() => {
                setErrorMsg(null);
                focusEditor();
              }}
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
                  placeholder="Compose prompt or command… (↵ send, Ctrl+O paste only, Shift+↵ newline, Ctrl+R history, Esc cancel)"
                  className="composer-editor-layer composer-editor-pad relative z-10 min-h-0 w-full flex-1 resize-none bg-transparent text-transparent caret-text outline-none placeholder:text-text-subtle selection:bg-sky-500/25"
                />
              </>
            )}
          </div>

          {/* History Picker Drawer */}
          {historyOpen && (
            <aside className="absolute inset-y-0 right-0 z-20 flex w-full flex-col border-l border-border bg-surface sm:static sm:w-64 sm:shrink-0">
              <div className="flex items-center gap-1.5 border-b border-border p-1.5">
                <input
                  ref={historyInputRef}
                  type="text"
                  role="combobox"
                  aria-label="Filter history"
                  aria-expanded="true"
                  aria-controls="composer-history-list"
                  aria-activedescendant={
                    activeRow >= 0 ? `composer-history-${activeRow}` : undefined
                  }
                  value={historyQuery}
                  onChange={(e) => {
                    setHistoryQuery(e.target.value);
                    setHistoryActive(0);
                  }}
                  onKeyDown={handleHistoryKeyDown}
                  placeholder="Filter history… (↑/↓, ↵ load)"
                  className="w-full rounded-[6px] border border-border bg-bg px-2 py-1 text-xs text-text outline-none placeholder:text-text-subtle focus:border-accent"
                />
                <button
                  type="button"
                  onClick={toggleHistory}
                  title="Close history (Esc)"
                  className="flex size-6 shrink-0 items-center justify-center rounded-[6px] border border-border bg-bg text-text-muted hover:text-text sm:hidden"
                >
                  <X className="size-3.5" />
                </button>
              </div>
              <div
                id="composer-history-list"
                role="listbox"
                aria-label="Composer history"
                className="flex-1 space-y-1 overflow-y-auto p-1.5"
              >
                {filteredHistory.length === 0 ? (
                  <p className="px-2 py-4 text-center text-xs text-text-muted">
                    {state.historyEnabled ? "No matching history entries" : "History disabled"}
                  </p>
                ) : (
                  filteredHistory.map((entry, idx) => (
                    <button
                      key={`${entry.ts ?? idx}-${idx}`}
                      ref={idx === activeRow ? activeRowRef : undefined}
                      id={`composer-history-${idx}`}
                      type="button"
                      role="option"
                      aria-selected={idx === activeRow}
                      tabIndex={-1}
                      onClick={() => applyHistoryText(entry.text)}
                      className={cn(
                        "w-full rounded-[6px] border p-2 text-left transition-colors hover:border-border hover:bg-surface-hover",
                        idx === activeRow
                          ? "border-border bg-surface-active"
                          : "border-transparent",
                      )}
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
              onClick={() => {
                setEnter((e) => !e);
                // An open confirmation follows the toggle, not the Ctrl+O before it.
                setConfirmPrompt((prev) => prev && { ...prev, enterOverride: undefined });
              }}
              title={
                enter
                  ? "Sending with Enter (click for Paste only, or Ctrl+O once)"
                  : "Paste only (click for Send + Enter)"
              }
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
              onClick={handleEscape}
              title={discardArmed ? "Discard the unsent draft (Esc)" : "Cancel (Esc)"}
              className="composer-hide-tiny flex h-6 items-center gap-1 rounded-[6px] border border-border bg-bg px-2 font-medium text-text-muted transition-colors hover:bg-surface-hover hover:text-text"
            >
              <span className="composer-hide-narrow">Esc</span>
              <span>{discardArmed ? "Discard" : "Cancel"}</span>
            </button>

            <button
              type="button"
              disabled={submitting || !text.trim()}
              onClick={() => void handleSubmit(Boolean(confirmPrompt))}
              title={
                enter
                  ? "Send (↵ or ⌘↵ · Ctrl+O paste only · Shift+↵ newline)"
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
