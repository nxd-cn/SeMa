import { memo, useCallback, useEffect, useMemo, useState } from "react";
import { tui } from "../api/tui";
import { DEFAULT_SPLIT_RATIO } from "../lib/panePreview";
import { usePaneArtifacts } from "../lib/usePaneArtifacts";
import { usePanePreview } from "../lib/usePanePreview";
import { paneChromeText, toolLabelForCli, useAppStore } from "../store/appStore";
import type { PaneState } from "../store/types";
import PaneArtifacts from "./PaneArtifacts";
import { FolderIcon } from "./PaneArtifactsIcons";
import PaneDocView, { PaneDocHeaderActions } from "./PaneDocView";
import PaneLinkHost from "./PaneLinkHost";
import PaneSplitBody from "./PaneSplitBody";
import TerminalHost, { type TermHandle } from "./TerminalHost";

const BRANCH_FALLBACK = "~";
/** Refresh while visible so external checkouts show up without restart. */
const BRANCH_POLL_MS = 8000;

type Props = {
  pane: PaneState;
  visible: boolean;
  showDetach: boolean;
  /**
   * All handlers take the pane id instead of being pre-bound arrow functions.
   * `App` creates them once with `useCallback`, so `memo` below can actually
   * skip re-rendering panes whose props did not change — an inline
   * `() => onClose(pane.id)` would be a new function on every App render and
   * defeat it.
   */
  onFocus: (paneId: string) => void;
  onClose: (paneId: string) => void;
  onDetach: (paneId: string) => void;
  onContinue: (paneId: string) => void;
  onSubmitChat: (paneId: string) => void;
  /** Non-Enter keystrokes / paste — drop post-turn arm so typing echo does not pulse. */
  onUserComposing?: (paneId: string) => void;
  onCliSessionCleared?: (paneId: string) => void;
  onActivityData: (paneId: string, data: string) => void;
  onRegisterArtifactsIdle?: (
    paneId: string,
    refreshIdle: (() => void) | null
  ) => void;
  onContextMenu: (
    paneId: string,
    clientX: number,
    clientY: number,
    hasSelection: boolean
  ) => void;
  onExit: (paneId: string) => void;
  onTermReady: (paneId: string, handle: TermHandle | null) => void;
  flex: number;
};

function PaneImpl({
  pane,
  visible,
  showDetach,
  onFocus,
  onClose,
  onDetach,
  onContinue,
  onSubmitChat,
  onUserComposing,
  onCliSessionCleared,
  onActivityData,
  onRegisterArtifactsIdle,
  onContextMenu,
  onExit,
  onTermReady,
  flex,
}: Props) {
  const pid = pane.id;

  // Bind `pane.id` once here instead of in `App`, so every handler passed down
  // to `TerminalHost` keeps a stable identity while this pane re-renders for
  // its own reasons (busy dot, artifacts, branch).
  const focus = useCallback(() => onFocus(pid), [onFocus, pid]);
  const closePane = useCallback(() => onClose(pid), [onClose, pid]);
  const detach = useCallback(() => onDetach(pid), [onDetach, pid]);
  const cont = useCallback(() => onContinue(pid), [onContinue, pid]);
  const submitChat = useCallback(() => onSubmitChat(pid), [onSubmitChat, pid]);
  const userComposing = useMemo(
    () => (onUserComposing ? () => onUserComposing(pid) : undefined),
    [onUserComposing, pid]
  );
  const cliCleared = useMemo(
    () => (onCliSessionCleared ? () => onCliSessionCleared(pid) : undefined),
    [onCliSessionCleared, pid]
  );
  const activityData = useCallback(
    (data: string) => onActivityData(pid, data),
    [onActivityData, pid]
  );
  const ctxMenu = useCallback(
    (x: number, y: number, hasSel: boolean) =>
      onContextMenu(pid, x, y, hasSel),
    [onContextMenu, pid]
  );
  const exited = useCallback(() => onExit(pid), [onExit, pid]);
  const termReady = useCallback(
    (handle: TermHandle | null) => onTermReady(pid, handle),
    [onTermReady, pid]
  );
  const tools = useAppStore((s) => s.tools);
  const toolLabel = toolLabelForCli(pane.cliId, tools);
  const chromeText = paneChromeText(pane.cliId, pane.cwd, tools);
  const capabilities = tools.find((tool) => tool.id === pane.cliId)?.capabilities;
  const canResume = capabilities
    ? capabilities.resume
    : pane.cliId !== "terminal";
  const artifactsEnabled = capabilities
    ? capabilities.artifacts
    : pane.cliId !== "terminal";
  // CLIs that bind their own paste-image key and read the clipboard directly.
  // Terminal cannot (a shell has no clipboard access), so it keeps receiving a
  // synthesized path from the app.
  const nativeImagePaste = capabilities
    ? capabilities.nativeImagePaste === true
    : false;
  // macOS CLIs that bind `ctrl+v` (Pi) — let both keys paste. Terminals keep
  // Ctrl+V as `^V` literal-next.
  const macCtrlVPaste = capabilities
    ? capabilities.macCtrlVPaste === true
    : false;

  // ↻ while resume offer is pending (canResume or layout-bound id); hide after dismiss.
  const showContinue =
    !pane.continueDismissed && canResume && (!!pane.resumeOfferPending || !!pane.canResume);

  const [branch, setBranch] = useState(BRANCH_FALLBACK);
  const artifacts = usePaneArtifacts(pane, visible);
  const {
    preview,
    openArtifactDoc,
    openLink,
    close,
    setRatio,
    setMode,
    setText,
    saveDoc,
    setVisible,
    markLinkLoadError,
  } = usePanePreview(pane.id, visible);

  useEffect(() => {
    setVisible(visible);
  }, [visible, setVisible]);

  useEffect(() => {
    onRegisterArtifactsIdle?.(pane.id, artifacts.refreshIdle);
    return () => onRegisterArtifactsIdle?.(pane.id, null);
  }, [onRegisterArtifactsIdle, pane.id, artifacts.refreshIdle]);

  useEffect(() => {
    let cancelled = false;
    const load = () => {
      void tui
        .gitBranch(pane.cwd)
        .then((name) => {
          if (!cancelled) {
            setBranch(String(name || BRANCH_FALLBACK));
          }
        })
        .catch(() => {
          // No git / invoke failure / backend error — never surface to UI.
          if (!cancelled) {
            setBranch(BRANCH_FALLBACK);
          }
        });
    };
    load();
    if (!visible) {
      return () => {
        cancelled = true;
      };
    }
    const timer = window.setInterval(load, BRANCH_POLL_MS);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [pane.cwd, visible]);

  return (
    <div
      className={`term-pane${visible ? " visible" : ""}`}
      style={{ flex: `${flex} 1 0` }}
      onMouseDown={() => focus()}
    >
      <div className="pane-chrome">
        <span className="pane-cwd" title={chromeText}>
          {toolLabel}{" "}
          <span className="pane-sep" aria-hidden="true">
            ·
          </span>{" "}
          {pane.cwd}
        </span>
        <div className="pane-actions">
          {showContinue ? (
            <button
              type="button"
              className="pane-continue"
              title="继续上次会话"
              onClick={(e) => {
                e.stopPropagation();
                cont();
              }}
            >
              ↻
            </button>
          ) : null}
          {showDetach ? (
            <button
              type="button"
              className="pane-detach"
              title="独立为新会话"
              onClick={(e) => {
                e.stopPropagation();
                detach();
              }}
            >
              ⤢
            </button>
          ) : null}
          <PaneArtifacts
            cliSessionId={artifactsEnabled ? pane.cliSessionId : null}
            docs={artifacts.docs}
            links={artifacts.links}
            loading={artifacts.loading}
            openMenu={artifacts.openMenu}
            onToggleMenu={artifacts.onToggleMenu}
            onOpenDoc={(path) => openArtifactDoc(path)}
            onOpenLink={(url) => openLink(url)}
          />
          <button
            type="button"
            className="pane-open-cwd"
            title="打开当前目录"
            aria-label="打开当前目录"
            onMouseDown={(e) => {
              e.preventDefault();
              e.stopPropagation();
            }}
            onClick={(e) => {
              e.stopPropagation();
              void tui.openPath(pane.cwd).catch(() => {
                /* missing dir / invoke failure — no toast */
              });
            }}
          >
            <FolderIcon />
          </button>
          <button
            type="button"
            className="pane-close"
            title="关闭此栏"
            onMouseDown={(e) => {
              e.preventDefault();
              e.stopPropagation();
            }}
            onClick={(e) => {
              e.stopPropagation();
              closePane();
            }}
          >
            ×
          </button>
        </div>
      </div>
      <div className="pane-body" onMouseDown={() => focus()}>
        <PaneSplitBody
          preview={preview}
          splitRatio={preview?.splitRatio ?? DEFAULT_SPLIT_RATIO}
          onSplitRatio={setRatio}
          onClosePreview={() => close()}
          headerActions={
            preview?.kind === "doc" ? (
              <PaneDocHeaderActions
                path={preview.path}
                mode={preview.mode}
                dirty={preview.dirty}
                onMode={setMode}
              />
            ) : null
          }
          content={
            preview?.kind === "doc" ? (
              <div className="pane-doc-host">
                {preview.error ? (
                  <div className="pane-doc-error" role="alert">
                    {preview.error}
                  </div>
                ) : null}
                <PaneDocView
                  path={preview.path}
                  mode={preview.mode}
                  text={preview.text}
                  dirty={preview.dirty}
                  onMode={setMode}
                  onText={setText}
                  onSave={() => void saveDoc()}
                  onClose={() => close()}
                />
              </div>
            ) : preview?.kind === "link" ? (
              <PaneLinkHost
                paneId={pane.id}
                url={preview.url}
                visible={visible}
                chromeOverlayOpen={artifacts.openMenu != null}
                loadError={preview.loadError}
                onLoadError={markLinkLoadError}
              />
            ) : null
          }
          terminal={
            <TerminalHost
              sessionId={pane.id}
              cliId={pane.cliId}
              nativeImagePaste={nativeImagePaste}
              macCtrlVPaste={macCtrlVPaste}
              visible={visible}
              onSubmitChat={submitChat}
              onUserComposing={userComposing}
              onCliSessionCleared={cliCleared}
              onActivityData={activityData}
              onContextMenu={ctxMenu}
              onExit={exited}
              onTermReady={termReady}
            />
          }
        />
      </div>
      <div
        className="pane-branch"
        title={
          branch === BRANCH_FALLBACK
            ? "非 git 仓库或无法读取分支"
            : `当前分支：${branch}`
        }
      >
        {branch !== BRANCH_FALLBACK ? (
          <svg
            className="pane-branch-icon"
            viewBox="0 0 16 16"
            width="12"
            height="12"
            aria-hidden="true"
            focusable="false"
          >
            <circle cx="4" cy="3" r="1.75" fill="currentColor" />
            <circle cx="4" cy="13" r="1.75" fill="currentColor" />
            <circle cx="12" cy="8" r="1.75" fill="currentColor" />
            <path
              d="M4 4.75v6.5M4 8h5.5a2.5 2.5 0 0 0 2.5-2.5V5.5"
              fill="none"
              stroke="currentColor"
              strokeWidth="1.4"
              strokeLinecap="round"
              strokeLinejoin="round"
            />
          </svg>
        ) : null}
        <span className="pane-branch-name">{branch}</span>
      </div>
    </div>
  );
}

/**
 * Memoised so a store write that does not touch this pane (another pane's
 * activity, a toast, the window focus flag) does not re-render its subtree.
 * `pane` is a stable object reference from the store and all handlers are
 * stable callbacks, so the default shallow compare is enough.
 */
const Pane = memo(PaneImpl);
Pane.displayName = "Pane";

export default Pane;
