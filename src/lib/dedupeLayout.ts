/**
 * A persisted layout group, as written by `persistLayout` in `App.tsx`.
 * Kept structurally compatible with the boot-restore reader.
 */
export type LayoutPaneSpec = {
  cwd: string;
  cliId: string;
  flex?: number;
  cliSessionId?: string;
};

export type LayoutGroupSpec = {
  panes: LayoutPaneSpec[];
  focus?: number;
  customTitle?: string | null;
};

/**
 * Stable identity of a logical group: the ordered `cwd` + `cliId` of its panes
 * plus the user's custom title.
 *
 * Deliberately excludes `cliSessionId` and `cliSessionId`-derived data: the
 * same project tab re-discovers a fresh CLI session on every launch, so
 * including it would defeat the dedupe exactly when it is needed.
 */
export function layoutGroupSignature(group: LayoutGroupSpec): string {
  const panes = (group.panes || [])
    .filter((p) => p && p.cwd && p.cliId)
    .map((p) => `${normalizeCwd(p.cwd)}\u0000${p.cliId}`)
    .join("\u0001");
  const title = (group.customTitle || "").trim();
  return `${title}\u0002${panes}`;
}

function normalizeCwd(cwd: string): string {
  // Win `\` vs `/` and a trailing slash must not split one project into two
  // signatures; macOS is POSIX so this is a no-op there.
  return String(cwd || "")
    .replace(/\\/g, "/")
    .replace(/\/+$/, "");
}

/**
 * Collapse duplicated groups in a persisted layout.
 *
 * Older builds could persist the restored groups *next to* the ones already in
 * the store, so `layout.groups` doubled on every launch (seen in the wild: 9
 * unique groups stored 4x = 36 sidebar tabs). The last occurrence of each
 * signature wins, because that is the most recently written copy.
 *
 * `indexMap` maps each original index to the index it occupies in `groups`, so
 * the caller can remap `activeGroupIndex` instead of landing on a stale one.
 */
export function dedupeLayoutGroups(groups: LayoutGroupSpec[]): {
  groups: LayoutGroupSpec[];
  indexMap: Map<number, number>;
  duplicates: number;
} {
  const lastIndexBySig = new Map<string, number>();
  groups.forEach((g, i) => {
    if (!g || !Array.isArray(g.panes) || !g.panes.length) return;
    lastIndexBySig.set(layoutGroupSignature(g), i);
  });

  const groups_: LayoutGroupSpec[] = [];
  const indexMap = new Map<number, number>();
  groups.forEach((g, i) => {
    if (!g || !Array.isArray(g.panes) || !g.panes.length) return;
    const sig = layoutGroupSignature(g);
    if (lastIndexBySig.get(sig) !== i) return; // superseded by a later copy
    indexMap.set(i, groups_.length);
    groups_.push(g);
  });

  return {
    groups: groups_,
    indexMap,
    duplicates: groups.length - groups_.length,
  };
}
