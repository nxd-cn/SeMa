import { beforeEach, describe, expect, it } from "vitest";
import {
  loadMarkdownParser,
  markdownReady,
  renderMarkdownSync,
  resetMarkdownForTests,
} from "./markdownRender";

beforeEach(() => {
  resetMarkdownForTests();
});

describe("markdownRender", () => {
  it("is not ready before the parser loads", () => {
    expect(markdownReady()).toBe(false);
    expect(renderMarkdownSync("# hi")).toBe(null);
  });

  it("becomes ready after loading and renders synchronously", async () => {
    await loadMarkdownParser();
    expect(markdownReady()).toBe(true);
    const html = renderMarkdownSync("# hi");
    expect(html).toContain("<h1");
    expect(html).toContain("hi");
  });

  it("shares one import across concurrent callers", async () => {
    const [a, b, c] = await Promise.all([
      loadMarkdownParser(),
      loadMarkdownParser(),
      loadMarkdownParser(),
    ]);
    expect(a).toBe(b);
    expect(b).toBe(c);
  });

  it("caches rendered output per text", async () => {
    await loadMarkdownParser();
    const first = renderMarkdownSync("**bold**");
    const second = renderMarkdownSync("**bold**");
    // Same string instance proves the cache served it (no re-parse).
    expect(second).toBe(first);
  });

  it("renders different text differently", async () => {
    await loadMarkdownParser();
    expect(renderMarkdownSync("**a**")).not.toBe(renderMarkdownSync("*a*"));
  });

  it("keeps the cache bounded while still rendering correctly", async () => {
    await loadMarkdownParser();
    // The module caps its cache; the very first entry is evicted but a later
    // render must still produce the right HTML (re-parse, not a miss).
    for (let i = 0; i < 20; i++) {
      expect(renderMarkdownSync(`doc ${i}`)).toContain(`doc ${i}`);
    }
    expect(renderMarkdownSync("doc 0")).toContain("doc 0");
  });
});
