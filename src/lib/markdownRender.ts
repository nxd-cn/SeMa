/**
 * Markdown → HTML for the in-pane doc preview.
 *
 * `marked` is ~44KB of the main bundle but is only needed once a `.md` file is
 * actually previewed, so it is loaded on demand via dynamic `import()`. The
 * module stays cached by the bundler after the first load, so the cost is paid
 * at most once per app run.
 *
 * Two pieces of state make the async load invisible in the UI:
 *  - `markdownReady()` lets the view render plain text (no layout jump) on the
 *    very first preview instead of an empty pane.
 *  - a small LRU keyed by the document text avoids re-parsing on every React
 *    re-render (font-size changes, scrollbar updates, dirty-flag flips all
 *    re-render the view with identical text).
 */

/** Parse a document to HTML. Returns "" when the parser throws. */
export type MarkdownParser = (text: string) => string;

/** How many rendered documents to keep. Editing a doc re-parses on each
 *  keystroke, so the cache only really helps repeat renders of one text; a few
 *  entries is plenty and keeps memory flat. */
const CACHE_MAX = 8;

let parserPromise: Promise<MarkdownParser> | null = null;
let parser: MarkdownParser | null = null;

const cache = new Map<string, string>();

/** True once `marked` has been imported, i.e. sync rendering is possible. */
export function markdownReady(): boolean {
  return parser !== null;
}

/**
 * Import `marked` once. Safe to call repeatedly and concurrently: every caller
 * shares one promise, and a failed import is retried on the next call (a
 * transient chunk-load error must not permanently disable preview).
 */
export function loadMarkdownParser(): Promise<MarkdownParser> {
  if (parser) return Promise.resolve(parser);
  if (!parserPromise) {
    parserPromise = import("marked")
      .then((mod) => {
        const p: MarkdownParser = (text: string) => {
          try {
            return mod.marked.parse(text, { async: false });
          } catch {
            return "";
          }
        };
        parser = p;
        return p;
      })
      .catch((err) => {
        // Let the next call retry rather than caching the failure.
        parserPromise = null;
        throw err;
      });
  }
  return parserPromise;
}

/**
 * Synchronous render when the parser is already loaded, else `null`.
 *
 * Callers must treat `null` as "not ready yet" and fall back to showing the raw
 * text; call `loadMarkdownParser()` first to make this succeed.
 */
export function renderMarkdownSync(text: string): string | null {
  if (!parser) return null;
  const cached = cache.get(text);
  if (cached !== undefined) return cached;
  const html = parser(text);
  cache.set(text, html);
  // Evict the oldest insertion (Map preserves insertion order) once over cap.
  while (cache.size > CACHE_MAX) {
    const oldest = cache.keys().next();
    if (oldest.done) break;
    cache.delete(oldest.value);
  }
  return html;
}

/** Test seam: drop the loaded parser and cached renders. */
export function resetMarkdownForTests(): void {
  parser = null;
  parserPromise = null;
  cache.clear();
}
