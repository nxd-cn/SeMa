import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { readText, writeText } from "@tauri-apps/plugin-clipboard-manager";
import {
  clipboardAction,
  selectionDeleteAction,
  selectionDeletePayload,
  lineClearAction,
  LINE_CLEAR_PAYLOAD,
  undoAction,
  UNDO_PAYLOAD,
} from "../lib/clipboardKeys";
import {
  looksLikeCliClearSubmit,
  pushCliClearBuffer,
} from "../lib/cliClearCommand";
import { shouldSuppressForImeComposition } from "../lib/imeCompositionKeys";
import {
  chatSubmitKeyAction,
  dataLooksLikeSubmit,
} from "../lib/continueDismissKeys";

const isMac = navigator.userAgent.includes("Mac");
const isWin = navigator.userAgent.includes("Windows");

/**
 * Spawn grid for a fresh session. **Must match** `SPAWN_COLS` / `SPAWN_ROWS`
 * in `src-tauri/src/pty.rs`.
 *
 * `session_create` opens the PTY at this size, so xterm has to start on the
 * same grid: an 80×24 xterm against a 120×40 PTY wraps every line mid-word and
 * the TUI never recovers its cursor math.
 */
export const SPAWN_COLS = 120;
export const SPAWN_ROWS = 40;

/**
 * Smallest grid worth resizing to; below this a pane is too small to be a real
 * terminal and `resize` only makes the TUI thrash. Mirrors
 * `MIN_FIT_COLS` / `MIN_FIT_ROWS` in `src-tauri/src/pty.rs` and
 * `src/lib/termFitSafe.ts`.
 */
export const MIN_FIT_COLS = 20;
export const MIN_FIT_ROWS = 5;

// One Tauri event listener per backend event, fanning out to subscribers.
// Registering a listener per consumer made every payload fan out to N JS
// callbacks and payload deserializations (N = open panes for session:data).
//
// Listener registration is lazy + idempotent: the first subscriber arms the
// single `listen()`; later ones reuse it. Unsubscribing only drops the handler
// from the set — the Tauri listener stays armed for the process lifetime,
// which is correct here because these events are app-global and re-arming on
// every pane open/close would drop payloads in the gaps.
const sessionDataHandlers = new Map<string, Set<(data: string) => void>>();
const sessionExitHandlers = new Map<string, Set<() => void>>();
const catalogUpdatedHandlers = new Set<(status: CatalogStatus) => void>();
let sessionDataListening = false;
let sessionExitListening = false;
let catalogUpdatedListening = false;

function ensureSessionDataListener(): void {
  if (sessionDataListening) return;
  sessionDataListening = true;
  void listen<{ id: string; data: string }>("session:data", (e) => {
    const handlers = sessionDataHandlers.get(e.payload.id);
    if (!handlers) return;
    for (const cb of handlers) cb(e.payload.data);
  }).catch(() => {
    sessionDataListening = false;
  });
}

function ensureSessionExitListener(): void {
  if (sessionExitListening) return;
  sessionExitListening = true;
  void listen<{ id: string }>("session:exit", (e) => {
    const handlers = sessionExitHandlers.get(e.payload.id);
    if (!handlers) return;
    for (const cb of handlers) cb();
  }).catch(() => {
    sessionExitListening = false;
  });
}

function ensureCatalogUpdatedListener(): void {
  if (catalogUpdatedListening) return;
  catalogUpdatedListening = true;
  void listen<CatalogStatus>("catalog:updated", (e) => {
    for (const cb of catalogUpdatedHandlers) cb(e.payload);
  }).catch(() => {
    catalogUpdatedListening = false;
  });
}

function onSessionEvent<T>(
  map: Map<string, Set<(value: T) => void>>,
  id: string,
  cb: (value: T) => void,
  ensureListener: () => void
): () => void {
  ensureListener();
  let handlers = map.get(id);
  if (!handlers) {
    handlers = new Set();
    map.set(id, handlers);
  }
  handlers.add(cb);
  return () => {
    const current = map.get(id);
    if (!current) return;
    current.delete(cb);
    if (current.size === 0) map.delete(id);
  };
}

type Capabilities = {
  resume: boolean;
  resumeById: boolean;
  sessionBinding: boolean;
  artifacts: boolean;
  /**
   * The CLI handles "paste image" itself: it binds the key, reads the system
   * clipboard bitmap, saves a temp file and inserts that path. When true the
   * app must let the keystroke reach the PTY — a path we synthesize is never
   * seen by them. No bundled CLI enables this today; Claude / OpenCode paste
   * by path by default (huge bitmaps stalled their TUI).
   */
  nativeImagePaste: boolean;
  /**
   * On macOS this CLI binds `ctrl+v` (not `cmd+v`) as its paste key — Pi does.
   * The app then treats Ctrl+V as paste for that pane so both keys work;
   * mac terminals otherwise reserve Ctrl+V for `^V` literal-next.
   */
  macCtrlVPaste: boolean;
};

type LaunchInfo = {
  command: string;
  args: string[];
};

export type ToolInfo = {
  id: string;
  label: string;
  command: string;
  path: string;
  launch: LaunchInfo;
  capabilities: Capabilities;
  custom: boolean;
};

export type CatalogStatus = {
  bundledVersion: number;
  remoteVersion?: number | null;
  effectiveVersion: number;
  source: string;
  lastCheckMs?: number | null;
  remoteEnabled: boolean;
  error?: string;
};

type Prefs = {
  sidebarWidth: number;
  sidebarCollapsed: boolean;
  cliCounts: Record<string, number>;
  split: unknown;
  layout: unknown;
  homeDir: string;
  docFontSize?: number;
  termFontSize?: number;
  defaultShell?: string;
  remoteCatalogEnabled?: boolean;
};

type CreateResult = {
  id: string;
  label: string;
  canResume: boolean;
  cliSessionId?: string | null;
  knownBefore?: string[];
};

export type DocArtifact = { path: string; label: string; mtimeMs?: number };
export type LinkArtifact = { url: string; label?: string };
export type ArtifactsResult = { docs: DocArtifact[]; links: LinkArtifact[] };

export const tui = {
  isMac,
  isWin,
  createSession: (opts: { cwd?: string; cliId?: string }) =>
    invoke<CreateResult>("session_create", {
      cwd: opts.cwd,
      cliId: opts.cliId,
    }),
  respawnSession: (opts: {
    id: string;
    cwd?: string;
    cliId: string;
    cliSessionId?: string | null;
    excludeIds?: string[];
    cols?: number;
    rows?: number;
  }) =>
    invoke<{
      ok: boolean;
      usedBound: boolean;
      cliSessionId?: string | null;
      fallback?: boolean;
    }>("session_respawn", {
      id: opts.id,
      cwd: opts.cwd,
      cliId: opts.cliId,
      cliSessionId: opts.cliSessionId ?? null,
      excludeIds: opts.excludeIds ?? null,
      cols: opts.cols ?? null,
      rows: opts.rows ?? null,
    }),
  discoverCliSession: (opts: {
    cliId: string;
    cwd: string;
    sessionId?: string;
    excludeIds?: string[];
  }) =>
    invoke<{ cliSessionId: string | null }>("session_discover_cli_session", {
      cliId: opts.cliId,
      cwd: opts.cwd,
      sessionId: opts.sessionId ?? null,
      excludeIds: opts.excludeIds ?? null,
    }),
  /** After /clear etc.: if a newer unbound session exists, return it. */
  followCliSession: (opts: {
    cliId: string;
    cwd: string;
    currentId: string;
    sessionId?: string;
    excludeIds?: string[];
    /** 0 = single check; omit = poll up to 25s after submit. */
    timeoutMs?: number;
  }) =>
    invoke<{ cliSessionId: string | null }>("session_follow_cli_session", {
      cliId: opts.cliId,
      cwd: opts.cwd,
      currentId: opts.currentId,
      sessionId: opts.sessionId ?? null,
      excludeIds: opts.excludeIds ?? null,
      timeoutMs: opts.timeoutMs ?? null,
    }),
  killSession: (id: string) => invoke<void>("session_kill", { id }),
  write: (id: string, data: string) =>
    invoke<void>("session_write", { id, data }),
  resize: (id: string, cols: number, rows: number) =>
    invoke<void>("session_resize", { id, cols, rows }),
  listCli: () => invoke<{ tools: ToolInfo[] }>("cli_list"),
  catalogStatus: () => invoke<CatalogStatus>("catalog_status"),
  catalogCheckUpdate: () => invoke<CatalogStatus>("catalog_check_update"),
  onCatalogUpdated: (cb: (status: CatalogStatus) => void): (() => void) => {
    ensureCatalogUpdatedListener();
    catalogUpdatedHandlers.add(cb);
    return () => {
      catalogUpdatedHandlers.delete(cb);
    };
  },
  pickFolder: () =>
    invoke<{ canceled: boolean; path?: string }>("dialog_pick_folder"),
  getPrefs: () => invoke<Prefs>("prefs_get"),
  setPrefs: (partial: Record<string, unknown>) =>
    invoke<Prefs>("prefs_set", { partial }),
  focusWindow: () => invoke<void>("window_focus"),
  setUnreadBadge: (count: number) =>
    invoke<void>("badge_set", { count: Number(count) || 0 }),
  sessionArtifacts: (args: {
    cliId: string;
    cwd: string;
    cliSessionId?: string | null;
    sinceSeq?: number | null;
  }) =>
    invoke<ArtifactsResult>("session_artifacts", {
      cliId: args.cliId,
      cwd: args.cwd,
      cliSessionId: args.cliSessionId ?? null,
      sinceSeq: args.sinceSeq ?? null,
    }).catch(() => ({ docs: [], links: [] })),
  sessionArtifactsSeq: (args: {
    cliId: string;
    cwd: string;
    cliSessionId?: string | null;
  }) =>
    invoke<number>("session_artifacts_seq", {
      cliId: args.cliId,
      cwd: args.cwd,
      cliSessionId: args.cliSessionId ?? null,
    }).catch(() => 0),
  openExternal: (target: string) =>
    invoke<void>("open_external", { target }),
  /** Open a directory in Finder (macOS) / Explorer (Windows). */
  openPath: (path: string) => invoke<void>("open_path", { path }),
  readTextFile: (args: { path: string; maxBytes?: number }) =>
    invoke<string>("read_text_file", {
      path: args.path,
      maxBytes: args.maxBytes ?? null,
    }),
  writeTextFile: (args: { path: string; contents: string }) =>
    invoke<void>("write_text_file", {
      path: args.path,
      contents: args.contents,
    }),
  paneWebviewOpen: (args: {
    id: string;
    url: string;
    x: number;
    y: number;
    w: number;
    h: number;
  }) => invoke<void>("pane_webview_open", args),
  paneWebviewSetBounds: (args: {
    id: string;
    x: number;
    y: number;
    w: number;
    h: number;
  }) => invoke<void>("pane_webview_set_bounds", args),
  paneWebviewSetVisible: (args: { id: string; visible: boolean }) =>
    invoke<void>("pane_webview_set_visible", args),
  paneWebviewSetHitTest: (args: { id: string; hitTest: boolean }) =>
    invoke<void>("pane_webview_set_hit_test", { id: args.id, hit_test: args.hitTest }),
  paneWebviewClose: (id: string) =>
    invoke<void>("pane_webview_close", { id }),
  /**
   * Send a frontend diagnostic to the Rust log file. Release builds have no
   * WebView console, so this is the only way a `console.error` reaches a log a
   * user can email back. Fire-and-forget: logging must never throw into UI code.
   */
  log: (level: "error" | "warn" | "info", message: string): void => {
    try {
      void invoke("frontend_log", { level, message }).catch(() => {});
    } catch {
      /* bridge unavailable (e.g. running the UI outside Tauri) */
    }
  },
  /** Current git branch for cwd, or `~` when not a repo / git missing / errors. */
  gitBranch: async (cwd: string) => {
    try {
      const name = await invoke<string>("git_branch", { cwd });
      const text = String(name ?? "").trim();
      return text || "~";
    } catch {
      return "~";
    }
  },
  clipboardRead: () => readText(),
  clipboardWrite: (text: string) => writeText(String(text ?? "")),
  /**
   * No-text clipboard image → path/URL/temp-PNG address to paste into a CLI.
   *
   * `allowHtml` controls whether an `<img src>` from the clipboard HTML counts
   * as an image. Pass `false` for the first probe so a copied web *article*
   * (text + images) still pastes its text; only retry with `true` once the
   * clipboard is known to hold no text.
   */
  clipboardImageRef: (opts?: { allowHtml?: boolean }): Promise<string | null> =>
    invoke<string | null>("clipboard_image_ref", {
      allowHtml: opts?.allowHtml ?? true,
    }),
  /**
   * Native-image-paste CLIs read the clipboard themselves, but Windows
   * screenshot tools often publish only CF_DIB / CF_BITMAP. This normalizes
   * such clipboards to PNG + DIBV5 so the CLI's reader can decode them, and
   * reports whether the clipboard currently holds a readable image.
   */
  clipboardPrepareImagePaste: (): Promise<boolean> =>
    invoke<boolean>("clipboard_prepare_image_paste").catch(() => false),
  clipboardAction: (
    ev: KeyboardEvent,
    hasSelection: boolean,
    opts?: { macCtrlVPastes?: boolean }
  ) =>
    clipboardAction(ev, {
      hasSelection: !!hasSelection,
      isMac,
      macCtrlVPastes: !!opts?.macCtrlVPastes,
    }),
  selectionDeleteAction: (ev: KeyboardEvent, hasSelection: boolean) =>
    selectionDeleteAction(ev, { hasSelection: !!hasSelection }),
  selectionDeletePayload,
  lineClearAction,
  LINE_CLEAR_PAYLOAD,
  undoAction: (ev: KeyboardEvent) => undoAction(ev, { isMac }),
  UNDO_PAYLOAD,
  shouldSuppressForImeComposition,
  chatSubmitKeyAction,
  dataLooksLikeSubmit,
  looksLikeCliClearSubmit,
  pushCliClearBuffer,
  onSessionData: (id: string, cb: (data: string) => void): (() => void) =>
    onSessionEvent(sessionDataHandlers, id, cb, ensureSessionDataListener),
  onSessionExit: (id: string, cb: () => void): (() => void) =>
    onSessionEvent(sessionExitHandlers, id, cb, ensureSessionExitListener),
};
