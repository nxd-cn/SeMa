/**
 * Mac CapsLock 中/英 during CJK composition: xterm 5.5 early-finalizes then
 * compositionend sends again → duplicate text (#5282).
 *
 * The first send is on CapsLock keydown (before compositionend), so dedupe
 * must arm at compositionstart. Mac-only — Windows must not run this filter.
 */

type DedupeOpts = {
  windowMs?: number;
  now?: () => number;
};

/**
 * Armed for the whole composition + a short tail after compositionend.
 * Drops a second identical onData from the CapsLock early-finalize +
 * compositionend double-send. It never *halves* a single commit: a genuine
 * doubled word (看看, 试试…) must pass through unchanged.
 */
export function createCompositionCommitDedupe(opts?: DedupeOpts) {
  const windowMs = opts?.windowMs ?? 100;
  const now = opts?.now ?? (() => performance.now());
  let live = false;
  let until = 0;
  let first: string | null = null;

  const active = () => live || now() < until;

  const filterData = (data: string): string | null => {
    if (!active()) {
      first = null;
      return data;
    }
    if (first === null) {
      first = data;
      return data;
    }
    // A second identical commit, or a doubled burst of the already-seen
    // commit, is the CapsLock double-send. Halving a *single* doubled word is
    // deliberately avoided above — that would corrupt legitimate input.
    if (data === first || data === first + first) return null;
    return data;
  };

  return {
    noteCompositionStart() {
      live = true;
      until = 0;
      first = null;
    },
    noteCompositionEnd() {
      live = false;
      until = now() + windowMs;
    },
    allowData(data: string): boolean {
      return filterData(data) !== null;
    },
    filterData,
  };
}

type TermLike = {
  textarea?: HTMLTextAreaElement | null;
};

/** Attach Mac-only composition commit dedupe to an opened xterm Terminal. */
export function attachCapsLockImeFix(term: TermLike): {
  detach: () => void;
  filterData: (data: string) => string | null;
} {
  const dedupe = createCompositionCommitDedupe();
  const textarea = term.textarea;
  const onStart = () => dedupe.noteCompositionStart();
  const onEnd = () => dedupe.noteCompositionEnd();

  textarea?.addEventListener("compositionstart", onStart);
  textarea?.addEventListener("compositionend", onEnd);

  return {
    filterData: (data) => dedupe.filterData(data),
    detach() {
      textarea?.removeEventListener("compositionstart", onStart);
      textarea?.removeEventListener("compositionend", onEnd);
    },
  };
}
