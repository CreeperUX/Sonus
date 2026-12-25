// The search field (rule L3): in the top bar, and on a phone on the search page. What is typed is the address
// (#/search/…), a moment after the last key; while results are shown each key replaces it.
const PAUSE = 220;

export function mountSearchField(slot, ctx) {
  const { UI, t } = ctx;
  let timer = 0;
  const field = UI.createSearchField(slot, { label: t.search, hideLabel: true, placeholder: t.searchPlaceholder, value: ctx.route.name === 'search' ? ctx.route.id : '',
    onInput: e => {
      clearTimeout(timer);
      const v = e.value.trim();
      timer = setTimeout(() => ctx.go(`/search/${encodeURIComponent(v)}`, { replace: ctx.route.name === 'search' }), PAUSE);
    } }, ctx.S);
  const focus = () => { field.input.focus(); field.input.select?.(); };
  return { field, input: field.input, focus, destroy() { clearTimeout(timer); field.destroy(); } };
}
