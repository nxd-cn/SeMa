import { describe, expect, it } from "vitest";
import {
  clipboardAction,
  LINE_CLEAR_PAYLOAD,
  lineClearAction,
  selectionDeleteAction,
  selectionDeletePayload,
  UNDO_PAYLOAD,
  undoAction,
} from "./clipboardKeys";

type Mods = {
  ctrlKey?: boolean;
  metaKey?: boolean;
  altKey?: boolean;
  shiftKey?: boolean;
};

const key = (k: string, mods: Mods = {}) => ({
  type: "keydown",
  key: k,
  ...mods,
});

describe("clipboardAction — macOS (Cmd, per AGENTS.md)", () => {
  it("copies with Cmd+C when there is a selection", () => {
    expect(clipboardAction(key("c", { metaKey: true }), {
      hasSelection: true,
      isMac: true,
    })).toBe("copy");
  });

  it("does not copy with Cmd+C and no selection", () => {
    expect(clipboardAction(key("c", { metaKey: true }), {
      hasSelection: false,
      isMac: true,
    })).toBe(null);
  });

  it("always pastes with Cmd+V", () => {
    expect(clipboardAction(key("v", { metaKey: true }), {
      hasSelection: true,
      isMac: true,
    })).toBe("paste");
    expect(clipboardAction(key("v", { metaKey: true }), {
      hasSelection: false,
      isMac: true,
    })).toBe("paste");
  });

  it("ignores Ctrl on macOS", () => {
    expect(clipboardAction(key("c", { ctrlKey: true }), {
      hasSelection: true,
      isMac: true,
    })).toBe(null);
  });
});

describe("clipboardAction — Windows (Ctrl, per AGENTS.md)", () => {
  it("copies with Ctrl+C only when there is a selection", () => {
    expect(clipboardAction(key("c", { ctrlKey: true }), {
      hasSelection: true,
      isMac: false,
    })).toBe("copy");
    // No selection → let the PTY see Ctrl+C as SIGINT.
    expect(clipboardAction(key("c", { ctrlKey: true }), {
      hasSelection: false,
      isMac: false,
    })).toBe(null);
  });

  it("copies with Ctrl+Shift+C regardless of selection", () => {
    expect(clipboardAction(key("C", { ctrlKey: true, shiftKey: true }), {
      hasSelection: false,
      isMac: false,
    })).toBe("copy");
  });

  it("always pastes with Ctrl+V", () => {
    expect(clipboardAction(key("v", { ctrlKey: true }), {
      hasSelection: false,
      isMac: false,
    })).toBe("paste");
  });

  it("ignores Meta on Windows", () => {
    expect(clipboardAction(key("v", { metaKey: true }), {
      hasSelection: false,
      isMac: false,
    })).toBe(null);
  });
});

describe("clipboardAction — shared", () => {
  it("ignores everything that is not keydown", () => {
    expect(
      clipboardAction(
        { type: "keyup", key: "v", metaKey: true },
        { hasSelection: false, isMac: true }
      )
    ).toBe(null);
  });
});

describe("selectionDeleteAction", () => {
  it("deletes a selection with plain Backspace / Delete", () => {
    for (const k of ["Backspace", "Delete"]) {
      expect(
        selectionDeleteAction(key(k), { hasSelection: true })
      ).toBe("deleteSelection");
    }
  });

  it("requires a selection", () => {
    expect(selectionDeleteAction(key("Backspace"), { hasSelection: false }))
      .toBe(null);
  });

  it("stays out of the way when a modifier is held", () => {
    const modsList: Mods[] = [
      { ctrlKey: true },
      { metaKey: true },
      { altKey: true },
    ];
    for (const mods of modsList) {
      expect(
        selectionDeleteAction(key("Backspace", mods), { hasSelection: true })
      ).toBe(null);
    }
  });
});

describe("selectionDeletePayload", () => {
  it("emits one DEL per character", () => {
    expect(selectionDeletePayload("abc")).toBe("\x7f\x7f\x7f");
  });

  it("counts code points, not UTF-16 units", () => {
    // "中文" is 2 code points but 2 UTF-16 units; an emoji is 2 units, 1 point.
    expect(selectionDeletePayload("中文")).toBe("\x7f\x7f");
    expect(selectionDeletePayload("🙂")).toBe("\x7f");
  });

  it("returns empty for empty input", () => {
    expect(selectionDeletePayload("")).toBe("");
    expect(selectionDeletePayload(undefined as unknown as string)).toBe("");
  });
});

describe("lineClearAction", () => {
  it("is Ctrl+U alone", () => {
    expect(lineClearAction(key("u", { ctrlKey: true }))).toBe("clearLine");
  });

  it("rejects Shift / Alt / Meta combinations", () => {
    expect(lineClearAction(key("u", { ctrlKey: true, shiftKey: true })))
      .toBe(null);
    expect(lineClearAction(key("u", { ctrlKey: true, altKey: true }))).toBe(null);
    expect(lineClearAction(key("u", { metaKey: true }))).toBe(null);
  });

  it("payload is Ctrl+U", () => {
    expect(LINE_CLEAR_PAYLOAD).toBe("\x15");
  });
});

describe("undoAction", () => {
  it("maps Ctrl+Z to \\x1f on Windows only", () => {
    expect(undoAction(key("z", { ctrlKey: true }), { isMac: false })).toBe(
      "undo"
    );
    // macOS must keep native Cmd+Z / Ctrl+Z behaviour.
    expect(undoAction(key("z", { ctrlKey: true }), { isMac: true })).toBe(null);
  });

  it("matches on key, code, or keyCode", () => {
    expect(undoAction({ type: "keydown", code: "KeyZ", ctrlKey: true }))
      .toBe("undo");
    expect(undoAction({ type: "keydown", keyCode: 90, ctrlKey: true }))
      .toBe("undo");
  });

  it("rejects Shift / Alt / Meta", () => {
    const modsList: Mods[] = [
      { ctrlKey: true, shiftKey: true },
      { ctrlKey: true, altKey: true },
      { metaKey: true },
    ];
    for (const mods of modsList) {
      expect(undoAction(key("z", mods), { isMac: false })).toBe(null);
    }
  });

  it("payload is \\x1f, never EOF \\x1a", () => {
    expect(UNDO_PAYLOAD).toBe("\x1f");
  });
});

describe("clipboardAction — macOS Ctrl+V for ctrl+v-binding CLIs (Pi)", () => {
  const opts = (macCtrlVPastes: boolean) => ({
    hasSelection: false,
    isMac: true,
    macCtrlVPastes,
  });

  it("treats Ctrl+V as paste when the pane opts in", () => {
    expect(clipboardAction(key("v", { ctrlKey: true }), opts(true))).toBe("paste");
  });

  it("leaves Ctrl+V alone by default (terminal ^V literal-next)", () => {
    expect(clipboardAction(key("v", { ctrlKey: true }), opts(false))).toBe(null);
    // Omitting the flag is the same as false.
    expect(
      clipboardAction(key("v", { ctrlKey: true }), { hasSelection: false, isMac: true })
    ).toBe(null);
  });

  it("still pastes on Cmd+V when opted in", () => {
    expect(clipboardAction(key("v", { metaKey: true }), opts(true))).toBe("paste");
  });

  it("does not hijack Ctrl+C", () => {
    expect(
      clipboardAction(key("c", { ctrlKey: true }), {
        hasSelection: true,
        isMac: true,
        macCtrlVPastes: true,
      })
    ).toBe(null);
  });

  it("requires Ctrl specifically, not Ctrl+Shift+V", () => {
    // Shift is not part of Pi's binding; xterm should keep it.
    expect(
      clipboardAction(key("v", { ctrlKey: true, shiftKey: true }), opts(true))
    ).toBe("paste");
  });

  it("has no effect on Windows", () => {
    expect(
      clipboardAction(key("v", { ctrlKey: true }), {
        hasSelection: false,
        isMac: false,
        macCtrlVPastes: true,
      })
    ).toBe("paste"); // Windows already treats Ctrl+V as paste
  });
});
