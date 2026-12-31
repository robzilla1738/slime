// Native scrolling with a bounded rail. Scale positions above the browser's
// pixel limit. A stable focus owner survives row recycling and IME composition.
export function virtualList({list, track, window, model, render, describe, choose, edit}) {
  const railLimit = 8_000_000;
  let extent = 0, rail = 0, height = 0, first = 0, visible = 0;
  const cells = [];
  function paint() {
    const offset = rail ? list.scrollTop * extent / rail : 0;
    first = Math.max(0, Math.floor(offset / height));
    const rows = model.page(first, Math.ceil(list.clientHeight / height) + 1);
    list.removeAttribute('aria-activedescendant');
    while (cells.length > rows.length) cells.pop().remove();
    window.style.transform = 'translateY(' + (list.scrollTop + first * height - offset) + 'px)';
    for (const [i, row] of rows.entries()) {
      const cell = cells[i] ?? document.createElement('div');
      if (!cells[i]) {
        cells.push(cell);
        cell.setAttribute('role','option');
        window.append(cell);
      }
      cell.dataset.index = row.index;
      cell.id = 'row-' + row.id;
      cell.setAttribute('aria-posinset',row.index + 1);
      cell.setAttribute('aria-setsize',model.count);
      const selected = row.id === model.selected;
      cell.setAttribute('aria-selected',selected);
      render(cell, row);
      if (selected) list.setAttribute('aria-activedescendant',cell.id);
    }
    describe(first, rows.length);
  }
  function layout(reset = false) {
    const old = first;
    const probe = document.createElement('div');
    probe.setAttribute('role','option');
    track.append(probe);
    height = probe.getBoundingClientRect().height;
    probe.remove();
    if (!height) return;
    visible = Math.max(1, Math.floor(list.clientHeight / height));
    extent = Math.max(0, model.count * height - list.clientHeight);
    rail = Math.min(railLimit, extent);
    track.style.height = rail + list.clientHeight + 'px';
    track.style.overflow = 'clip';
    list.scrollTop = !extent || reset ? 0 : Math.min(rail, old * height * rail / extent);
    paint();
  }
  function select(index) {
    if (!model.count) return;
    const next = Math.min(model.count - 1, Math.max(0, index));
    if (!choose(next)) return;
    if (extent && (next < first || next >= first + visible)) {
      const target = next < first ? next : next - visible + 1;
      list.scrollTop = Math.min(rail, Math.ceil(target * height * rail / extent));
    }
    paint();
  }
  list.addEventListener('scroll', paint, {passive:true});
  list.addEventListener('click', event => {
    const option = event.target.closest('[role=option]');
    if (option) select(Number(option.dataset.index));
  });
  list.addEventListener('keydown', event => {
    if (event.isComposing || event.ctrlKey || event.metaKey || event.altKey) return;
    const current = cells.find(cell => cell.getAttribute('aria-selected') === 'true');
    const index = current ? Number(current.dataset.index) : first;
    const moves = {Home:0, End:model.count - 1, PageDown:index + visible, PageUp:index - visible,
      ArrowDown:current ? index + 1 : first, ArrowUp:current ? index - 1 : first};
    if (Object.hasOwn(moves,event.key)) {
      event.preventDefault();
      select(moves[event.key]);
    } else if (event.key === 'Enter' && current) {
      event.preventDefault();
      edit();
    }
  });
  const resize = new ResizeObserver(() => layout());
  resize.observe(list);
  layout();
  return {paint, layout};
}
