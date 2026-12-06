import { describe, expect, it } from "vitest";
import {
  newSessionKeyAction,
  newSessionShortcutLabel,
} from "./newSessionKeys";
import {
  sidebarToggleKeyAction,
  sidebarToggleShortcutLabel,
} from "./sidebarToggleKeys";

const key = (k: string, mods: Record<string, boolean> = {}) => ({
  type: "keydown",
  key: k,
  ...mods,
});

describe("newSessionKeyAction", () => {
  it("macOS: Cmd+Shift+N", () => {
    expect(
      newSessionKeyAction(key("N", { metaKey: true, shiftKey: true }), {
        isMac: true,
      })
    ).toBe("newSession");
  });

  it("macOS: Ctrl alone does not trigger", () => {
    expect(
      newSessionKeyAction(key("N", { ctrlKey: true, shiftKey: true }), {
        isMac: true,
      })
    ).toBe(null);
  });

  it("Windows: Ctrl+Shift+N", () => {
    expect(
      newSessionKeyAction(key("N", { ctrlKey: true, shiftKey: true }), {
        isMac: false,
      })
    ).toBe("newSession");
  });

  it("Windows: Meta does not trigger", () => {
    expect(
      newSessionKeyAction(key("N", { metaKey: true, shiftKey: true }), {
        isMac: false,
      })
    ).toBe(null);
  });

  it("bare Ctrl+N is never captured (PTY readline next-history)", () => {
    for (const isMac of [true, false]) {
      expect(
        newSessionKeyAction(key("n", { ctrlKey: true }), { isMac })
      ).toBe(null);
      expect(
        newSessionKeyAction(key("n", { metaKey: true }), { isMac })
      ).toBe(null);
    }
  });

  it("requires Shift", () => {
    expect(
      newSessionKeyAction(key("n", { metaKey: true }), { isMac: true })
    ).toBe(null);
    expect(
      newSessionKeyAction(key("n", { ctrlKey: true }), { isMac: false })
    ).toBe(null);
  });

  it("rejects Alt combinations", () => {
    expect(
      newSessionKeyAction(
        key("N", { metaKey: true, shiftKey: true, altKey: true }),
        { isMac: true }
      )
    ).toBe(null);
  });

  it("matches via ev.code when key is layout-dependent", () => {
    expect(
      newSessionKeyAction(
        { type: "keydown", code: "KeyN", metaKey: true, shiftKey: true },
        { isMac: true }
      )
    ).toBe("newSession");
  });

  it("ignores keyup and unrelated keys", () => {
    expect(
      newSessionKeyAction(
        { type: "keyup", key: "N", metaKey: true, shiftKey: true },
        { isMac: true }
      )
    ).toBe(null);
    expect(
      newSessionKeyAction(key("m", { metaKey: true, shiftKey: true }), {
        isMac: true,
      })
    ).toBe(null);
  });

  it("labels match the platform (AGENTS.md)", () => {
    expect(newSessionShortcutLabel(true)).toBe("⌘⇧N");
    expect(newSessionShortcutLabel(false)).toBe("Ctrl+Shift+N");
  });
});

describe("sidebarToggleKeyAction", () => {
  it("macOS: Cmd+Shift+B", () => {
    expect(
      sidebarToggleKeyAction(key("B", { metaKey: true, shiftKey: true }), {
        isMac: true,
      })
    ).toBe("toggleSidebar");
  });

  it("Windows: Ctrl+Shift+B", () => {
    expect(
      sidebarToggleKeyAction(key("B", { ctrlKey: true, shiftKey: true }), {
        isMac: false,
      })
    ).toBe("toggleSidebar");
  });

  it("bare Ctrl+B is never captured (PTY readline backward-char)", () => {
    for (const isMac of [true, false]) {
      expect(
        sidebarToggleKeyAction(key("b", { ctrlKey: true }), { isMac })
      ).toBe(null);
    }
  });

  it("cross-platform modifiers do not leak", () => {
    expect(
      sidebarToggleKeyAction(key("B", { ctrlKey: true, shiftKey: true }), {
        isMac: true,
      })
    ).toBe(null);
    expect(
      sidebarToggleKeyAction(key("B", { metaKey: true, shiftKey: true }), {
        isMac: false,
      })
    ).toBe(null);
  });

  it("rejects Alt and keyup", () => {
    expect(
      sidebarToggleKeyAction(
        key("B", { metaKey: true, shiftKey: true, altKey: true }),
        { isMac: true }
      )
    ).toBe(null);
    expect(
      sidebarToggleKeyAction(
        { type: "keyup", key: "B", metaKey: true, shiftKey: true },
        { isMac: true }
      )
    ).toBe(null);
  });

  it("labels match the platform (AGENTS.md)", () => {
    expect(sidebarToggleShortcutLabel(true)).toBe("⌘⇧B");
    expect(sidebarToggleShortcutLabel(false)).toBe("Ctrl+Shift+B");
  });
});
