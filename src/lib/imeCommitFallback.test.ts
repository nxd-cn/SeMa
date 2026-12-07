import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  attachImeCommitFallback,
  createImeSendLog,
  imeCommitCandidate,
} from "./imeCommitFallback";

type FakeTextarea = HTMLTextAreaElement & {
  dispatch(type: string, ev: Event): void;
};

function createFakeTextarea(): FakeTextarea {
  const listeners = new Map<string, Set<EventListener>>();
  const textarea = {
    addEventListener(type: string, fn: EventListener) {
      if (!listeners.has(type)) listeners.set(type, new Set());
      listeners.get(type)!.add(fn);
    },
    removeEventListener(type: string, fn: EventListener) {
      listeners.get(type)?.delete(fn);
    },
    dispatch(type: string, ev: Event) {
      listeners.get(type)?.forEach((fn) => (fn as EventListener).call(this, ev));
    },
  };
  return textarea as unknown as FakeTextarea;
}

function inputEvent(data: string, inputType = "insertText"): InputEvent {
  return { isComposing: false, inputType, data } as unknown as InputEvent;
}

describe("imeCommitCandidate", () => {
  it("accepts non-ASCII insertText commits", () => {
    expect(imeCommitCandidate(inputEvent("，"))).toBe("，");
    expect(imeCommitCandidate(inputEvent("你好"))).toBe("你好");
  });

  it("rejects composing preedit", () => {
    const ev = inputEvent("，");
    (ev as { isComposing: boolean }).isComposing = true;
    expect(imeCommitCandidate(ev)).toBe(null);
  });

  it("rejects plain ASCII and other input types", () => {
    expect(imeCommitCandidate(inputEvent("a"))).toBe(null);
    expect(imeCommitCandidate(inputEvent("，", "insertCompositionText"))).toBe(
      null
    );
    expect(imeCommitCandidate(inputEvent(""))).toBe(null);
  });
});

describe("attachImeCommitFallback", () => {
  let clock = 0;
  const now = () => clock;

  beforeEach(() => {
    clock = 0;
    vi.useFakeTimers();
    vi.stubGlobal("window", globalThis);
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  function advance(ms: number) {
    clock += ms;
    vi.advanceTimersByTime(ms);
  }

  it("recovers a commit xterm never sent (the dropped-char case)", () => {
    const textarea = createFakeTextarea();
    const sendLog = createImeSendLog(64, now);
    const send = vi.fn();

    attachImeCommitFallback({ textarea, sendLog, send, now });

    textarea.dispatch("input", inputEvent("，"));
    advance(60);

    expect(send).toHaveBeenCalledTimes(1);
    expect(send).toHaveBeenCalledWith("，");
  });

  it("does not recover when xterm's async diff already sent the text", () => {
    const textarea = createFakeTextarea();
    const sendLog = createImeSendLog(64, now);
    const send = vi.fn();

    attachImeCommitFallback({ textarea, sendLog, send, now });

    textarea.dispatch("input", inputEvent("，"));
    // xterm's `_handleAnyTextareaChanges` setTimeout(0) lands ~1ms later.
    clock += 1;
    sendLog.noteSent("，");
    advance(60);

    expect(send).not.toHaveBeenCalled();
  });

  it("drops the trailing duplicate after xterm sent synchronously", () => {
    const textarea = createFakeTextarea();
    const sendLog = createImeSendLog(64, now);
    const send = vi.fn();

    const ime = attachImeCommitFallback({
      textarea,
      sendLog,
      send,
      now,
      enableDuplicateDrop: true,
    });

    // xterm's `_inputEvent` synchronously sent the char just before our
    // listener runs (both fire for the same textarea `input` event).
    sendLog.noteSent("，");
    textarea.dispatch("input", inputEvent("，"));

    // xterm's `_handleAnyTextareaChanges` diff then sends the same text again.
    clock += 1;
    sendLog.noteSent("，");
    expect(ime.shouldDropDuplicate("，")).toBe(true);

    advance(60);
    expect(send).not.toHaveBeenCalled();
  });

  it("keeps the Windows path untouched when duplicate drop is disabled", () => {
    const textarea = createFakeTextarea();
    const sendLog = createImeSendLog(64, now);
    const send = vi.fn();

    const ime = attachImeCommitFallback({
      textarea,
      sendLog,
      send,
      now,
      enableDuplicateDrop: false,
    });

    sendLog.noteSent("，");
    textarea.dispatch("input", inputEvent("，"));

    // Same synchronous-send + diff sequence: no duplicate is armed, so the
    // trailing copy is forwarded (and the drop helper stays a no-op).
    clock += 1;
    sendLog.noteSent("，");
    expect(ime.shouldDropDuplicate("，")).toBe(false);
  });

  it("does not drop a genuinely different later commit", () => {
    const textarea = createFakeTextarea();
    const sendLog = createImeSendLog(64, now);
    const send = vi.fn();

    const ime = attachImeCommitFallback({ textarea, sendLog, send, now });

    sendLog.noteSent("，");
    textarea.dispatch("input", inputEvent("，"));

    // A different char is never treated as the pending duplicate.
    clock += 1;
    expect(ime.shouldDropDuplicate("。")).toBe(false);
  });
});
