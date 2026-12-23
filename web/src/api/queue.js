// The queue on a server without Sonus Connect (version 2): the part of the rules worth testing on its own. With Connect the
// server keeps the queue (docs/protocol/connect.md, Queue); these are the same rules, as tools/demo-server/connect-session.mjs
// has them.

/**
 * Back from shuffling: the context in its own order (`source`), without the songs removed from the queue meanwhile, and
 * where it is in it. The songs that were dragged into the context while it was shuffled are not in that order: those
 * still to come follow where the context is, those that played stay behind the song they followed.
 */
export function unshuffled(context, source, pointer) {
  const own = new Set(source), here = new Set(context);
  const after = new Map([[null, []]]); // a song of the own order (null: the start) → the dragged songs behind it
  let last = null, played = 0;
  context.forEach((id, i) => {
    if (!own.has(id)) { const n = after.get(last).push(id); if (i <= pointer) played = n; }
    else if (i <= pointer) { last = id; played = 0; if (!after.has(id)) after.set(id, []); }
  });
  const order = [...after.get(null), ...[...own].filter(id => here.has(id)).flatMap(id => [id, ...(after.get(id) ?? [])])];
  return { context: order, pointer: (last === null ? -1 : order.indexOf(last)) + played };
}

/** The context's songs for a sender that arranges them (shuffling by album or folder): in the list's own order as far as
 *  it is known here, then the others as the queue has them. */
export function inOwnOrder(context, source = []) {
  const here = new Set(context), own = new Set(source);
  return [...source.filter(id => here.has(id)), ...context.filter(id => !own.has(id))];
}
