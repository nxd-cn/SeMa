import { describe, expect, it, vi } from "vitest";
import { canFitInHost, MIN_FIT_COLS, MIN_FIT_ROWS } from "./termFitSafe";
import {
  captureTermScroll,
  restoreTermScroll,
  termOwnsFocus,
} from "./termScroll";

describe("canFitInHost", () => {
  const cell = { w: 10, h: 20 };

  it("rejects a zero or negative cell size", () => {
    expect(canFitInHost(1000, 1000, 0, 20)).toBe(false);
    expect(canFitInHost(1000, 1000, 10, 0)).toBe(false);
    expect(canFitInHost(1000, 1000, -1, 20)).toBe(false);
  });

  it("requires the minimum grid", () => {
    // Exactly the floor is allowed.
    expect(canFitInHost(MIN_FIT_COLS * cell.w, MIN_FIT_ROWS * cell.h, cell.w, cell.h))
      .toBe(true);
    // One cell short in either axis is not.
    expect(
      canFitInHost((MIN_FIT_COLS - 1) * cell.w, MIN_FIT_ROWS * cell.h, cell.w, cell.h)
    ).toBe(false);
    expect(
      canFitInHost(MIN_FIT_COLS * cell.w, (MIN_FIT_ROWS - 1) * cell.h, cell.w, cell.h)
    ).toBe(false);
  });

  it("honours explicit thresholds", () => {
    expect(canFitInHost(100, 100, cell.w, cell.h, { minCols: 5, minRows: 3 }))
      .toBe(true);
    expect(canFitInHost(100, 100, cell.w, cell.h, { minCols: 50 })).toBe(false);
  });

  it("treats missing or non-numeric dimensions as zero", () => {
    expect(
      canFitInHost(NaN as unknown as number, 1000, cell.w, cell.h)
    ).toBe(false);
    expect(
      canFitInHost(1000, undefined as unknown as number, cell.w, cell.h)
    ).toBe(false);
  });
});

describe("captureTermScroll", () => {
  it("marks atBottom when pinned to the viewport bottom", () => {
    expect(captureTermScroll({ viewportY: 10, baseY: 10 })).toEqual({
      viewportY: 10,
      atBottom: true,
    });
    expect(captureTermScroll({ viewportY: 12, baseY: 10 }).atBottom).toBe(true);
  });

  it("marks not-at-bottom when scrolled up", () => {
    expect(captureTermScroll({ viewportY: 3, baseY: 10 })).toEqual({
      viewportY: 3,
      atBottom: false,
    });
  });
});

describe("restoreTermScroll", () => {
  it("pins to the bottom when the snapshot was at the bottom", () => {
    const term = { scrollToBottom: vi.fn(), scrollToLine: vi.fn() };
    restoreTermScroll(term, { viewportY: 10, atBottom: true });
    expect(term.scrollToBottom).toHaveBeenCalledOnce();
    expect(term.scrollToLine).not.toHaveBeenCalled();
  });

  it("restores the exact line when scrolled up", () => {
    const term = { scrollToBottom: vi.fn(), scrollToLine: vi.fn() };
    restoreTermScroll(term, { viewportY: 7, atBottom: false });
    expect(term.scrollToLine).toHaveBeenCalledWith(7);
    expect(term.scrollToBottom).not.toHaveBeenCalled();
  });

  it("never passes a negative line", () => {
    const term = { scrollToBottom: vi.fn(), scrollToLine: vi.fn() };
    restoreTermScroll(term, { viewportY: -5, atBottom: false });
    expect(term.scrollToLine).toHaveBeenCalledWith(0);
  });

  it("swallows a disposed terminal", () => {
    const term = {
      scrollToBottom: () => {
        throw new Error("disposed");
      },
      scrollToLine: () => {
        throw new Error("disposed");
      },
    };
    expect(() =>
      restoreTermScroll(term, { viewportY: 1, atBottom: true })
    ).not.toThrow();
  });
});

describe("termOwnsFocus", () => {
  it("is true only when the textarea is the active element", () => {
    const textarea = {} as Element;
    expect(termOwnsFocus(textarea, textarea)).toBe(true);
  });

  it("is false for another element or a missing textarea", () => {
    expect(termOwnsFocus({} as Element, {} as Element)).toBe(false);
    expect(termOwnsFocus(null, {} as Element)).toBe(false);
    expect(termOwnsFocus({} as Element, null)).toBe(false);
    expect(termOwnsFocus(undefined, null)).toBe(false);
  });
});
