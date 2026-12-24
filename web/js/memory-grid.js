// Volcado hexadecimal de una memoria que resalta las palabras modificadas.

import { h, icon, integer, setText } from './ui.js';

const PAGE = 256;
/** Anchura de un carácter de `.memory`, redondeada hacia arriba. */
const DIGIT = 7.25;

/** Dirección de una palabra: en bytes si es de 32 bits, como la ven los procesadores. */
export const wordAddress = (index, width) => (index * (width === 32 ? 4 : 1)).toString(16).toUpperCase().padStart(3, '0');

export class MemoryGrid {
  constructor() {
    this.body = h('tbody');
    this.node = h('div', { class: 'memory', tabIndex: 0, role: 'region', 'aria-label': 'Contenido de la memoria' }, h('table', {}, this.body));
    const turn = (label, name, by) => h('button', { type: 'button', class: 'btn small square', 'aria-label': label, title: label, onclick: () => this.turn(by) }, icon(name));
    this.range = h('span', { class: 'mono' });
    this.pager = h('span', { class: 'pager', hidden: true }, turn('Página anterior', 'minus', -1), this.range, turn('Página siguiente', 'plus', 1));
    this.forget();
    // Con otro ancho pueden caber más o menos palabras por fila.
    new ResizeObserver(() => this.memory && this.arrange()).observe(this.node);
  }

  /** Olvida el contenido anterior: lo próximo que llegue no se considera un cambio. Conserva la página. */
  forget() {
    this.memory = null;
    this.cycle = null;
    this.changed = new Set();
  }

  show(memory, cycle) {
    const same = this.memory?.name === memory.name;
    const shape = `${memory.name} ${memory.width} ${memory.depth}`;
    if (shape !== this.shape) this.page = 0;
    this.shape = shape;
    if (!same || cycle < this.cycle) this.changed = new Set();
    else if (cycle !== this.cycle) this.changed = new Set(memory.words.flatMap((w, i) => (w === this.memory.words[i] ? [] : [i])));
    this.memory = memory;
    this.cycle = cycle;
    this.arrange();
  }

  arrange() {
    const layout = `${this.shape} ${this.page} ${this.wordsPerRow()}`;
    if (layout !== this.layout) this.build(layout);
    this.fill();
  }

  /** La mayor potencia de dos que cabe sin desplazarse en horizontal (ver los rellenos en program.css). */
  wordsPerRow() {
    const { width, depth } = this.memory;
    const address = wordAddress(depth - 1, width).length;
    const room = (this.node.clientWidth - 16 - address * DIGIT) / (Math.ceil(width / 4) * DIGIT + 7);
    return [16, 8, 4, 2].find((n) => n <= room) ?? 1;
  }

  turn(by) {
    const pages = Math.ceil(this.memory.depth / PAGE);
    this.page = (this.page + by + pages) % pages;
    this.arrange();
  }

  build(layout) {
    this.layout = layout;
    const { width, depth } = this.memory;
    const start = this.page * PAGE;
    const end = Math.min(depth, start + PAGE);
    const perRow = this.wordsPerRow();
    this.cells = [];
    const rows = [];
    for (let i = start; i < end; i += perRow) {
      const cells = Array.from({ length: Math.min(perRow, end - i) }, () => h('td'));
      this.cells.push(...cells);
      rows.push(h('tr', {}, h('th', { scope: 'row' }, wordAddress(i, width)), cells));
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
