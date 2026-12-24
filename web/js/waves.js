// Pestaña «Analizador lógico».

import { vcdUrl } from './api.js';
import { synthesize } from './design.js';
import { refresh, step } from './sim.js';
import { on, state } from './store.js';
import { drawRuler, drawWaves } from './waves-draw.js';
import { changeAt, format, FORMATS } from './waves-format.js';
import { emptyState, fitCanvas, frame, h, icon, integer, setText, toggle, wheelZooms } from './ui.js';

const MAX_SAMPLES = 1024;
const DEFAULT_SHOWN = 40;
const RULER = 26;
const [MIN_PX, MAX_PX, START_PX] = [0.4, 160, 34];

export function wavesView() {
  /** Todas las señales del diseño: `{ index, name, width, clock, shown, format, signal }`. */
  let signals = [];
  let rows = [];
  let design = null;
  let choosing = false;
  /** Ventana capturada: primer ciclo y número de muestras. */
  let first = 0;
  let count = 0;
  const view = { start: 0, px: START_PX };
  /** Ciclo elegido; `null` = pegado al último ciclo. */
  let cursor = null;
  let marker = null;
  let following = true;

  const last = () => first + count - 1;
  const at = () => (count ? (cursor ?? last()) : null);

  // ---------------------------------------------------------------- Estructura
  const filter = h('input', { type: 'search', class: 'small-field', placeholder: 'Filtrar señales', 'aria-label': 'Filtrar señales', oninput: () => showRows() });
  const chooser = toggle('Señales', false, (v) => {
    choosing = v;
    showRows();
  }, { title: 'Muestra también las señales ocultas para elegirlas con su casilla' });
  const markerButton = h('button', { type: 'button', class: 'btn small', title: 'Fija el marcador B en el cursor (también Mayús + clic). Otra vez, lo quita.', onclick: () => setMarker(marker === null ? at() : null) }, 'Marcador B');
  const readout = h('span', { class: 'mono wv-readout' });
  const vcd = h('a', { class: 'btn small', download: '', title: 'Volcado para GTKWave con los últimos ciclos capturados' }, icon('download'), 'Descargar .vcd');
  const tools = h(
    'div',
    { class: 'toolbar' },
    filter, chooser, markerButton, readout,
    h(
      'div',
      { class: 'group push', role: 'group', 'aria-label': 'Zoom' },
      h('button', { type: 'button', class: 'btn small square', 'aria-label': 'Alejar', title: 'Alejar (− o Ctrl + rueda)', onclick: () => zoom(1 / 1.4) }, icon('minus')),
      h('button', { type: 'button', class: 'btn small square', 'aria-label': 'Ver todo', title: 'Ver todos los ciclos', onclick: () => fit() }, icon('fit')),
      h('button', { type: 'button', class: 'btn small square', 'aria-label': 'Acercar', title: 'Acercar (+ o Ctrl + rueda)', onclick: () => zoom(1.4) }, icon('plus')),
    ),
    vcd,
  );
  const ruler = h('canvas', { class: 'wv-ruler', title: 'Arrastra para desplazarte', 'aria-hidden': 'true' });
  const valueHead = h('span', {}, 'Valor');
  const list = h('ul', { class: 'wv-list', 'aria-label': 'Señales' });
  const canvas = h('canvas', {
    class: 'wv-canvas', tabIndex: 0, role: 'application',
    'aria-label': 'Ondas. Flechas: mover el cursor un ciclo, con Mayús diez. Inicio y Fin: extremos. Más y menos: zoom.',
  });
  const scroller = h('div', { class: 'wv-body' }, list, canvas);
  const spacer = h('div');
  const pan = h('div', { class: 'wv-pan', tabIndex: -1 }, spacer);
  const waves = h(
    'div',
    { class: 'wv' },
    h('div', { class: 'wv-head' }, h('span', {}, 'Señal'), valueHead),
    ruler, scroller, h('div', { class: 'wv-corner' }), pan,
  );
  const note = h('p', { class: 'wv-note' }, 'Solo aparecen las señales que existen tras la síntesis: el optimizador elimina o absorbe en LUT las demás.');
  const noClock = emptyState('wave', 'Aún no hay ondas', 'El analizador guarda una muestra por ciclo. Avanza el reloj para ver cómo cambian las señales.',
    h('button', { type: 'button', class: 'btn primary', onclick: () => step(20) }, 'Avanzar 20 ciclos'));
  const noDesign = emptyState('wave', 'No hay señales que observar', 'Sintetiza un diseño y avanza el reloj para capturar sus señales.',
    h('button', { type: 'button', class: 'btn primary', onclick: synthesize }, 'Sintetizar y enrutar'));
  const panel = h('div', { class: 'panel' }, tools, waves, note, noClock, noDesign);

  // ---------------------------------------------------------------- Lista de señales
  function loadDesign() {
    const r = state.report;
    if (r && r !== design) {
      const previous = design?.name === r.name ? new Map(signals.map((s) => [s.name, s])) : new Map();
      const clocks = clockPorts(r);
      signals = r.signals.map((s, index) => ({
        index, name: s.name, width: s.width, clock: clocks.has(s.name),
        shown: previous.get(s.name)?.shown ?? index < DEFAULT_SHOWN,
        format: previous.get(s.name)?.format ?? 'hex', signal: null,
      }));
      if (design?.name !== r.name) filter.value = '';
      cursor = marker = null;
      following = true;
      view.px = START_PX;
      design = r;
      count = 0;
      vcd.href = vcdUrl();
      showRows();
    }
    showEmpty();
  }

  function showEmpty() {
    noDesign.hidden = state.report !== null;
    const idle = state.report !== null && (state.sim?.cycle ?? 0) === 0;
    noClock.hidden = !idle;
    tools.hidden = waves.hidden = note.hidden = state.report === null || idle;
  }

  function showRows() {
    const text = filter.value.trim().toLowerCase();
    rows = signals.filter((s) => (s.shown || choosing) && s.name.toLowerCase().includes(text));
    chooser.textContent = `Señales ${signals.filter((s) => s.shown).length}/${signals.length}`;
    const shared = sharedPrefixes(rows.map((s) => s.name));
    list.replaceChildren(...rows.map((s) => signalRow(s, shared.get(s.name))));
    if (!rows.length) list.append(h('li', { class: 'wv-none' }, text ? 'Ninguna señal coincide' : 'Ninguna señal visible'));
    showValues();
    paint();
  }

  /** `shared`: letras del nombre que tiene en común con otra señal; si no cabe, son las que se recortan. */
  function signalRow(s, shared) {
    s.value = h('span', { class: 'mono ellipsis value' });
    const check = h('input', {
      type: 'checkbox', checked: s.shown, 'aria-label': `Mostrar ${s.name}`, title: s.shown ? 'Ocultar' : 'Mostrar',
      onchange: () => {
        s.shown = check.checked;
        showRows();
        if (s.shown) refresh();
      },
    });
    const kind =
      s.width > 1
        ? h('select', {
          class: 'wv-format', 'aria-label': `Formato de ${s.name}`,
          onchange: (e) => {
            s.format = e.target.value;
            showValues();
            paint();
          },
        }, Object.entries(FORMATS).map(([value, name]) => h('option', { value, selected: value === s.format }, name)))
        : h('span');
    const name = s.width > 1 ? `${s.name}[${s.width - 1}:0]` : s.name;
    const parts = [name.slice(0, shared), name.slice(shared)].filter(Boolean).map((t) => h('span', { class: 'ellipsis' }, t));
    return h('li', { class: s.shown ? '' : 'off' }, check, h('span', { class: 'mono name', title: name }, parts), kind, s.value);
  }

  function showValues() {
    const cycle = at();
    setText(valueHead, cycle === null ? 'Valor' : `Ciclo ${integer(cycle)}`);
    for (const s of rows) {
      const changes = s.signal?.changes;
      const text = s.clock ? 'reloj' : cycle === null || !changes?.length || !s.shown ? '' : format(changes[changeAt(changes, cycle - first)][1], s.width, s.format);
      setText(s.value, text);
      s.value.title = text;
    }
    markerButton.setAttribute('aria-pressed', String(marker !== null));
    setText(readout, marker === null || cycle === null ? '' : `Δ ${integer(cycle - marker)} ciclos`);
  }

  // ---------------------------------------------------------------- Ventana de tiempo
  const width = () => canvas.clientWidth;
  function clampView() {
    const most = Math.max(first, first + count - width() / view.px);
    if (following) view.start = most;
    view.start = Math.min(Math.max(view.start, first), most);
  }
  function moveView(start) {
    view.start = start;
    following = start >= first + count - width() / view.px - 0.5;
    paint();
  }
  function zoom(factor, x = width() / 2) {
    const centre = view.start + x / view.px;
    view.px = Math.min(MAX_PX, Math.max(MIN_PX, view.px * factor));
    moveView(centre - x / view.px);
  }
  function fit() {
    view.px = Math.min(MAX_PX, Math.max(MIN_PX, width() / Math.max(1, count)));
    following = true;
    paint();
  }
  function setCursor(cycle) {
    const c = Math.min(Math.max(Math.round(cycle), first), last());
    cursor = c === last() ? null : c;
    if (cursor === null) following = true;
    const visible = width() / view.px;
    if (c < view.start) moveView(c);
    else if (c + 1 > view.start + visible) moveView(c + 1 - visible);
    showValues();
    paint();
  }
  function setMarker(cycle) {
    marker = cycle;
    showValues();
    paint();
  }

  const paint = frame(() => {
    const [w, hh] = [width(), scroller.clientHeight];
    if (panel.hidden || waves.hidden || w === 0) return;
    canvas.style.height = `${hh}px`;
    ruler.style.width = `${w}px`;
    clampView();
    drawWaves(fitCanvas(canvas, w, hh), w, hh, { lines: rows, first, count, view, scrollTop: scroller.scrollTop, cursor: at(), marker });
    drawRuler(fitCanvas(ruler, w, RULER), w, RULER, { view, cursor: at(), marker });
    spacer.style.width = `${count * view.px}px`;
    const left = Math.round((view.start - first) * view.px);
    if (Math.abs(pan.scrollLeft - left) > 1) pan.scrollLeft = left;
  });
  new ResizeObserver(paint).observe(scroller);
  scroller.addEventListener('scroll', paint, { passive: true });
  pan.addEventListener('scroll', () => {
    // Ignora el eco de haber movido la barra desde `paint`.
    if (Math.abs(pan.scrollLeft - (view.start - first) * view.px) > 2) moveView(first + pan.scrollLeft / view.px);
  }, { passive: true });

  // ---------------------------------------------------------------- Puntero y teclado
  const cycleAt = (e) => Math.floor(view.start + (e.clientX - canvas.getBoundingClientRect().left) / view.px);
  canvas.addEventListener('pointerdown', (e) => {
    if (e.button !== 0 || !count) return;
    if (e.shiftKey) {
      setMarker(Math.min(Math.max(cycleAt(e), first), last()));
      return;
    }
    canvas.setPointerCapture(e.pointerId);
    setCursor(cycleAt(e));
  });
  canvas.addEventListener('pointermove', (e) => canvas.hasPointerCapture(e.pointerId) && setCursor(cycleAt(e)));
  ruler.addEventListener('pointerdown', (e) => {
    const from = { x: e.clientX, start: view.start };
    ruler.setPointerCapture(e.pointerId);
    ruler.onpointermove = (ev) => moveView(from.start - (ev.clientX - from.x) / view.px);
    ruler.onlostpointercapture = () => {
      ruler.onpointermove = null;
    };
  });
  for (const target of [canvas, ruler]) {
    target.addEventListener('wheel', (e) => {
      if (!wheelZooms(e)) return;
      e.preventDefault();
      const delta = e.shiftKey ? e.deltaX || e.deltaY : e.deltaX;
      if (Math.abs(delta) > 0 && (e.shiftKey || Math.abs(e.deltaX) > Math.abs(e.deltaY))) moveView(view.start + delta / view.px);
      else zoom(Math.exp(-Math.max(-100, Math.min(100, e.deltaY)) * 0.003), e.clientX - canvas.getBoundingClientRect().left);
    }, { passive: false });
  }
  canvas.addEventListener('keydown', (e) => {
    if (!count) return;
    const jump = e.shiftKey ? 10 : 1;
    if (e.key === 'ArrowLeft') setCursor(at() - jump);
    else if (e.key === 'ArrowRight') setCursor(at() + jump);
    else if (e.key === 'Home') setCursor(first);
    else if (e.key === 'End') setCursor(last());
    else if (e.key === '+' || e.key === '=') zoom(1.4);
    else if (e.key === '-') zoom(1 / 1.4);
    else return;
    e.preventDefault();
  });

  // ---------------------------------------------------------------- Datos
  function receive() {
    const { waves: data } = state.sim ?? {};
    if (!data || panel.hidden) return;
    first = data.cycles[0] ?? 0;
    count = data.cycles.length;
    const byIndex = new Map(data.signals.map((s) => [s.index, s]));
    for (const s of signals) s.signal = byIndex.get(s.index) ?? null;
    if (cursor !== null && cursor < first) cursor = first;
    if (cursor !== null && cursor >= last()) cursor = null;
    if (marker !== null && (marker < first || marker > last())) marker = null;
    showValues();
    paint();
  }
  on('design', loadDesign);
  on('sim', () => {
    showEmpty();
    receive();
  });
  loadDesign();

  return {
    panel,
    options() {
      const wanted = signals.filter((s) => s.shown).map((s) => s.index);
      // Con el reloj en marcha basta lo que cabe en pantalla, salvo que se esté mirando hacia atrás.
      const live = state.auto && following && cursor === null && marker === null;
      const samples = live ? Math.min(MAX_SAMPLES, Math.ceil(Math.max(width(), 600) / view.px) + 2) : MAX_SAMPLES;
      return { samples, signals: wanted.join(',') };
    },
    show() {
      showEmpty();
      paint();
    },
  };
}

/** Puertos que mueve el reloj de la placa: los del pin CLK o, si no hay, los relojes sin mando asignado. */
function clockPorts(r) {
  const onPin = r.pins.filter((p) => p.pin === 'CLK').map((p) => p.port);
  if (onPin.length) return new Set(onPin);
  const bound = new Set(r.pins.map((p) => p.port));
  const inputs = new Set(r.floorplan.ios.filter((io) => io.dir === 'input' && !bound.has(io.port)).map((io) => io.port));
  return new Set(r.floorplan.dffs.map((d) => d.clk).filter((net) => inputs.has(net)));
}

const MIN_SHARED = 6;

/** Nombre → longitud del prefijo que comparte con el más parecido de los demás; 0 si es corto. */
function sharedPrefixes(names) {
  const sorted = [...names].sort();
  const common = (a = '', b = '') => {
    let n = 0;
    while (n < a.length && a[n] === b[n]) n++;
    // Un número no se parte: `dato_1|2` se leería como la palabra 2.
    while (n > 0 && /\d/.test(a[n - 1])) n--;
    return n;
  };
  return new Map(sorted.map((name, i) => {
    const n = Math.max(common(name, sorted[i - 1]), common(name, sorted[i + 1]));
    return [name, n < MIN_SHARED ? 0 : n];
  }));
}
