import { describe, expect, it } from "vitest";
import {
  ASSET_SUFFIXES,
  assetUrl,
  normalizeVersion,
  rewriteDocs,
} from "../../scripts/update-docs-version.mjs";

/** Minimal slice of the real page, enough to exercise every rewrite. */
const PAGE = `<h2>下载 <span id="dl-version">v1.0.0</span></h2>
<div class="downloads" id="dl-links">
  <a data-dl="mac-arm" href="https://old/arm.dmg">macOS Apple Silicon (.dmg)</a>
  <a data-dl="mac-x64" href="https://old/x64.dmg">macOS Intel (.dmg)</a>
  <a data-dl="win" href="https://old/win.exe">Windows x64 (.exe)</a>
</div>`;

describe("normalizeVersion", () => {
  it("accepts plain and v-prefixed versions", () => {
    expect(normalizeVersion("1.2.3")).toBe("1.2.3");
    expect(normalizeVersion("v1.2.3")).toBe("1.2.3");
    expect(normalizeVersion("  V1.2.3 ")).toBe("1.2.3");
  });

  it("accepts pre-release and build suffixes", () => {
    expect(normalizeVersion("1.2.3-beta.1")).toBe("1.2.3-beta.1");
    expect(normalizeVersion("1.2.3+build.5")).toBe("1.2.3+build.5");
  });

  it("rejects anything that is not a version", () => {
    for (const bad of ["", "1.2", "v", "latest", "1.2.3.4", "one.two.three"]) {
      expect(() => normalizeVersion(bad)).toThrow();
    }
  });
});

describe("assetUrl", () => {
  it("builds the url for every target", () => {
    expect(assetUrl("1.2.3", "mac-arm")).toBe(
      "https://github.com/nxd-cn/SeMa/releases/download/v1.2.3/SeMa_1.2.3_macOS_aarch64.dmg"
    );
    expect(assetUrl("1.2.3", "mac-x64")).toBe(
      "https://github.com/nxd-cn/SeMa/releases/download/v1.2.3/SeMa_1.2.3_macOS_x64.dmg"
    );
    expect(assetUrl("1.2.3", "win")).toBe(
      "https://github.com/nxd-cn/SeMa/releases/download/v1.2.3/SeMa_1.2.3_Windows_x64-setup.exe"
    );
  });

  it("honours a custom repo and product prefix", () => {
    // The product prefix changed SeMa → sema with the app rename.
    expect(assetUrl("2.0.0", "win", "me/repo", "sema")).toBe(
      "https://github.com/me/repo/releases/download/v2.0.0/sema_2.0.0_Windows_x64-setup.exe"
    );
  });

  it("rejects an unknown target", () => {
    expect(() => assetUrl("1.0.0", "linux")).toThrow(/unknown target/);
  });
});

describe("rewriteDocs", () => {
  it("updates the visible version", () => {
    expect(rewriteDocs(PAGE, "1.2.3")).toContain(
      '<span id="dl-version">v1.2.3</span>'
    );
  });

  it("rewrites all three download links", () => {
    const out = rewriteDocs(PAGE, "1.2.3");
    for (const key of Object.keys(ASSET_SUFFIXES)) {
      expect(out).toContain(`data-dl="${key}"`);
      expect(out).toContain(assetUrl("1.2.3", key));
    }
    // No stale hrefs survive.
    expect(out).not.toContain("https://old/");
  });

  it("keeps the link labels intact", () => {
    const out = rewriteDocs(PAGE, "1.2.3");
    expect(out).toContain(">macOS Apple Silicon (.dmg)</a>");
    expect(out).toContain(">macOS Intel (.dmg)</a>");
    expect(out).toContain(">Windows x64 (.exe)</a>");
  });

  it("is idempotent", () => {
    const once = rewriteDocs(PAGE, "1.2.3");
    expect(rewriteDocs(once, "1.2.3")).toBe(once);
  });

  it("can move backwards (re-publishing an older version)", () => {
    const newer = rewriteDocs(PAGE, "2.0.0");
    expect(rewriteDocs(newer, "1.5.0")).toContain(
      '<span id="dl-version">v1.5.0</span>'
    );
  });

  it("throws on an invalid version instead of writing garbage", () => {
    expect(() => rewriteDocs(PAGE, "nope")).toThrow();
  });
});
