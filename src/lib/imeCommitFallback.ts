/**
 * Safety net for IME commits that xterm 5.5 drops.
 *
 * Full-width punctuation (，。？！ 等) is usually committed by the IME without a
 * normal composition sequence: keydown reports keyCode 229, the browser then
 * fires an `input` event with `inputType: "insertText"`, but xterm's
 * `_inputEvent` ignores it when `_keyDownSeen` is true, and its
 * `_handleAnyTextareaChanges` timeout can run before the IME updates the
 * textarea value. The text is only flushed on the next keystroke — the user
 * has to press twice.
 *
 * Strategy: watch the textarea's committed (non-composing, non-ASCII) input
 * events. After a short delay, if xterm did not send that text to the PTY, send
 * it once ourselves. Dedupe is timestamp-based (see `createImeSendLog`):
 * xterm's synchronous send is recorded before our listener runs, and its async
 * setTimeout(0) diff lands within the delay window.
 *
 * The reverse failure is also handled: on WKWebView a directly-committed
 * punctuation char can be sent twice by xterm (synchronous `_inputEvent` plus
 * the `_handleAnyTextareaChanges` diff). `shouldDropDuplicate` drops the
 * trailing copy so the char is delivered once, not twice.
 *
 * CLI-agnostic and platform-neutral (Windows + macOS).
 */

type SentEntry = { data: string; at: number };

export function createImeSendLog(
  max = 64,
  now: () => number = () => performance.now()
) {
  const log: SentEntry[] = [];

  return {
    /** Record one onData payload that xterm handed to the PTY. */
    noteSent(data: string) {
      log.push({ data, at: now() });
      if (log.length > max) log.shift();
    },
    /** Did xterm send anything containing `text` at or after `since`? */
    sentSince(since: number, text: string): boolean {
      return log.some((e) => e.at >= since && e.data.includes(text));
    },
  };
}

/**
 * Returns the committed text to guard, or null when this input event is not a
 * candidate: composing preedit, non-insert events, and plain ASCII (handled by
 * xterm's keydown/keypress path).
 */
export function imeCommitCandidate(ev: InputEvent): string | null {
  if (ev.isComposing) return null;
  // Chromium commits IME text as insertText; WebKit uses insertText as well,
  // but accept insertFromComposition for engines that tag the commit.
  if (ev.inputType !== "insertText" && ev.inputType !== "insertFromComposition") {
    return null;
  }
  const text = ev.data;
  if (!text) return null;
  // ASCII arrives through the keyboard path; only guard IME text.
  if (!/[^\x00-\x7f]/.test(text)) return null;
  return text;
}

export function attachImeCommitFallback(opts: {
  textarea: HTMLTextAreaElement | null | undefined;
  sendLog: ReturnType<typeof createImeSendLog>;
  send: (text: string) => void;
  delayMs?: number;
  /**
   * Whether to drop the trailing duplicate after xterm sent a commit
   * synchronously. The duplicate is a WKWebView (macOS) artifact; callers on
   * other platforms pass `false` so their existing path is untouched.
   */
  enableDuplicateDrop?: boolean;
  /** How long a detected duplicate is dropped for (ms). */
  duplicateWindowMs?: number;
  /** Window for recognizing xterm's synchronous send before our listener. */
  syncWindowMs?: number;
  now?: () => number;
  onRecovered?: (text: string) => void;
}): { detach: () => void; shouldDropDuplicate: (data: string) => boolean } {
  const { textarea, sendLog, send } = opts;
  const now = opts.now ?? (() => performance.now());
  const delayMs = opts.delayMs ?? 60;
  const duplicateWindowMs = opts.duplicateWindowMs ?? 150;
  // xterm's `_inputEvent` runs before our listener (both on the same textarea,
  // registered later), so a synchronous send is at most a fraction of a ms old.
  // A 20ms window is far below any human repeat rate but absorbs scheduling jitter.
  const syncWindowMs = opts.syncWindowMs ?? 20;

  let pendingDuplicate: { text: string; until: number } | null = null;

  const shouldDropDuplicate = (data: string): boolean => {
    if (!pendingDuplicate) return false;
    if (data !== pendingDuplicate.text) return false;
    if (now() > pendingDuplicate.until) {
      pendingDuplicate = null;
      return false;
    }
    pendingDuplicate = null;
    return true;
  };

  if (!textarea) return { detach() {}, shouldDropDuplicate };

  const onInput = (ev: Event) => {
    const input = ev as InputEvent;
    const text = imeCommitCandidate(input);
    if (!text) return;
    const atInput = now();
    // On WKWebView a directly-committed punctuation char can reach xterm's
    // `_inputEvent` synchronously (keyup lands before `input`, so `_keyDownSeen`
    // is already false), and xterm's `_handleAnyTextareaChanges` diff then sends
    // the same text again on a setTimeout(0) → the char appears twice. When we
    // observe that xterm already sent it synchronously, drop the trailing dup.
    if (
      opts.enableDuplicateDrop !== false &&
      sendLog.sentSince(atInput - syncWindowMs, text)
    ) {
      pendingDuplicate = { text, until: atInput + duplicateWindowMs };
      return;
    }
    // xterm did not send it yet (the dropped-commit case): give its async
    // setTimeout(0) diff a chance, then recover the text once if it never did.
    window.setTimeout(() => {
      if (sendLog.sentSince(atInput, text)) return;
      opts.onRecovered?.(text);
      send(text);
    }, delayMs);
  };

  textarea.addEventListener("input", onInput);
  return {
    shouldDropDuplicate,
    detach() {
      textarea.removeEventListener("input", onInput);
      pendingDuplicate = null;
    },
  };
}
