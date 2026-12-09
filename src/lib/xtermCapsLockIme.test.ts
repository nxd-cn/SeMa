import { describe, expect, it } from "vitest";
import { createCompositionCommitDedupe } from "./xtermCapsLockIme";

describe("createCompositionCommitDedupe", () => {
  it("keeps a genuine doubled word intact", () => {
    let t = 0;
    const d = createCompositionCommitDedupe({ now: () => t });
    d.noteCompositionStart();
    d.noteCompositionEnd();
    // 看看 must stay 看看 — never halve a legitimate doubled commit.
    expect(d.filterData("看看")).toBe("看看");
  });

  it("drops a second identical onData (CapsLock double-send)", () => {
    let t = 0;
    const d = createCompositionCommitDedupe({ now: () => t });
    d.noteCompositionStart();
    expect(d.filterData("看")).toBe("看");
    d.noteCompositionEnd();
    expect(d.filterData("看")).toBe(null);
  });

  it("drops a doubled burst of the already-seen commit", () => {
    let t = 0;
    const d = createCompositionCommitDedupe({ now: () => t });
    d.noteCompositionStart();
    expect(d.filterData("看")).toBe("看");
    expect(d.filterData("看看")).toBe(null);
  });

  it("passes a different later commit through", () => {
    let t = 0;
    const d = createCompositionCommitDedupe({ now: () => t });
    d.noteCompositionStart();
    expect(d.filterData("看")).toBe("看");
    expect(d.filterData("试")).toBe("试");
  });

  it("resets first on compositionstart", () => {
    let t = 0;
    const d = createCompositionCommitDedupe({ now: () => t });
    d.noteCompositionStart();
    expect(d.filterData("看")).toBe("看");
    d.noteCompositionStart();
    expect(d.filterData("看")).toBe("看");
  });

  it("stays inactive outside the composition window", () => {
    let t = 0;
    const d = createCompositionCommitDedupe({ now: () => t, windowMs: 100 });
    d.noteCompositionStart();
    d.noteCompositionEnd();
    expect(d.filterData("看")).toBe("看");
    t = 200;
    expect(d.filterData("看")).toBe("看");
  });
});
