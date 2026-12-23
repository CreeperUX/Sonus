// Likes, ratings and plays made on the user's other devices (rule L1 of docs/experience/README.md; docs/protocol/connect.md,
// Marks): when to ask the server what changed, and what of the answer to leave alone. Pure: the caller asks and uses.
//
// One question at a time, and not more than one in two seconds; told of a change meanwhile, it asks once more after. What the
// user changes here while a question is under way is newer than its answer: that item is left alone, and asked for again.

/**
 * ask(since) → Promise<answer>, with the `next` to ask with the next time; use(answer, skip): takes it over, but the items for
 * which skip(id) is true. `own(id, work)` runs a change of the user's own; `want()` asks, now or as soon as it may.
 */
export function createMarks({ ask, use, every = 2000, clock = Date.now, later = (fn, ms) => setTimeout(fn, ms) }) {
  let since, asking = false, again = false, left = false, waiting = false, askedAt = -Infinity;
  const under = new Map();   // id → how many of the user's own changes are under way
  let changed = new Set();   // ids whose own change ended since the question went out

  async function go() {
    waiting = false; asking = true; askedAt = clock(); changed = new Set();
    try {
      const answer = await ask(since);
      use(answer, id => { const skip = under.has(id) || changed.has(id); left ||= skip; return skip; });
      if (answer?.next) since = answer.next; // (of an answer that was used only)
    } catch { /* not now: the next change, connection or look at the window asks again, from the same time */ }
    asking = false;
    if (again || (left && !under.size)) { again = left = false; want(); }
  }
  function want() {
    if (asking) { again = true; return; }
    if (waiting) return;
    waiting = true;
    const rest = askedAt + every - clock();
    if (rest > 0) later(go, rest); else go();
  }
  return {
    want,
    /** What to ask from the first time: the server's time (ms) from before the library was read. */
    from(time) { since ??= String(Math.floor(time)); },
    async own(id, work) {
      under.set(id, (under.get(id) ?? 0) + 1);
      try { return await work(); }
      finally {
        if (under.get(id) > 1) under.set(id, under.get(id) - 1); else under.delete(id);
        changed.add(id);
        if (left && !under.size && !asking) { left = false; want(); }
      }
    },
  };
}
