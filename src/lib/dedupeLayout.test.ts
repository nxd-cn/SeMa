import { describe, expect, it } from "vitest";
import {
  dedupeLayoutGroups,
  layoutGroupSignature,
  type LayoutGroupSpec,
} from "./dedupeLayout";

const group = (
  cwd: string,
  cliId = "cursor",
  extra: Partial<LayoutGroupSpec> = {}
): LayoutGroupSpec => ({
  panes: [{ cwd, cliId }],
  focus: 0,
  ...extra,
});

describe("dedupeLayoutGroups", () => {
  it("keeps a single group when nothing is duplicated", () => {
    const r = dedupeLayoutGroups([group("/a"), group("/b")]);
    expect(r.groups).toHaveLength(2);
    expect(r.duplicates).toBe(0);
    expect(r.indexMap.get(0)).toBe(0);
    expect(r.indexMap.get(1)).toBe(1);
  });

  it("collapses the launch-doubling pattern (9 unique stored 4x)", () => {
    const unique = Array.from({ length: 9 }, (_, i) => group(`/p/${i}`));
    const doubled = [...unique, ...unique, ...unique, ...unique];
    const r = dedupeLayoutGroups(doubled);
    expect(r.groups).toHaveLength(9);
    expect(r.duplicates).toBe(27);
  });

  it("keeps the last copy of each signature", () => {
    const first = group("/a", "cursor", { customTitle: undefined });
    const second = group("/a", "cursor");
    const r = dedupeLayoutGroups([first, second]);
    expect(r.groups).toHaveLength(1);
    expect(r.groups[0]).toBe(second);
  });

  it("remaps activeGroupIndex to the surviving group", () => {
    const a = group("/a");
    const b = group("/b");
    // a, b, a, b  →  survivors are index 2 (a) and 3 (b)
    const r = dedupeLayoutGroups([a, b, a, b]);
    expect(r.indexMap.get(0)).toBeUndefined();
    expect(r.indexMap.get(2)).toBe(0);
    expect(r.indexMap.get(3)).toBe(1);
  });

  it("treats a trailing slash and Windows separators as the same cwd", () => {
    expect(layoutGroupSignature(group("/p/a/"))).toBe(
      layoutGroupSignature(group("/p/a"))
    );
    expect(layoutGroupSignature(group("C:\\x\\y"))).toBe(
      layoutGroupSignature(group("C:/x/y"))
    );
  });

  it("ignores cliSessionId, which changes on every launch", () => {
    const oldSession: LayoutGroupSpec = {
      panes: [{ cwd: "/p/a", cliId: "cursor", cliSessionId: "old-id" }],
    };
    const newSession: LayoutGroupSpec = {
      panes: [{ cwd: "/p/a", cliId: "cursor", cliSessionId: "brand-new-id" }],
    };
    expect(layoutGroupSignature(oldSession)).toBe(
      layoutGroupSignature(newSession)
    );
    expect(dedupeLayoutGroups([oldSession, newSession]).groups).toHaveLength(1);
  });

  it("separates multi-pane groups from single-pane groups on the same cwd", () => {
    const single = group("/a", "cursor");
    const split: LayoutGroupSpec = {
      panes: [
        { cwd: "/a", cliId: "cursor" },
        { cwd: "/a", cliId: "claude" },
      ],
    };
    expect(dedupeLayoutGroups([single, split]).groups).toHaveLength(2);
  });

  it("separates groups that differ only by custom title", () => {
    const plain = group("/a", "cursor");
    const titled = group("/a", "cursor", { customTitle: "mine" });
    expect(dedupeLayoutGroups([plain, titled]).groups).toHaveLength(2);
  });

  it("drops empty and malformed groups", () => {
    const r = dedupeLayoutGroups([
      { panes: [] },
      group("/a"),
      { panes: undefined as never },
    ]);
    expect(r.groups).toHaveLength(1);
  });

  it("returns an empty result for an empty input", () => {
    const r = dedupeLayoutGroups([]);
    expect(r.groups).toEqual([]);
    expect(r.duplicates).toBe(0);
  });
});
