import { describe, expect, it } from "vitest";
import {
  reorderGroupList,
  resolveTabDropFromTarget,
} from "./reorderGroups";

const g = (id: string) => ({ id });
const list = ["a", "b", "c", "d"].map(g);

describe("resolveTabDropFromTarget", () => {
  it("drops onto itself is a no-op", () => {
    expect(resolveTabDropFromTarget("a", "a", 0.5, 40, 0)).toEqual({
      kind: "none",
    });
  });

  it("handles a zero-height tab without dividing by zero", () => {
    expect(resolveTabDropFromTarget("a", "b", 10, 0, 1)).toEqual({
      kind: "none",
    });
  });

  it("top quarter inserts before the target", () => {
    expect(resolveTabDropFromTarget("a", "c", 4, 40, 2)).toEqual({
      kind: "insert",
      insertBeforeIndex: 2,
    });
  });

  it("bottom quarter inserts after the target", () => {
    expect(resolveTabDropFromTarget("a", "c", 36, 40, 2)).toEqual({
      kind: "insert",
      insertBeforeIndex: 3,
    });
  });

  it("middle half merges into the target", () => {
    expect(resolveTabDropFromTarget("a", "c", 20, 40, 2)).toEqual({
      kind: "merge",
      targetId: "c",
    });
  });

  it("treats the exact 25% / 75% boundaries as merge", () => {
    expect(resolveTabDropFromTarget("a", "c", 10, 40, 2).kind).toBe("merge");
    expect(resolveTabDropFromTarget("a", "c", 30, 40, 2).kind).toBe("merge");
  });
});

describe("reorderGroupList", () => {
  it("moves an item forward", () => {
    expect(reorderGroupList(list, "a", 3).map((x) => x.id)).toEqual([
      "b",
      "c",
      "a",
      "d",
    ]);
  });

  it("moves an item backward", () => {
    expect(reorderGroupList(list, "d", 1).map((x) => x.id)).toEqual([
      "a",
      "d",
      "b",
      "c",
    ]);
  });

  it("is a no-op when the item is already in place", () => {
    expect(reorderGroupList(list, "b", 1)).toBe(list);
    expect(reorderGroupList(list, "b", 2)).toBe(list);
  });

  it("returns the same array for an unknown source id", () => {
    expect(reorderGroupList(list, "zzz", 0)).toBe(list);
  });

  it("clamps out-of-range insert indexes", () => {
    expect(reorderGroupList(list, "a", 99).map((x) => x.id)).toEqual([
      "b",
      "c",
      "d",
      "a",
    ]);
    expect(reorderGroupList(list, "d", -5).map((x) => x.id)).toEqual([
      "d",
      "a",
      "b",
      "c",
    ]);
  });

  it("does not mutate the input array", () => {
    const before = list.map((x) => x.id);
    reorderGroupList(list, "a", 3);
    expect(list.map((x) => x.id)).toEqual(before);
  });

  it("moves to the end for insertBeforeIndex === length", () => {
    expect(reorderGroupList(list, "a", 4).map((x) => x.id)).toEqual([
      "b",
      "c",
      "d",
      "a",
    ]);
  });
});
