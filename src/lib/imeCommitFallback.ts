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
 * it once ourselves. Dedupe is based on an exact send sequence number: xterm's
 * synchronous sends are recorded before our listener runs, and its async
 * compositionend send lands within the delay window.
 *
 * CLI-agnostic and platform-neutral (Windows + macOS).
 */

type SentEntry = { seq: number; data: string };

export function createImeSendLog(max = 64) {
  let seq = 0;
  const log: SentEntry[] = [];

  return {
    /** Record one onData payload that xterm handed to the PTY. */
    noteSent(data: string) {
      log.push({ seq: ++seq, data });
      if (log.length > max) log.shift();
    },
    /** Sequence value captured after xterm's own input listener ran. */
    seqNow(): number {
      return seq;
    },
    /** Did xterm send anything containing `text` after the input event? */
    deliveredSince(seqAtInput: number, text: string): boolean {
      return log.some((e) => e.seq > seqAtInput && e.data.includes(text));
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
  onRecovered?: (text: string) => void;
}): { detach: () => void } {
  const { textarea, sendLog, send } = opts;
  const delayMs = opts.delayMs ?? 60;
  if (!textarea) return { detach() {} };

  const onInput = (ev: Event) => {
    const input = ev as InputEvent;
    const text = imeCommitCandidate(input);
    if (!text) return;
    // Our listener is registered after xterm's on the same textarea, so this
    // already includes any synchronous send xterm did for this event.
    const seqAtInput = sendLog.seqNow();
    window.setTimeout(() => {
      if (sendLog.deliveredSince(seqAtInput, text)) return;
      opts.onRecovered?.(text);
      send(text);
    }, delayMs);
  };

  textarea.addEventListener("input", onInput);
  return {
    detach() {
      textarea.removeEventListener("input", onInput);
    },
  };
}
