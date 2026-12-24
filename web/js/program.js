// Pestaña «Programa BRAM»: ensamblador, listado con el PC y contenido de las memorias.

import * as api from './api.js';
import { diagnosticItem } from './diagnostics.js';
import { loadExample, synthesize } from './design.js';
import { CodeEditor } from './editor.js';
import { MemoryGrid } from './memory-grid.js';
import { enqueue, refresh, reportFailure, setAuto, setSim } from './sim.js';
import { on, save, state } from './store.js';
import { confirmDialog, emptyState, h, icon, integer } from './ui.js';

const MODES = { mips: 'Mini-MIPS32', arm: 'Mini-ARM32', hex: 'Hex crudo' };
const HEX_START = '// Una palabra por línea o separadas por espacios, p. ej.:\n// 0x2008000A 0xAC0800FC\n';
const MAX_ROWS = 1024;

export function programView() {
  let design = null;
  let mode = 'hex';
  let target = null;
  let busy = false;
  /** `{ memory, words: [{ hex, asm, line }], source }`: contenido mostrado en el listado. */
  let listing = null;
  let rows = [];
  let current = -1;

  // ---------------------------------------------------------------- Estructura
  const memorySelect = h('select', {
    class: 'small-field',
    onchange: () => {
      target = memorySelect.value;
      chooseMode(mode);
      loadListing();
    },
  });
  const modeSelect = h('select', { class: 'small-field', 'aria-label': 'Modo', onchange: () => chooseMode(modeSelect.value) });
  const presetSelect = h('select', { class: 'small-field', 'aria-label': 'Programa de ejemplo', title: 'Programa de ejemplo', onchange: () => choosePreset(presetSelect.value) });
  const loadButton = h('button', { type: 'button', class: 'btn small primary push', title: 'Ctrl+Intro en el editor', onclick: load }, icon('memory'), 'Ensamblar y cargar en BRAM');
  const editor = new CodeEditor({
    language: 'hex', label: 'Programa', hint: 'Ctrl+Intro: ensamblar y cargar', onSubmit: load,
    onChange: (text) => {
      state.asm[mode].source = text;
      save();
      showCurrent();
    },
  });
  const problems = h('ul', { class: 'problems', 'aria-label': 'Resultado del ensamblado', 'aria-live': 'polite' });

  const listBody = h('tbody');
  const listTable = h('table', {}, h('thead', {}, h('tr', {}, ['Dir.', 'Hex', 'Instrucción'].map((t) => h('th', { scope: 'col' }, t)))), listBody);
  const listScroll = h(
    'div',
    { class: 'listing', tabIndex: 0, role: 'region', 'aria-label': 'Listado del programa' },
    listTable,
  );
  const listTitle = h('h3');
  const listNote = h('span', { class: 'muted' });

  const watch = h('select', {
    class: 'small-field', 'aria-label': 'Memoria que se vigila',
    onchange: () => {
      state.watched = watch.value;
      refresh();
    },
  });
  const grid = new MemoryGrid();

  const body = h(
    'div',
    { class: 'program' },
    h('div', { class: 'program-left' }, editor.node, problems),
    h(
      'div',
      { class: 'program-right' },
      h('div', { class: 'sub-head' }, listTitle, listNote),
      listScroll,
      h('div', { class: 'sub-head' }, h('h3', {}, 'Contenido en vivo'), watch, grid.pager),
      grid.node,
    ),
  );
  const tools = h('div', { class: 'toolbar' }, h('label', { class: 'field' }, h('span', { class: 'muted' }, 'Memoria'), memorySelect), modeSelect, presetSelect, loadButton);
  const message = h('div', { class: 'panel', hidden: true });
  const panel = h('div', { class: 'panel' }, tools, body, message);

  // ---------------------------------------------------------------- Selección
  const shape = (name) => design?.memories.find((m) => m.name === name);
  const presets = () => state.programs.filter((p) => p.isa === mode);

  function chooseMode(wanted) {
    const wide = shape(target)?.width === 32;
    mode = wide ? wanted : 'hex';
    modeSelect.replaceChildren(...Object.entries(MODES).map(([id, name]) => h('option', { value: id, disabled: id !== 'hex' && !wide, selected: id === mode }, name)));
    modeSelect.title = wide ? '' : 'Los programas en ensamblador necesitan una memoria de 32 bits';
    const [first] = presets();
    state.asm[mode] ??= { source: first?.source ?? HEX_START, preset: first?.id ?? null };
    presetSelect.hidden = presets().length === 0;
    presetSelect.replaceChildren(...presets().map((p) => h('option', { value: p.id, selected: p.id === state.asm[mode].preset }, p.title)));
    editor.setLanguage(mode);
    editor.value = state.asm[mode].source;
    problems.replaceChildren();
    showCurrent();
  }

  async function choosePreset(id) {
    const slot = state.asm[mode];
    const preset = (x) => state.programs.find((p) => p.id === x);
    const edited = slot.source !== preset(slot.preset)?.source;
    const accepted = !edited || (await confirmDialog({
      title: '¿Descartar tu programa?',
      text: `Cargar «${preset(id).title}» sustituirá lo que has escrito en el editor.`,
      accept: 'Descartar y cargar',
    }));
    if (!accepted) {
      presetSelect.value = slot.preset;
      return;
    }
    slot.preset = id;
    slot.source = preset(id).source;
    editor.value = slot.source;
    problems.replaceChildren();
    save();
    showCurrent();
  }

  // ---------------------------------------------------------------- Ensamblado
  async function load() {
    if (busy || !design || state.busy) return;
    busy = loadButton.disabled = true;
    setAuto(false);
    const source = editor.value;
    const memory = target;
    try {
      await enqueue(async () => {
        const r = await api.post('/bram/load', { memory, mode, source, bram: state.watched });
        grid.forget();
        listing = { memory, words: r.words, source };
        showListing();
        setSim(r.state);
        editor.setMarks([]);
        problems.replaceChildren(h('li', { class: 'loaded' }, icon('check'), `${integer(r.words.length)} palabras cargadas en ${memory}. El diseño vuelve al ciclo 0: avanza el reloj para ejecutarlo.`));
      });
    } catch (e) {
      if (e instanceof api.ApiError && e.status !== 409) {
        const list = e.diagnostics.length ? e.diagnostics : [{ severity: 'error', stage: 'asm', code: 'BRAM', message: e.message, line: null, col: null }];
        editor.setMarks(list);
        problems.replaceChildren(...list.map((d) => diagnosticItem(d, (x) => editor.goTo(x.line, x.col ?? 1))));
      } else reportFailure(e, load);
    } finally {
      busy = loadButton.disabled = false;
    }
  }

  // ---------------------------------------------------------------- Listado
  /** Contenido actual de la memoria elegida, sin haber cargado nada desde aquí. */
  async function loadListing() {
    if (!design || !target) return;
    const memory = target;
    try {
      const { memory: m } = await enqueue(() => api.get('/sim/state', { bram: memory }));
      if (memory !== target || !m) return;
      listing = { memory, words: m.words.map((hex, i) => ({ hex, asm: m.asm?.[i] ?? null })), source: null };
      showListing();
    } catch (e) {
      reportFailure(e, loadListing);
    }
  }

  function showListing() {
    const { memory, words } = listing;
    const used = Math.min(MAX_ROWS, words.findLastIndex((w) => /[^0]/.test(w.hex)) + 1);
    const visible = words.slice(0, Math.max(used, Math.min(8, words.length)));
    const bytes = shape(memory)?.width === 32 ? 4 : 1;
    rows = visible.map((w, i) =>
      h('tr', {}, h('td', {}, (i * bytes).toString(16).toUpperCase().padStart(3, '0')), h('td', {}, w.hex.toUpperCase()), h('td', { class: 'asm', title: w.asm ?? '' }, w.asm ?? '')),
    );
    listBody.replaceChildren(...rows);
    listTable.classList.toggle('plain', words[0]?.asm == null);
    listTitle.textContent = `${words[0]?.asm == null ? 'Contenido de' : 'Programa en'} ${memory}`;
    const total = shape(memory).depth;
    listNote.textContent = visible.length < total ? `el resto, hasta ${integer(total)} palabras, a 0` : '';
    current = -1;
    showCurrent();
  }

  /** Señala la instrucción del PC en el listado y, si el código es el cargado, en el editor. */
  function showCurrent() {
    const core = state.sim?.softcore;
    const index = core && listing?.memory === core.imem ? core.pc >>> 2 : -1;
    if (index !== current) {
      rows[current]?.classList.remove('pc');
      rows[index]?.classList.add('pc');
      current = index;
      const row = rows[index];
      if (row) {
        const [top, bottom] = [row.offsetTop - 24, row.offsetTop + row.offsetHeight];
        if (top < listScroll.scrollTop) listScroll.scrollTop = top;
        else if (bottom > listScroll.scrollTop + listScroll.clientHeight) listScroll.scrollTop = bottom - listScroll.clientHeight / 2;
      }
    }
    editor.setExecLine((listing?.source === editor.value && listing?.words[index]?.line) || 0);
  }

  // ---------------------------------------------------------------- Diseño y simulación
  function loadDesign() {
    const r = state.report;
    if (r === design) return;
    design = r;
    listing = null;
    rows = [];
    current = -1;
    listBody.replaceChildren();
    grid.forget();
    const names = r?.memories.map((m) => m.name) ?? [];
    showEmpty(names.length === 0);
    if (!names.length) {
      state.watched = null;
      return;
    }
    const pick = (...wanted) => wanted.find((n) => names.includes(n)) ?? names[0];
    target = pick(r.softcore?.imem, target);
    state.watched = pick(r.softcore?.dmem, state.watched);
    const options = (chosen) => r.memories.map((m) => h('option', { value: m.name, selected: m.name === chosen, title: `${integer(m.depth)} × ${m.width} bits` }, m.name));
    memorySelect.replaceChildren(...options(target));
    watch.replaceChildren(...options(state.watched));
    chooseMode(r.softcore?.isa ?? 'hex');
    if (!panel.hidden) loadListing();
  }

  function showEmpty(empty) {
    tools.hidden = body.hidden = empty;
    message.hidden = !empty;
    if (!empty) return;
    const cpu = (id, text, primary) => h('button', { type: 'button', class: `btn${primary ? ' primary' : ''}`, onclick: () => loadExample(id) }, text);
    message.replaceChildren(
      design
        ? emptyState('memory', 'Este diseño no usa memoria BRAM', 'Una BRAM es un bloque de memoria dedicado del chip. Los procesadores de ejemplo la usan para el programa, los registros y los datos: carga uno y escribe tu propio ensamblador.',
          cpu('05_mini_mips32', 'Cargar Mini-MIPS32', true), cpu('06_mini_arm32', 'Cargar Mini-ARM32', false))
        : emptyState('memory', 'No hay memorias que programar', 'Sintetiza primero un diseño con memorias, como los procesadores de los ejemplos 5 y 6.',
          h('button', { type: 'button', class: 'btn primary', onclick: synthesize }, 'Sintetizar y enrutar')),
    );
  }

  function receive() {
    if (panel.hidden || !design) return;
    showCurrent();
    const m = state.sim?.memory;
    if (m) grid.show(m, state.sim.cycle);
  }

  on('design', loadDesign);
  on('sim', receive);
  showEmpty(true);

  return {
    panel,
    options: () => (state.watched ? { bram: state.watched } : {}),
    show() {
      if (state.watched) watch.value = state.watched;
      if (design?.memories.length && !listing) loadListing();
      receive();
    },
  };
}
