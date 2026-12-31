import {Ledger} from './ledger.mjs';
import {virtualList} from './list.mjs';
import {copy, digits} from './copy.mjs';

const byId = id => document.getElementById(id);
const {documentElement:root} = document;
const query = byId('query'), category = byId('category'), units = byId('units');
const size = new URLSearchParams(location.search).get('rows') === '1000000' ? 1_000_000 : 100_000;
const binary = await fetch('./ui_kit.wasm');
if (!binary.ok) throw new Error('Could not load the Slime model');
const model = await Ledger.create(await binary.arrayBuffer(),size);
let t = copy.en, number = new Intl.NumberFormat('en');
const product = id => t.items[(id - 1) % 6 + 1];
const sku = id => '#' + String(id).padStart(6,'0');
const status = text => { byId('status').textContent = text; };
const label = (element, text) => element.setAttribute('aria-label',text);
function render(cell, row) {
  if (!cell.firstChild) {
    cell.className = 'columns';
    cell.innerHTML = '<span><strong></strong><small dir="ltr"></small></span><span class="bin" dir="ltr"></span><span></span>';
  }
  const [item, bin, stock] = cell.children;
  item.firstChild.textContent = product(row.id);
  item.lastChild.textContent = sku(row.id);
  bin.textContent = String.fromCharCode(65 + (row.id - 1) % 26) + '–' + (1 + Math.floor((row.id - 1) / 26) % 99);
  stock.textContent = number.format(row.value);
  label(cell,[product(row.id), sku(row.id), t.bin, bin.textContent, t.quantity, stock.textContent].join(', '));
}
function chart() {
  const svg = byId('chart');
  const start = Math.max(1,Math.min(size - 5,model.selected - 2));
  const values = Array.from({length:6},(_,i) => model.value(start + i));
  const scale = 80 / Math.max(1,...values);
  const descriptions = [];
  values.forEach((value,i) => {
    const id = start + i;
    const x = (root.dir === 'rtl' ? 5 - i : i) * 45;
    if (!svg.children[i]) {
      const g = document.createElementNS(svg.namespaceURI,'g');
      g.append(document.createElementNS(svg.namespaceURI,'rect'),document.createElementNS(svg.namespaceURI,'text'));
      svg.append(g);
    }
    const [bar, text] = svg.children[i].children;
    bar.setAttribute('class',id === model.selected ? 'active' : '');
    bar.setAttribute('x',x + 7);
    bar.setAttribute('width',31);
    bar.setAttribute('y',88 - value * scale);
    bar.setAttribute('height',value * scale);
    text.setAttribute('x',x + 22);
    text.setAttribute('y',108);
    text.textContent = number.format(value);
    descriptions.push(sku(id) + ' ' + number.format(value));
  });
  label(svg,t.compare + ': ' + descriptions.join(', '));
}
function detail(updateInput = true) {
  byId('name').textContent = product(model.selected);
  byId('sku').textContent = sku(model.selected);
  if (updateInput) {
    units.value = String(model.value(model.selected));
    units.removeAttribute('aria-invalid');
    byId('error').textContent = '';
  }
  byId('undo').disabled = !model.canUndo;
  byId('redo').disabled = !model.canRedo;
  chart();
}
const viewport = virtualList({
  list:byId('list'),track:byId('track'),window:byId('window'),model,render,
  choose(index) {
    if (!model.select(index)) return false;
    detail();
    status('');
    return true;
  },
  edit() { units.focus(); units.select(); },
  describe(first, count) {
    byId('position').textContent = count ? number.format(first + 1) + '–' + number.format(first + count) : '';
  }
});
function filter() {
  const input = digits(query.value).replace(/^#/, '');
  const id = !input ? 0 : /^\d+$/.test(input) && +input > 0 && +input <= size ? +input : size + 1;
  model.search(id,Number(category.value));
  byId('total').textContent = number.format(model.count) + ' ' + t.count;
  byId('empty').hidden = model.count !== 0;
  viewport.layout(true);
}
function locale() {
  const language = byId('language').value;
  root.lang = language;
  root.dir = language === 'ar' ? 'rtl' : 'ltr';
  t = copy[language];
  number = new Intl.NumberFormat(language);
  for (const el of document.querySelectorAll('[data-t]')) el.textContent = t[el.dataset.t];
  document.title = 'Fieldwork · ' + t.inventory;
  category.replaceChildren(...t.items.map((name,i) => new Option(name,i)));
  category.value = model.group;
  label(query,t.search);
  query.placeholder = t.search;
  label(byId('list'),t.inventory);
  label(category,t.items[0]);
  label(byId('theme'),t.theme);
  label(document.querySelector('nav'),t.preferences);
  if (units.hasAttribute('aria-invalid')) byId('error').textContent = t.invalid;
  status('');
  detail(false);
  filter();
}
query.oninput = event => { if (!event.isComposing) filter(); };
query.oncompositionend = filter;
category.onchange = filter;
byId('language').onchange = locale;
byId('theme').onchange = event => { root.dataset.theme = event.target.value; };
document.querySelector('form').onsubmit = event => {
  event.preventDefault();
  const value = digits(units.value);
  if (!/^\d+$/.test(value) || !model.edit(Number(value))) {
    units.setAttribute('aria-invalid','true');
    byId('error').textContent = t.invalid;
    units.focus();
    return;
  }
  detail();
  viewport.paint();
  status(t.saved + ' · ' + sku(model.selected));
};
function history(redo) {
  if (!(redo ? model.redo() : model.undo())) return;
  detail();
  viewport.paint();
  status(redo ? t.redone : t.undone);
}
byId('undo').onclick = () => history(false);
byId('redo').onclick = () => history(true);
document.addEventListener('keydown',event => {
  if (event.isComposing || event.target.matches('input') || !(event.metaKey || event.ctrlKey)) return;
  if (event.key.toLowerCase() === 'z') {
    event.preventDefault();
    history(event.shiftKey);
  }
});
detail();
locale();
root.dataset.ready = 'true';
