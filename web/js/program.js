// Pestaña «Programa BRAM»: ensamblador, listado con el PC y contenido de las memorias.

import * as api from './api.js';
import { diagnosticItem } from './diagnostics.js';
import { goToDiagnostic } from './sources.js';
import { dropProgram, loadExample, synthesize } from './design.js';
import { CodeEditor } from './editor.js';
import { wordAddress, MemoryGrid } from './memory-grid.js';
import { enqueue, refresh, reportFailure, setSim, stopClock } from './sim.js';
import { emit, on, save, state } from './store.js';
import { confirmDialog, dismissNotice, emptyState, h, icon, integer } from './ui.js';

const MODES = { mips: 'Mini-MIPS32', arm: 'Mini-ARM32', rv32i: 'Mini-RV32I', hex: 'Hex crudo' };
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
      showContents();
    },
  });
  const modeSelect = h('select', { class: 'small-field', 'aria-label': 'Modo', onchange: () => {
    chooseMode(modeSelect.value);
    if (mode === 'hex') showContents();
  } });
  const presetSelect = h('select', { class: 'small-field', 'aria-label': 'Programa de ejemplo', title: 'Programa de ejemplo', onchange: () => choosePreset(presetSelect.value) });
  const readButton = h('button', { type: 'button', class: 'btn small', title: 'Sustituye el texto del editor por lo que contiene ahora la memoria', onclick: readContents }, 'Traer contenido actual');
  const loadButton = h('button', { type: 'button', class: 'btn small primary push', title: 'Ctrl+Intro en el editor', onclick: load });
  const editor = new CodeEditor({
    language: 'hex', label: 'Programa', hint: 'Ctrl+Intro: cargar en BRAM', onSubmit: load,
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
  const tools = h('div', { class: 'toolbar' }, h('label', { class: 'field' }, h('span', { class: 'muted' }, 'Memoria'), memorySelect), modeSelect, presetSelect, readButton, loadButton);
  const message = h('div', { class: 'panel', hidden: true });
  /** Memorias del diseño que la síntesis ha hecho con registros y por eso no se pueden elegir aquí. */
  const registers = h('details', { class: 'as-registers', hidden: true });
  const panel = h('div', { class: 'panel' }, tools, registers, body, message);

  // ---------------------------------------------------------------- Selección
  const shape = (name) => design?.memories.find((m) => m.name === name);
  const presets = () => state.programs.filter((p) => p.isa === mode);

  function chooseMode(wanted) {
    const wide = shape(target)?.width === 32;
    mode = wide ? wanted : 'hex';
    modeSelect.replaceChildren(...Object.entries(MODES).map(([id, name]) => h('option', { value: id, disabled: id !== 'hex' && !wide, selected: id === mode }, name)));
    modeSelect.title = wide ? '' : 'Los programas en ensamblador necesitan una memoria de 32 bits';
    const [first] = presets();
    state.asm[mode] ??= { source: first?.source ?? '', preset: first?.id ?? null };
    loadButton.replaceChildren(icon('memory'), mode === 'hex' ? 'Cargar en BRAM' : 'Ensamblar y cargar en BRAM');
    readButton.hidden = mode !== 'hex';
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

  // ---------------------------------------------------------------- Hexadecimal
  /** El texto hexadecimal es del usuario, no el que se rellenó a partir de una memoria. */
  const hexEdited = () => state.asm.hex.source.trim() !== '' && state.asm.hex.source !== state.asm.hex.filled;

  function fillHex(memory) {
    const text = hexText(memory, state.sim?.cycle ?? 0);
    Object.assign(state.asm.hex, { source: text, filled: text });
    editor.value = text;
    problems.replaceChildren();
    save();
    showCurrent();
  }

  async function readContents() {
    const accepted = !hexEdited() || (await confirmDialog({
      title: '¿Descartar tus datos?',
      text: `El contenido actual de «${target}» sustituirá lo que has escrito en el editor.`,
      accept: 'Descartar y traer',
    }));
    if (!accepted) return;
    state.asm.hex.source = '';
    await showContents();
  }

  // ---------------------------------------------------------------- Ensamblado
  async function load() {
    if (busy || !design || state.busy) return;
    busy = loadButton.disabled = true;
    stopClock();
    const source = editor.value;
    const memory = target;
    try {
      await enqueue(async () => {
        const r = await api.post('/bram/load', { memory, mode, source, bram: state.watched });
        grid.forget();
        const { width, depth } = shape(memory);
        state.program = { memory, width, depth, mode, source, design: design.design };
        state.programWords = r.words;
        dismissNotice('program');
        save();
        listing = { memory, words: r.words, source };
        showListing();
        setSim(r.state);
        editor.setMarks([]);
        problems.replaceChildren(h('li', { class: 'loaded' }, icon('check'), `${r.words.length === 1 ? '1 palabra cargada' : `${integer(r.words.length)} palabras cargadas`} en ${memory}${r.words.length < shape(memory).depth ? ' y el resto a 0' : ''}. El diseño vuelve al ciclo 0: avanza el reloj para ejecutarlo.`));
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
  /** Muestra el contenido actual de la memoria elegida; en hexadecimal, también en el editor si está sin tocar. */
  async function showContents() {
    if (!design || !target) return;
    const memory = target;
    try {
      const { memory: m } = await enqueue(() => api.get('/sim/state', { bram: memory }));
      if (memory !== target || !m) return;
      // Si es el programa que se cargó, cada palabra conserva su línea del código.
      const loaded = state.program?.memory === memory ? state.programWords : null;
      const line = (hex, i) => (loaded?.[i]?.hex === hex ? loaded[i].line : null);
      listing = { memory, words: m.words.map((hex, i) => ({ hex, asm: m.asm?.[i] ?? null, line: line(hex, i) })), source: loaded && state.program.source };
      showListing();
      if (mode === 'hex' && !hexEdited()) fillHex(m);
    } catch (e) {
      reportFailure(e, showContents);
    }
  }

  function showListing() {
    const { memory, words } = listing;
    const used = Math.min(MAX_ROWS, words.findLastIndex((w) => /[^0]/.test(w.hex)) + 1);
    const visible = words.slice(0, Math.max(used, Math.min(8, words.length)));
    rows = visible.map((w, i) =>
      h('tr', {}, h('td', {}, wordAddress(i, shape(memory).width)), h('td', {}, w.hex.toUpperCase()), h('td', { class: 'asm' }, w.asm ?? '')),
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
    editor.setExecLine((listing?.source === editor.value && state.program?.mode === mode && listing?.words[index]?.line) || 0);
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
    showRegisters(names.length === 0);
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
    if (!panel.hidden) showContents();
  }

  const converted = () => (design?.diagnostics ?? []).filter((d) => d.code === 'MEM_AS_REGS');

  function showRegisters(open) {
    const notes = converted();
    registers.hidden = notes.length === 0;
    registers.open = open;
    registers.replaceChildren(
      h('summary', {}, open ? 'Por qué las memorias de este diseño no usan BRAM' : 'Falta alguna memoria: la síntesis la ha hecho con registros, no con BRAM. Ver por qué'),
      h('ul', {}, notes.map((d) => diagnosticItem(d, state.netlist ? null : goToDiagnostic))),
    );
  }

  function showEmpty(empty) {
    tools.hidden = body.hidden = empty;
    message.hidden = !empty;
    if (!empty) return;
    if (converted().length > 0) {
      const toWaves = () => {
        state.centreTab = 'waves';
        emit('tab');
      };
      message.replaceChildren(
        emptyState('memory', 'Las memorias de este diseño son registros', 'No hay ningún bloque BRAM que programar ni que mostrar aquí. Cada palabra es un grupo de biestables: la verás como una señal más, con su índice, en el analizador lógico.',
          h('button', { type: 'button', class: 'btn primary', onclick: toWaves }, 'Abrir el analizador lógico')),
      );
      return;
    }
    const cpu = (id, text, primary) => h('button', { type: 'button', class: `btn${primary ? ' primary' : ''}`, onclick: () => loadExample(id) }, text);
    message.replaceChildren(
      design
        ? emptyState('memory', 'Este diseño no usa memoria BRAM', 'Una BRAM es un bloque de memoria dedicado del chip. Los procesadores de ejemplo la usan para el programa, los registros y los datos: carga uno y escribe tu propio ensamblador.',
          cpu('05_mini_mips32', 'Cargar Mini-MIPS32', true), cpu('06_mini_arm32', 'Cargar Mini-ARM32', false), cpu('10_mini_rv32i', 'Cargar Mini-RV32I', false))
        : emptyState('memory', 'No hay memorias que programar', 'Sintetiza primero un diseño con memorias, como los procesadores de los ejemplos 5, 6 y 10.',
          h('button', { type: 'button', class: 'btn primary', onclick: synthesize }, 'Sintetizar y enrutar')),
    );
  }

  function receive() {
    if (panel.hidden || !design) return;
    showCurrent();
    const m = state.sim?.memory;
    if (m) grid.show(m, state.sim.cycle);
  }

  /** Tras sintetizar: el programa cargado antes sigue en su memoria. */
  function showRestored() {
    if (!state.programWords || shape(state.program.memory) === undefined) return;
    problems.replaceChildren(h('li', { class: 'loaded' }, icon('check'),
      h('span', {}, `Tu programa se ha vuelto a cargar en ${state.program.memory} después de sintetizar. `,
        h('button', { type: 'button', class: 'link', onclick: dropProgram }, 'Usar el contenido del diseño'))));
  }

  on('design', loadDesign);
  on('program', showRestored);
  on('sim', receive);
  showEmpty(true);

  return {
    panel,
    options: () => (state.watched ? { bram: state.watched } : {}),
    show() {
      if (state.watched) watch.value = state.watched;
      if (design?.memories.length && !listing) showContents();
      receive();
    },
  };
}

/** Contenido de una memoria como texto que se puede editar y volver a cargar; sin los ceros del final. */
function hexText({ name, width, words, asm }, cycle) {
  const used = Math.max(1, words.findLastIndex((w) => /[^0]/.test(w)) + 1);
  const all = words.slice(0, used).map((w) => w.toUpperCase());
  const perLine = asm ? 1 : width > 16 ? 4 : width > 4 ? 8 : 16;
  const lines = [
    `// ${name} en el ciclo ${cycle}: ${words.length} palabras de ${width} bits en hexadecimal.`,
    '// Separa las palabras con espacios o saltos de línea; las que falten al final valdrán 0.',
  ];
  for (let i = 0; i < used; i += perLine) lines.push(all.slice(i, i + perLine).join(' ') + (asm ? `  // ${asm[i]}` : ''));
  return `${lines.join('\n')}\n`;
}
