import { useEffect, useRef } from "react";
import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import { tui, SPAWN_COLS, SPAWN_ROWS, MIN_FIT_COLS, MIN_FIT_ROWS } from "../api/tui";
import { termFontSizeFromWheel } from "../lib/docFontZoom";
import { attachImeHeuristic } from "../lib/imeAnchor";
import {
  attachImeCommitFallback,
  createImeSendLog,
} from "../lib/imeCommitFallback";
import { attachInkHardwareCursorLock } from "../lib/lockInkHardwareCursor";
import { canFitInHost } from "../lib/termFitSafe";
import {
  captureTermScroll,
  restoreTermScroll,
  termOwnsFocus,
} from "../lib/termScroll";
import { attachCapsLockImeFix } from "../lib/xtermCapsLockIme";
import { useAppStore } from "../store/appStore";

export type TermHandle = {
  term: Terminal;
  focus: () => void;
  /** Clear scrollback + screen before ↻ so old TUI chrome does not linger. */
  resetClear: () => void;
  /** Fit xterm to host and push cols/rows to the PTY. */
  refit: () => void;
  cols: () => number;
  rows: () => number;
  getSelection: () => string;
  clearSelection: () => void;
  hasSelection: () => boolean;
  selectAll: () => void;
};

type Props = {
  sessionId: string;
  /** System Terminal needs a visible caret; Ink AI CLIs hide the hardware one. */
  cliId: string;
  visible: boolean;
  onSubmitChat: () => void;
  /** Non-submit PTY write (typing / paste) — parent may disarm activity pulse. */
  onUserComposing?: () => void;
  onActivityData: (data: string) => void;
  /** User submitted /clear|/new|/reset — drop bound CLI session id. */
  onCliSessionCleared?: () => void;
  onContextMenu?: (
    clientX: number,
    clientY: number,
    hasSelection: boolean
  ) => void;
  onExit?: () => void;
  onTermReady?: (handle: TermHandle | null) => void;
};

type CoreDims = {
  _core?: {
    _renderService?: {
      dimensions?: { css?: { cell?: { width?: number; height?: number } } };
    };
    viewport?: { syncScrollArea?: (force?: boolean) => void };
  };
};

function focusTerm(term: Terminal) {
  try {
    term.focus();
  } catch {
    /* ignore */
  }
}

export default function TerminalHost({
  sessionId,
  cliId,
  visible,
  onSubmitChat,
  onUserComposing,
  onActivityData,
  onCliSessionCleared,
  onContextMenu,
  onExit,
  onTermReady,
}: Props) {
  const hostRef = useRef<HTMLDivElement>(null);
  const termLocal = useRef<Terminal | null>(null);
  const fitRef = useRef<FitAddon | null>(null);
  const fitPaneRef = useRef<(opts?: { force?: boolean }) => void>(() => {});
  const scheduleFitRef = useRef<() => void>(() => {});
  const visibleRef = useRef(visible);
  const clearBufRef = useRef("");
  const termFontSize = useAppStore((s) => s.termFontSize);
  const setTermFontSize = useAppStore((s) => s.setTermFontSize);
  const termFontSizeRef = useRef(termFontSize);
  termFontSizeRef.current = termFontSize;
  const persistFontTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const callbacks = useRef({
    onSubmitChat,
    onUserComposing,
    onActivityData,
    onCliSessionCleared,
    onExit,
    onTermReady,
  });
  callbacks.current = {
    onSubmitChat,
    onUserComposing,
    onActivityData,
    onCliSessionCleared,
    onExit,
    onTermReady,
  };
  visibleRef.current = visible;

  // Last grid we pushed to the PTY. xterm and the PTY must agree on cols/rows:
  // a one-column mismatch makes the CLI wrap/erase at a different width than
  // xterm renders, and Ink's input box drifts by a row with every redraw.
  const lastSentSizeRef = useRef<{ cols: number; rows: number } | null>(null);

  const fitPane = (opts?: { force?: boolean }) => {
    const term = termLocal.current;
    const fit = fitRef.current;
    const host = hostRef.current;
    if (!term || !fit || !host) return;
    // Hidden panes stay at the 120x40 spawn grid (see Terminal options below),
    // which already matches the PTY; resizing them while invisible only adds
    // reflow churn that the TUI has to recover from when the tab is shown.
    if (!opts?.force && !visibleRef.current) return;

    const core = term as unknown as CoreDims;
    const dims = core._core?._renderService?.dimensions;
    const cellW = dims?.css?.cell?.width ?? 0;
    const cellH = dims?.css?.cell?.height ?? 0;

    if (cellW > 0 && cellH > 0) {
      if (!canFitInHost(host.clientWidth, host.clientHeight, cellW, cellH)) {
        return;
      }
    } else if (host.clientWidth < 160 || host.clientHeight < 80) {
      return;
    }

    // Sibling split (top-right CLI) shrinks this host; layout can zero
    // scrollTop and xterm then jumps ydisp to the top of scrollback.
    const scrollSnap = captureTermScroll(term.buffer.active);

    // Trust FitAddon: it measures the real cell size and the host box, and it
    // resizes xterm exactly once. The old custom propose/clamp path could
    // disagree with fit() and trigger a second reflow (two SIGWINCHs to the
    // TUI per layout tick).
    fit.fit();

    try {
      core._core?.viewport?.syncScrollArea?.(true);
    } catch {
      /* ignore */
    }

    restoreTermScroll(term, scrollSnap);

    const cols = term.cols | 0;
    const rows = term.rows | 0;
    if (cols < MIN_FIT_COLS || rows < MIN_FIT_ROWS) return;

    const prev = lastSentSizeRef.current;
    if (!prev || prev.cols !== cols || prev.rows !== rows) {
      lastSentSizeRef.current = { cols, rows };
      void tui.resize(sessionId, cols, rows);
    }
  };

  fitPaneRef.current = fitPane;

  useEffect(() => {
    const host = hostRef.current;
    if (!host) return;

    // Cursor / Claude / Ink TUIs draw their own caret (inverse cell). They often
    // park the hardware cursor on the same cell (or the row under the input).
    // A bg-colored *block* cursor uses !important fill and erases that inverse
    // cell — caret vanishes while typing still works. Use bar + bg-matched
    // cursor color: no cell fill, and the 1px bar is invisible on the dark bg.
    // System Terminal has no Ink caret — show a normal blinking block instead.
    const bg = "#0c0c0c";
    const fg = "#cccccc";
    const isSystemTerminal = cliId === "terminal";
    const term = new Terminal({
      // Match the spawn grid the PTY opened with (`SPAWN_COLS` / `SPAWN_ROWS`,
      // shared with `src-tauri/src/pty.rs`). An 80×24 xterm against a 120×40
      // PTY wraps every line mid-word and the TUI never recovers its cursor
      // math.
      cols: SPAWN_COLS,
      rows: SPAWN_ROWS,
      cursorBlink: isSystemTerminal,
      cursorStyle: isSystemTerminal ? "block" : "bar",
      cursorWidth: 1,
      cursorInactiveStyle: isSystemTerminal ? "block" : "outline",
      fontFamily:
        'Menlo, Monaco, Cascadia Mono, Consolas, "Courier New", monospace',
      fontSize: termFontSizeRef.current,
      theme: {
        background: bg,
        foreground: fg,
        cursor: isSystemTerminal ? fg : bg,
        cursorAccent: bg,
        selectionBackground: "#264f78",
        selectionInactiveBackground: "#264f78",
      },
    });
    const fit = new FitAddon();
    term.loadAddon(fit);
    term.open(host);
    termLocal.current = term;
    fitRef.current = fit;

    // Fit once synchronously before attaching the PTY data listener: when the
    // layout is already measurable this gives xterm the real grid for the very
    // first byte. If not, the scheduled fits below retry.
    fitPane();

    // Ink AI CLIs park hardware cursor at row end; pin IME to inverse caret
    // (otherwise Windows candidate window sits at the far right).
    const ime = attachImeHeuristic(term);
    // CLIs may DECSCUSR → block and erase the Ink caret; keep bar locked.
    const inkCursorLock = isSystemTerminal
      ? null
      : attachInkHardwareCursorLock(term);
    // Mac only: CapsLock 中/英 during composition double-sends on WKWebView.
    const capsLockIme = tui.isMac ? attachCapsLockImeFix(term) : null;

    const handle: TermHandle = {
      term,
      focus: () => focusTerm(term),
      resetClear: () => {
        try {
          term.reset();
          term.clear();
          term.write("\x1b[0m\x1b[2J\x1b[H");
          term.scrollToBottom();
        } catch {
          /* ignore */
        }
      },
      refit: () => fitPane({ force: true }),
      cols: () => term.cols | 0,
      rows: () => term.rows | 0,
      getSelection: () => term.getSelection(),
      clearSelection: () => term.clearSelection(),
      hasSelection: () => term.hasSelection(),
      selectAll: () => term.selectAll(),
    };
    callbacks.current.onTermReady?.(handle);

    if (term.textarea) {
      term.textarea.setAttribute("lang", "zh-CN");
    }

    const writeToSession = (
      data: string,
      opts?: { skipImeDedupe?: boolean }
    ) => {
      if (capsLockIme && !opts?.skipImeDedupe) {
        const filtered = capsLockIme.filterData(data);
        if (filtered === null) return;
        data = filtered;
      }
      clearBufRef.current = tui.pushCliClearBuffer(clearBufRef.current, data);
      if (tui.looksLikeCliClearSubmit(clearBufRef.current)) {
        clearBufRef.current = "";
        callbacks.current.onCliSessionCleared?.();
      }
      if (tui.dataLooksLikeSubmit(data)) {
        callbacks.current.onSubmitChat();
      } else if (data.length > 0) {
        callbacks.current.onUserComposing?.();
      }
      void tui.write(sessionId, data);
    };

    // IME punctuation commits (，。？！ 等) can be dropped by xterm 5.5 on both
    // WKWebView and WebView2: the commit's `input` event is ignored and the
    // textarea diff runs before the IME writes, so the char only appears on the
    // next keystroke. Recover any commit xterm did not actually send.
    const imeSendLog = createImeSendLog();
    const imeCommit = attachImeCommitFallback({
      textarea: term.textarea,
      sendLog: imeSendLog,
      send: (text) => writeToSession(text, { skipImeDedupe: true }),
      onRecovered: (text) => {
        if (import.meta.env.DEV) {
          console.warn("[ime] recovered dropped commit:", text);
        }
      },
    });

    const deleteSelection = () => {
      const payload = tui.selectionDeletePayload(term.getSelection());
      term.clearSelection();
      if (payload) void tui.write(sessionId, payload);
    };

    const dataDisp = term.onData((data) => {
      imeSendLog.noteSent(data);
      writeToSession(data);
    });

    term.attachCustomKeyEventHandler((ev) => {
      if (
        tui.chatSubmitKeyAction({
          type: ev.type,
          key: ev.key,
          code: ev.code,
          keyCode: ev.keyCode,
          which: ev.which,
          isComposing: ev.isComposing,
        }) === "submit"
      ) {
        callbacks.current.onSubmitChat();
      }

      if (
        tui.shouldSuppressForImeComposition({
          type: ev.type,
          key: ev.key,
          code: ev.code,
          keyCode: ev.keyCode,
          which: ev.which,
        })
      ) {
        return false;
      }

      if (
        tui.selectionDeleteAction(ev, term.hasSelection()) ===
        "deleteSelection"
      ) {
        ev.preventDefault();
        ev.stopPropagation();
        deleteSelection();
        return false;
      }

      if (tui.lineClearAction(ev) === "clearLine") {
        ev.preventDefault();
        ev.stopPropagation();
        term.clearSelection();
        void tui.write(sessionId, tui.LINE_CLEAR_PAYLOAD);
        return false;
      }

      if (tui.undoAction(ev) === "undo") {
        ev.preventDefault();
        ev.stopPropagation();
        void tui.write(sessionId, tui.UNDO_PAYLOAD);
        return false;
      }

      const action = tui.clipboardAction(ev, term.hasSelection());
      if (action === "copy") {
        ev.preventDefault();
        ev.stopPropagation();
        void tui.clipboardWrite(term.getSelection());
        return false;
      }
      if (action === "paste") {
        ev.preventDefault();
        ev.stopPropagation();
        void (async () => {
          let text = "";
          try {
            text = await tui.clipboardRead();
          } catch {
            text = "";
          }
          if (text) {
            writeToSession(text);
            return;
          }
          // No text on the clipboard: if it holds an image, paste its address
          // (copied file path / web-image URL / temp PNG) instead.
          try {
            const ref = await tui.clipboardImageRef();
            if (ref) writeToSession(ref);
          } catch {
            /* no image or clipboard unavailable — nothing to paste */
          }
        })();
        return false;
      }
      return true;
    });

    // Track xterm's write queue: resizing while PTY bytes are still being
    // parsed reflows the buffer under the TUI's feet.
    let pendingWrites = 0;
    let lastParseDoneAt = 0;

    // One resize path for every trigger (ResizeObserver / window resize /
    // pane show). A fit requested during output is deferred until the write
    // queue drains and the stream has been quiet for QUIET_MS, with a cap so a
    // continuously streaming reply still gets resized eventually. Drain
    // callbacks re-arm the check — no fixed polling interval.
    const QUIET_MS = 120;
    const MAX_DEFER_MS = 500;
    let fitRaf = 0;
    let fitTimer: number | null = null;
    let deferredSince = 0;
    let fitDeferred = false;

    const clearFitRaf = () => {
      if (fitRaf) {
        cancelAnimationFrame(fitRaf);
        fitRaf = 0;
      }
    };

    const clearFitTimer = () => {
      if (fitTimer != null) {
        window.clearTimeout(fitTimer);
        fitTimer = null;
      }
    };

    // Cancel *every* pending fit: the deferred-fit state, its timer, and any
    // already-queued rAF. One call so callers cannot cancel half of it — a rAF
    // left behind would run `fitNow()` after unmount on a disposed xterm.
    const cancelPendingFits = () => {
      fitDeferred = false;
      deferredSince = 0;
      clearFitTimer();
      clearFitRaf();
    };

    // Set on unmount so a callback that already fired (or a rAF scheduled
    // before cleanup) cannot start a new fit cycle.
    let disposed = false;

    const fitNow = () => {
      if (disposed) return;
      const keepFocus = termOwnsFocus(term.textarea, document.activeElement);
      fitPane();
      // Sibling pane resize must not steal focus from the new CLI.
      if (keepFocus && visibleRef.current) focusTerm(term);
    };

    const queueFitRaf = () => {
      if (fitRaf || disposed) return;
      fitRaf = requestAnimationFrame(() => {
        fitRaf = 0;
        fitNow();
      });
    };

    function armDeferredFitTimer() {
      if (fitTimer != null || disposed) return;
      const now = performance.now();
      const quietLeft = Math.max(16, QUIET_MS - (now - lastParseDoneAt) + 16);
      const capLeft = Math.max(16, MAX_DEFER_MS - (now - deferredSince));
      fitTimer = window.setTimeout(() => {
        fitTimer = null;
        runDeferredFitIfReady();
      }, Math.min(quietLeft, capLeft));
    }

    function runDeferredFitIfReady() {
      if (!fitDeferred || disposed) return;
      const now = performance.now();
      const quiet = pendingWrites === 0 && now - lastParseDoneAt >= QUIET_MS;
      if (quiet || now - deferredSince >= MAX_DEFER_MS) {
        cancelPendingFits();
        queueFitRaf();
      } else {
        armDeferredFitTimer();
      }
    }

    const scheduleFit = () => {
      if (disposed) return;
      const now = performance.now();
      const busy = pendingWrites > 0 || now - lastParseDoneAt < QUIET_MS;
      if (!busy) {
        cancelPendingFits();
        queueFitRaf();
        return;
      }
      if (!fitDeferred) {
        fitDeferred = true;
        deferredSince = now;
      }
      armDeferredFitTimer();
    };
    scheduleFitRef.current = scheduleFit;

    const unData = tui.onSessionData(sessionId, (data) => {
      pendingWrites++;
      term.write(data, () => {
        pendingWrites--;
        lastParseDoneAt = performance.now();
        // Queue drained: re-check the deferred fit instead of polling. The
        // quiet-window/cap decision still lives in the timer.
        if (pendingWrites === 0 && fitDeferred) {
          armDeferredFitTimer();
        }
      });
      callbacks.current.onActivityData(data);
    });

    const unExit = tui.onSessionExit(sessionId, () => {
      callbacks.current.onExit?.();
    });

    const ro =
      typeof ResizeObserver === "function"
        ? new ResizeObserver(() => scheduleFit())
        : null;
    ro?.observe(host);

    // Layout often settles after first paint (#root height / flex); refit a few
    // times. Repeated fits at the same grid are no-ops (size is deduped).
    const fitTimers = [0, 80, 300].map((ms) =>
      window.setTimeout(() => scheduleFit(), ms)
    );

    return () => {
      for (const t of fitTimers) window.clearTimeout(t);
      unData();
      unExit();
      dataDisp.dispose();
      imeCommit.detach();
      ro?.disconnect();
      // Order matters: flip the guard before cancelling so any callback that
      // fires during teardown silently returns instead of rescheduling.
      disposed = true;
      cancelPendingFits();
      scheduleFitRef.current = () => {};
      try {
        capsLockIme?.detach();
      } catch {
        /* ignore */
      }
      try {
        inkCursorLock?.detach();
      } catch {
        /* ignore */
      }
      try {
        ime.detach();
      } catch {
        /* ignore */
      }
      try {
        term.dispose();
      } catch {
        /* ignore */
      }
      termLocal.current = null;
      fitRef.current = null;
      callbacks.current.onTermReady?.(null);
    };
    // sessionId is stable per mount
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [sessionId]);

  useEffect(() => {
    const term = termLocal.current;
    if (!term || term.options.fontSize === termFontSize) return;
    term.options.fontSize = termFontSize;
    fitPaneRef.current();
  }, [termFontSize]);

  useEffect(() => {
    const host = hostRef.current;
    if (!host) return;
    const onWheel = (e: WheelEvent) => {
      const next = termFontSizeFromWheel(termFontSizeRef.current, e, {
        isMac: tui.isMac,
      });
      if (next == null) return;
      e.preventDefault();
      e.stopPropagation();
      if (next === termFontSizeRef.current) return;
      setTermFontSize(next);
      if (persistFontTimerRef.current) {
        clearTimeout(persistFontTimerRef.current);
      }
      persistFontTimerRef.current = setTimeout(() => {
        persistFontTimerRef.current = null;
        void tui.setPrefs({ termFontSize: useAppStore.getState().termFontSize });
      }, 300);
    };
    host.addEventListener("wheel", onWheel, { passive: false, capture: true });
    return () => {
      host.removeEventListener("wheel", onWheel, { capture: true });
      if (persistFontTimerRef.current) {
        clearTimeout(persistFontTimerRef.current);
        persistFontTimerRef.current = null;
        void tui.setPrefs({ termFontSize: useAppStore.getState().termFontSize });
      }
    };
  }, [setTermFontSize]);

  useEffect(() => {
    if (!visible) return;
    scheduleFitRef.current();
    const term = termLocal.current;
    if (term) focusTerm(term);
  }, [visible]);

  useEffect(() => {
    const onResize = () => {
      // Each pane keeps xterm and its PTY on the same grid; hidden panes are
      // guarded inside fitPane (they stay at the spawn grid until shown).
      scheduleFitRef.current();
    };
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, [sessionId]);

  return (
    <div
      className="pane-term-host"
      ref={hostRef}
      onContextMenu={(e) => {
        if (!onContextMenu) return;
        e.preventDefault();
        e.stopPropagation();
        const term = termLocal.current;
        onContextMenu(e.clientX, e.clientY, !!term?.hasSelection());
      }}
    />
  );
}
