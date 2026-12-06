import { describe, expect, it } from "vitest";
import {
  looksLikeCliClearSubmit,
  pushCliClearBuffer,
} from "./cliClearCommand";

describe("pushCliClearBuffer", () => {
  it("appends chunks", () => {
    expect(pushCliClearBuffer("ab", "cd")).toBe("abcd");
  });

  it("keeps only the tail once over the limit", () => {
    expect(pushCliClearBuffer("x".repeat(48), "yz")).toBe(
      "x".repeat(46) + "yz"
    );
  });

  it("respects a custom max", () => {
    expect(pushCliClearBuffer("abcdef", "gh", 4)).toBe("efgh");
  });
});

describe("looksLikeCliClearSubmit", () => {
  it.each(["/clear", "/new", "/reset"])("detects %s followed by Enter", (cmd) => {
    expect(looksLikeCliClearSubmit(`${cmd}\r`)).toBe(true);
    expect(looksLikeCliClearSubmit(`${cmd}\n`)).toBe(true);
  });

  it("is case insensitive", () => {
    expect(looksLikeCliClearSubmit("/CLEAR\r")).toBe(true);
  });

  it("requires a line ending, so typing is not a submit", () => {
    expect(looksLikeCliClearSubmit("/clear")).toBe(false);
  });

  it("ignores unrelated input", () => {
    expect(looksLikeCliClearSubmit("hello\r")).toBe(false);
    expect(looksLikeCliClearSubmit("/clearly\r")).toBe(false);
    expect(looksLikeCliClearSubmit("")).toBe(false);
  });
});
