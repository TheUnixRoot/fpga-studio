// Editor de código: un <textarea> transparente (deshacer, selección y teclado nativos) sobre una capa
// resaltada que solo dibuja las líneas visibles.

import { commentStates, tokenize } from './highlight.js';
import { frame, h, uid } from './ui.js';

const LINE = 18;
const PAD = 8;
const OVERSCAN = 25;
const INDENT = '    ';

export class CodeEditor {
  /** `onMarks` se llama cuando una edición desplaza los diagnósticos. */
  constructor({ language, label, readOnly = false, onChange = () => {}, onSubmit = null, onMarks = () => {}, hint = '' }) {
    Object.assign(this, { language, onChange, onSubmit, onMarks });
    this.lines = [''];
    this.states = new Uint8Array(1);
    this.marks = [];
    this.execLine = 0;
    this.drawn = null;

    const help = h('span', { class: 'sr-only', id: uid('ed-help') }, 'Tab inserta sangría; Escape sale del editor.');
    this.area = h('textarea', {
      class: 'ed-area ed-text', spellcheck: false, wrap: 'off', readOnly,
      autocomplete: 'off', 'aria-label': label, 'aria-describedby': help.id,
    });
    this.area.setAttribute('autocorrect', 'off');
    this.area.setAttribute('autocapitalize', 'off');
    this.layer = h('div', { class: 'ed-layer ed-text', 'aria-hidden': 'true' });
    this.numbers = h('div', { class: 'ed-numbers' });
    this.position = h('span', { class: 'ed-position' });
    this.node = h(
      'div',
      { class: 'editor' },
      h(
        'div',
        { class: 'ed-main' },
        h('div', { class: 'ed-gutter', 'aria-hidden': 'true' }, this.numbers),
        h('div', { class: 'ed-body' }, this.layer, this.area),
      ),
      h('div', { class: 'ed-status' }, this.position, h('span', { class: 'ellipsis' }, readOnly ? 'Solo lectura' : hint), help),
    );

    this.paint = frame(() => this.draw());
    this.area.addEventListener('input', () => {
      this.sync(true);
      this.onChange(this.area.value);
    });
    this.area.addEventListener('scroll', this.paint, { passive: true });
    this.area.addEventListener('keydown', (e) => this.onKey(e));
    for (const e of ['focus', 'blur', 'select', 'keyup', 'pointerup']) this.area.addEventListener(e, () => this.caretMoved());
    new ResizeObserver(this.paint).observe(this.area);
    this.caretMoved();
  }

  get value() {
    return this.area.value;
  }

  /** Sustituye todo el texto (reinicia el historial de deshacer). */
  set value(text) {
    const clean = text.replace(/\r\n?/g, '\n');
    if (clean === this.area.value) return;
    this.area.value = clean;
    this.area.setSelectionRange(0, 0);
    this.area.scrollTo(0, 0);
    this.marks = [];
    this.execLine = 0;
    this.sync(false);
    this.caretMoved();
  }

  setLanguage(language) {
    this.language = language;
    this.states = commentStates(language, this.lines);
    this.repaint();
  }

  /** `marks`: objetos `{ severity, message, line, col }`; `line` se actualiza al editar. */
  setMarks(marks) {
    this.marks = marks.filter((m) => m.line);
    this.repaint();
  }

  /** Línea del programa que se está ejecutando (0 = ninguna). */
  setExecLine(line) {
    if (line === this.execLine) return;
    this.execLine = line;
    this.repaint();
  }

  goTo(line, col = 1) {
    const at = Math.min(Math.max(line, 1), this.lines.length) - 1;
    let offset = 0;
    for (let i = 0; i < at; i++) offset += this.lines[i].length + 1;
    offset += Math.min(utf16Column(this.lines[at], col), this.lines[at].length);
    this.area.focus({ preventScroll: true });
    this.area.setSelectionRange(offset, offset);
    const { clientHeight, clientWidth } = this.area;
    this.area.scrollTop = Math.max(0, at * LINE - clientHeight / 2 + LINE);
    const x = col * this.charWidth();
    this.area.scrollLeft = x > clientWidth * 0.8 ? x - clientWidth / 2 : 0;
    this.caretMoved();
  }

  charWidth() {
    const probe = h('span', { class: 'ed-text', style: { position: 'absolute', visibility: 'hidden' } }, '0'.repeat(50));
    this.node.append(probe);
    const width = probe.getBoundingClientRect().width / 50;
    probe.remove();
    return width;
  }

  onKey(e) {
    if (e.key === 'Enter' && (e.ctrlKey || e.metaKey) && this.onSubmit) {
      e.preventDefault();
      e.stopPropagation();
      this.onSubmit();
    } else if (e.key === 'Escape') {
      this.area.blur();
    } else if (this.area.readOnly || e.ctrlKey || e.metaKey || e.altKey || e.isComposing) {
      return;
    } else if (e.key === 'Tab') {
      e.preventDefault();
      this.indent(e.shiftKey);
    } else if (e.key === 'Enter' && !e.shiftKey) {
      const { value, selectionStart: at } = this.area;
      const start = value.lastIndexOf('\n', at - 1) + 1;
      const indent = /^[ \t]*/.exec(value.slice(start, at))[0];
      if (!indent) return;
      e.preventDefault();
      this.insert(`\n${indent}`);
    }
  }

  /** `execCommand` es la única forma de editar conservando el historial nativo de deshacer. */
  insert(text) {
    const done = text === '' ? document.execCommand('delete') : document.execCommand('insertText', false, text);
    if (!done) {
      this.area.setRangeText(text, this.area.selectionStart, this.area.selectionEnd, 'end');
      this.area.dispatchEvent(new Event('input'));
    }
  }

  indent(outdent) {
    const { value, selectionStart: a, selectionEnd: b } = this.area;
    const start = value.lastIndexOf('\n', a - 1) + 1;
    if (!outdent && !value.slice(a, b).includes('\n')) {
      this.insert(INDENT.slice((a - start) % INDENT.length));
      return;
    }
    const last = b > a && value[b - 1] === '\n' ? b - 1 : b;
    const end = value.indexOf('\n', last) < 0 ? value.length : value.indexOf('\n', last);
    const old = value.slice(start, end);
    const text = old
      .split('\n')
      .map((l) => (outdent ? l.replace(/^(\t| {1,4})/, '') : l && INDENT + l))
      .join('\n');
    if (text === old) return;
    this.area.setSelectionRange(start, end);
    this.insert(text);
    if (a === b) {
      const caret = Math.max(start, a + text.length - old.length);
      this.area.setSelectionRange(caret, caret);
    } else {
      this.area.setSelectionRange(start, start + text.length);
    }
  }

  sync(edited) {
    const lines = this.area.value.split('\n');
    if (edited && this.marks.length) this.shiftMarks(lines);
    this.lines = lines;
    this.states = commentStates(this.language, lines);
    this.repaint();
    this.caretMoved();
  }

  /** Las marcas siguen a su línea; las de líneas modificadas desaparecen del texto. */
  shiftMarks(lines) {
    const old = this.lines;
    const max = Math.min(old.length, lines.length);
    let head = 0;
    while (head < max && old[head] === lines[head]) head++;
    let foot = 0;
    while (foot < max - head && old[old.length - 1 - foot] === lines[lines.length - 1 - foot]) foot++;
    const delta = lines.length - old.length;
    let moved = delta !== 0;
    this.marks = this.marks.filter((m) => {
      if (m.line <= head) return true;
      if (m.line > old.length - foot) {
        m.line += delta;
        return true;
      }
      moved = true;
      return false;
    });
    if (moved) this.onMarks();
  }

  caretMoved() {
    const before = this.area.value.slice(0, this.area.selectionStart);
    const line = before.split('\n').length;
    const col = before.length - before.lastIndexOf('\n');
    const active = document.activeElement === this.area && this.area.selectionStart === this.area.selectionEnd ? line : 0;
    this.position.textContent = `Lín. ${line}, col. ${col}`;
    if (active !== this.caretLine) {
      this.caretLine = active;
      this.repaint();
    }
  }

  repaint() {
    this.drawn = null;
    this.paint();
  }

  draw() {
    const { scrollTop, scrollLeft, clientHeight } = this.area;
    if (clientHeight === 0) return;
    this.layer.style.transform = `translate(${-scrollLeft}px, ${-scrollTop}px)`;
    this.numbers.style.transform = `translateY(${-scrollTop}px)`;
    const first = Math.max(0, Math.floor((scrollTop - PAD) / LINE));
    const last = Math.min(this.lines.length, Math.ceil((scrollTop + clientHeight) / LINE));
    if (this.drawn && first >= this.drawn[0] && last <= this.drawn[1]) return;
    this.drawn = [Math.max(0, first - OVERSCAN), Math.min(this.lines.length, last + OVERSCAN)];

    const marks = new Map();
    for (const m of this.marks) marks.set(m.line, [...(marks.get(m.line) ?? []), m]);
    const rows = [];
    const numbers = [];
    for (let i = this.drawn[0]; i < this.drawn[1]; i++) {
      const top = `${PAD + i * LINE}px`;
      const own = marks.get(i + 1) ?? [];
      const cls = `${i + 1 === this.caretLine ? ' caret' : ''}${i + 1 === this.execLine ? ' exec' : ''}`;
      rows.push(h('div', { class: `ed-line${cls}`, style: { top } }, this.spans(i, own)));
      const worst = own.find((m) => m.severity === 'error') ?? own[0];
      numbers.push(
        h('div', {
          class: `ed-number${cls} ${worst?.severity ?? ''}`, style: { top },
          title: own.map((m) => m.message).join('\n'),
        }, String(i + 1)),
      );
    }
    this.layer.replaceChildren(...rows);
    this.numbers.replaceChildren(...numbers);
    this.numbers.parentElement.style.width = `${Math.max(3, String(this.lines.length).length) + 2.5}ch`;
  }

  /** Trozos coloreados de una línea, partidos además por los subrayados de los diagnósticos. */
  spans(index, marks) {
    const line = this.lines[index];
    const tokens = tokenize(this.language, line, this.states[index] === 1);
    if (!marks.length) return tokens.map(([cls, text]) => (cls ? h('span', { class: `tk-${cls}` }, text) : text));
    const ranges = marks.map((m) => {
      const start = Math.min(utf16Column(line, m.col ?? 1), line.length);
      const word = /^(?:[\w$`]+|\S)/.exec(line.slice(start))?.[0] ?? '';
      return { start, end: start + Math.max(1, word.length), severity: m.severity };
    });
    const out = [];
    let at = 0;
    const push = (cls, text) => {
      for (let k = 0; k < text.length; ) {
        const hit = ranges.find((r) => at + k >= r.start && at + k < r.end);
        const stop = hit ? hit.end : Math.min(...ranges.map((r) => (r.start > at + k ? r.start : Infinity)), Infinity);
        const piece = text.slice(k, Math.min(text.length, stop - at));
        out.push(h('span', { class: `${cls && `tk-${cls}`} ${hit ? `mark-${hit.severity}` : ''}` }, piece));
        k += piece.length;
      }
      at += text.length;
    };
    for (const [cls, text] of tokens) push(cls, text);
    // Un error al final de la línea necesita algo que subrayar.
    if (ranges.some((r) => r.end > line.length)) push('', ' ');
    return out;
  }
}

/** Columna del motor (caracteres, desde 1) → desplazamiento en unidades UTF-16. */
function utf16Column(line, col) {
  let offset = 0;
  for (const c of line) {
    if (--col <= 0) break;
    offset += c.length;
  }
  return offset;
}
