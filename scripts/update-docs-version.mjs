#!/usr/bin/env node
/**
 * Rewrite the download section of `docs/index.html` to point at a release.
 *
 * The docs page also refreshes itself from the GitHub API at runtime, but that
 * call is rate limited (60 req/h per unauthenticated IP) and absent offline.
 * Baking the version in at release time keeps the static markup correct on its
 * own, so the page is right for everyone even when the JS fails.
 *
 * Usage: node scripts/update-docs-version.mjs <version> [--check]
 *
 * `<version>` may be `1.2.3` or `v1.2.3`. With `--check` nothing is written;
 * the command exits 1 if the file would change (CI guard).
 */
import { readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));
const DEFAULT_TARGET = join(HERE, "..", "docs", "index.html");

/** Release asset suffixes produced by `.github/workflows/release.yml`. */
export const ASSET_SUFFIXES = {
  "mac-arm": "_macOS_aarch64.dmg",
  "mac-x64": "_macOS_x64.dmg",
  win: "_Windows_x64-setup.exe",
};

/**
 * `v1.2.3` / `1.2.3` → `1.2.3`; rejects anything that is not a version.
 * @param {unknown} input
 * @returns {string}
 */
export function normalizeVersion(input) {
  const v = String(input ?? "").trim().replace(/^v/i, "");
  // Exactly three numeric parts, then an optional pre-release / build suffix
  // that must start with `-` or `+`. Allowing `.` there would let `1.2.3.4`
  // through and silently bake a four-part version into the page.
  if (!/^\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?$/.test(v)) {
    throw new Error(`invalid version: ${JSON.stringify(input)}`);
  }
  return v;
}

/**
 * Full release-download URL for one target.
 *
 * The product prefix in the asset name (`SeMa_` up to v1.1.x, `sema_` after the
 * rename) is deliberately not hardcoded: the runtime script corrects any miss
 * from the API's `browser_download_url`, and guessing wrong here would only
 * affect the no-JS fallback.
 */
/**
 * @param {string} version
 * @param {keyof typeof ASSET_SUFFIXES | string} key
 * @param {string} [repo]
 * @param {string} [prefix]
 * @returns {string}
 */
export function assetUrl(version, key, repo = "nxd-cn/SeMa", prefix = "SeMa") {
  const suffix = ASSET_SUFFIXES[key];
  if (!suffix) throw new Error(`unknown target: ${key}`);
  return `https://github.com/${repo}/releases/download/v${version}/${prefix}_${version}${suffix}`;
}

/**
 * Rewrite every version-bearing spot in the docs page.
 *
 * Targets are matched by `data-dl` (added for exactly this purpose) instead of
 * by URL shape, so a rename or a URL-format change cannot silently skip a link.
 */
/**
 * @param {string} html
 * @param {string} version
 * @returns {string}
 */
export function rewriteDocs(html, version) {
  const v = normalizeVersion(version);
  let out = html;

  // 1. Visible version label.
  out = out.replace(
    /(<span id="dl-version">)[^<]*(<\/span>)/,
    `$1v${v}$2`
  );

  // 2. Each download href, keyed by data-dl.
  for (const key of Object.keys(ASSET_SUFFIXES)) {
    const re = new RegExp(
      `(<a data-dl="${key}" href=")[^"]*(")`,
      "g"
    );
    out = out.replace(re, `$1${assetUrl(v, key)}$2`);
  }

  return out;
}

/**
 * @param {string[]} argv
 * @returns {number}
 */
function main(argv) {
  const [rawVersion, ...flags] = argv;
  if (!rawVersion) {
    console.error("usage: node scripts/update-docs-version.mjs <version> [--check]");
    return 2;
  }
  const checkOnly = flags.includes("--check");
  const file = DEFAULT_TARGET;
  const before = readFileSync(file, "utf8");
  const after = rewriteDocs(before, rawVersion);

  if (before === after) {
    console.log(`docs/index.html already at v${normalizeVersion(rawVersion)}`);
    return 0;
  }
  if (checkOnly) {
    console.error(
      `docs/index.html is stale; run: node scripts/update-docs-version.mjs ${rawVersion}`
    );
    return 1;
  }
  writeFileSync(file, after);
  console.log(`docs/index.html → v${normalizeVersion(rawVersion)}`);
  return 0;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    process.exit(main(process.argv.slice(2)));
  } catch (err) {
    console.error(err instanceof Error ? err.message : String(err));
    process.exit(2);
  }
}
