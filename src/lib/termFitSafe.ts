import { MIN_FIT_COLS, MIN_FIT_ROWS } from "../api/tui";

// Re-exported so existing callers keep importing from here; the values
// themselves live in one place next to the Rust constants they must match.
export { MIN_FIT_COLS, MIN_FIT_ROWS };

/**
 * Whether the host box is large enough to fit a terminal at all.
 *
 * Dimensions are otherwise owned by `FitAddon.fit()` (single resize path);
 * do not compute cols/rows here.
 */
export function canFitInHost(
  clientWidth: number,
  clientHeight: number,
  cellWidth: number,
  cellHeight: number,
  opts?: { minCols?: number; minRows?: number }
): boolean {
  const minCols = opts?.minCols == null ? MIN_FIT_COLS : opts.minCols;
  const minRows = opts?.minRows == null ? MIN_FIT_ROWS : opts.minRows;
  if (!(cellWidth > 0) || !(cellHeight > 0)) return false;
  const cols = Math.floor(Math.max(0, Number(clientWidth) || 0) / cellWidth);
  const rows = Math.floor(Math.max(0, Number(clientHeight) || 0) / cellHeight);
  return cols >= minCols && rows >= minRows;
}
