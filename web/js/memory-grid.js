// Volcado hexadecimal de una memoria que resalta las palabras modificadas.

import { h, icon, integer, setText } from './ui.js';

const PAGE = 256;

export class MemoryGrid {
  constructor() {
    this.body = h('tbody');
    this.node = h('div', { class: 'memory', tabIndex: 0, role: 'region', 'aria-label': 'Contenido de la memoria' }, h('table', {}, this.body));
    const turn = (label, name, by) => h('button', { type: 'button', class: 'btn small square', 'aria-label': label, title: label, onclick: () => this.turn(by) }, icon(name));
    this.range = h('span', { class: 'mono' });
    this.pager = h('span', { class: 'pager', hidden: true }, turn('Página anterior', 'minus', -1), this.range, turn('Página siguiente', 'plus', 1));
    this.forget();
  }

  /** Olvida el contenido anterior: lo próximo que llegue no se considera un cambio. */
  forget() {
    this.memory = null;
    this.cycle = null;
    this.changed = new Set();
  }

  show(memory, cycle) {
    const same = this.memory?.name === memory.name;
    if (!same) this.page = 0;
    if (!same || cycle < this.cycle) this.changed = new Set();
    else if (cycle !== this.cycle) this.changed = new Set(memory.words.flatMap((w, i) => (w === this.memory.words[i] ? [] : [i])));
    this.memory = memory;
    const layout = `${memory.name} ${memory.width} ${memory.depth} ${this.wordsPerRow()}`;
    this.cycle = cycle;
    if (layout !== this.layout) this.build(layout);
    this.fill();
  }

  /** Ocho palabras por fila si caben; si no, cuatro. */
  wordsPerRow() {
    const digits = Math.ceil(this.memory.width / 4);
    return this.node.clientWidth >= 8 * (digits * 7.3 + 10) + 70 ? 8 : 4;
  }

  turn(by) {
    const pages = Math.ceil(this.memory.depth / PAGE);
    this.page = (this.page + by + pages) % pages;
    this.build(this.layout);
    this.fill();
  }

  build(layout) {
    this.layout = layout;
    const { width, depth } = this.memory;
    const start = this.page * PAGE;
    const end = Math.min(depth, start + PAGE);
    const perRow = this.wordsPerRow();
    const bytes = width === 32 ? 4 : 1;
    this.cells = [];
    const rows = [];
    for (let i = start; i < end; i += perRow) {
      const cells = Array.from({ length: Math.min(perRow, end - i) }, () => h('td'));
      this.cells.push(...cells);
      rows.push(h('tr', {}, h('th', { scope: 'row' }, (i * bytes).toString(16).toUpperCase().padStart(3, '0')), cells));
    }
    this.body.replaceChildren(...rows);
    this.pager.hidden = depth <= PAGE;
    setText(this.range, `${integer(start)}–${integer(end - 1)}`);
  }

  fill() {
    const start = this.page * PAGE;
    this.cells.forEach((cell, k) => {
      const word = this.memory.words[start + k];
      setText(cell, word.toUpperCase());
      cell.className = this.changed.has(start + k) ? 'changed' : /[^0]/.test(word) ? '' : 'zero';
    });
  }
}
