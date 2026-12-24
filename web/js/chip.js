// Pestaña «Chip y floorplan»: lienzo con zoom, inspector y camino crítico.

import { ChipPainter, CONGESTION, DETAIL, OCCUPANCY } from './chip-draw.js';
import { ChipModel, portName } from './chip-model.js';
import { inspect } from './chip-inspector.js';
import { selectDevice, synthesize } from './design.js';
import { delayBar, pathKind, RESOURCES, slackRows, timingAlerts } from './report.js';
import { deviceById, on, state } from './store.js';
import {
  decimal, emptyState, faces, fitCanvas, frame, h, hideTooltip, icon, integer, percent, reducedMotion, showTooltip, Tabs, toggle, wheelZooms,
} from './ui.js';

const PULSE_MS = 420;
const DASH_MS = 900;

export function chipView() {
  const layers = { routes: true, congestion: false, critical: false, activity: true };
  let model = null;
  let painter = null;
  let view = null;
  let fitted = true;
  /** Vista automática del camino crítico, mientras el usuario no la mueva. */
  let framed = null;
  let selection = null;
  let hover = null;
  let focusStep = 0;
  let pulseAt = -Infinity;
  let running = false;
  let shownReport = null;
  /** El usuario prefiere ver el diseño anterior aunque el último no quepa. */
  let ignoreOverflow = false;

  // ---------------------------------------------------------------- Estructura
  const base = h('canvas', { class: 'chip-layer', 'aria-hidden': 'true' });
  const overlay = h('canvas', {
    class: 'chip-layer', tabIndex: 0, role: 'application',
    'aria-label': 'Plano del chip. Flechas: mover la selección. Más y menos: zoom. Cero: encajar.',
  });
  const stage = h('div', { class: 'chip-stage' }, base, overlay);
  const inspector = h('div', { class: 'panel chip-info' });
  const pathPanel = h('div', { class: 'panel chip-info' });
  const sideTabs = new Tabs(
    'Detalle del chip',
    [
      { id: 'inspector', label: 'Inspector', panel: inspector },
      { id: 'path', label: 'Tiempos (STA)', panel: pathPanel },
    ],
    () => {},
  );
  const legend = h('div', { class: 'legend' });
  const dffKey = faces('DFF', 'DFF (al acercar)');
  sideTabs.select('inspector');
  const body = h('div', { class: 'chip-body' }, h('div', { class: 'chip-main' }, stage, legend), h('div', { class: 'chip-side' }, sideTabs.list, inspector, pathPanel));
  const message = h('div', { class: 'panel', hidden: true });

  const layerToggle = (key, label, title) =>
    toggle(label, layers[key], (v) => {
      layers[key] = v;
      if (key === 'critical') {
        if (v) sideTabs.select('path');
        framePath(v);
      }
      showLegend();
      paint();
      animate();
    }, { title });
  const criticalToggle = layerToggle('critical', 'Camino crítico (STA)', 'El camino combinacional más lento, el que limita la frecuencia');
  const tools = h(
    'div',
    { class: 'toolbar' },
    layerToggle('routes', 'Cables enrutados', 'Todas las conexiones, por los canales entre bloques'),
    layerToggle('congestion', 'Mapa de congestión', 'Ocupación de las pistas de cada canal'),
    criticalToggle,
    layerToggle('activity', 'Actividad', 'Celdas cuya salida cambió en el último ciclo'),
    h(
      'div',
      { class: 'group push', role: 'group', 'aria-label': 'Zoom' },
      h('button', { type: 'button', class: 'btn small square', 'aria-label': 'Alejar', title: 'Alejar (− o Ctrl + rueda)', onclick: () => zoom(1 / 1.3) }, icon('minus')),
      h('button', { type: 'button', class: 'btn small square', 'aria-label': 'Encajar', title: 'Encajar (0)', onclick: () => fit() }, icon('fit')),
      h('button', { type: 'button', class: 'btn small square', 'aria-label': 'Acercar', title: 'Acercar (+ o Ctrl + rueda)', onclick: () => zoom(1.3) }, icon('plus')),
    ),
  );
  const panel = h('div', { class: 'panel chip' }, tools, body, message);

  // ---------------------------------------------------------------- Dibujo
  const size = () => [stage.clientWidth, stage.clientHeight];

  const paintBase = frame(() => {
    const [w, hh] = size();
    if (!painter || w === 0 || hh === 0) return;
    if (fitted || !view) view = painter.fit(w, hh);
    dffKey.show(view.k < DETAIL ? 1 : 0);
    painter.drawBase(fitCanvas(base, w, hh), view, layers);
  });

  const paintOverlay = frame(() => {
    const [w, hh] = size();
    if (!painter || !view || w === 0) return;
    const now = performance.now();
    painter.drawOverlay(fitCanvas(overlay, w, hh), view, {
      activity: layers.activity && state.sim?.activity,
      pulse: reducedMotion.matches ? 0.6 : Math.max(0, 1 - (now - pulseAt) / PULSE_MS),
      selection, hover,
      critical: layers.critical,
      focusStep,
      dash: reducedMotion.matches ? 0 : (now % DASH_MS) / DASH_MS,
    });
  });

  const paint = () => {
    paintBase();
    paintOverlay();
  };

  /** Repinta la capa dinámica mientras haya algo en movimiento a la vista. */
  function animate() {
    if (running) return;
    running = true;
    const loop = () => {
      const moving = !reducedMotion.matches && (layers.critical || performance.now() - pulseAt < PULSE_MS + 50);
      paintOverlay();
      running = moving && painter !== null && !panel.hidden && !body.hidden;
      if (running) requestAnimationFrame(loop);
    };
    requestAnimationFrame(loop);
  }

  new ResizeObserver(paint).observe(stage);

  // ---------------------------------------------------------------- Zoom y selección
  function fit() {
    fitted = true;
    paint();
  }

  /** Al activar el camino crítico se acerca a él; al quitarlo se vuelve al chip entero. */
  function framePath(on) {
    if (on && fitted && painter?.badges.length) {
      view = painter.fitPath(...size());
      fitted = false;
      framed = view;
    } else if (!on && framed !== null && view === framed) {
      fitted = true;
    }
  }

  function zoom(factor, cx = stage.clientWidth / 2, cy = stage.clientHeight / 2) {
    if (!view) return;
    const k = Math.min(160, Math.max(5, view.k * factor));
    const f = k / view.k;
    view = { k, ox: cx - (cx - view.ox) * f, oy: cy - (cy - view.oy) * f };
    fitted = false;
    paint();
  }

  /** Lleva un punto del chip al centro si no se ve con claridad. */
  function reveal({ x, y }) {
    if (!view) return;
    const [w, hh] = size();
    const [sx, sy] = [(x + 0.5) * view.k + view.ox, (y + 0.5) * view.k + view.oy];
    if (sx > 30 && sy > 30 && sx < w - 30 && sy < hh - 30) return;
    view = { ...view, ox: w / 2 - (x + 0.5) * view.k, oy: hh / 2 - (y + 0.5) * view.k };
    fitted = false;
  }

  function select(at) {
    selection = at;
    showInspector();
    sideTabs.select('inspector');
    if (at) reveal(at);
    paint();
  }

  function focusOn(index) {
    const s = model.steps[index];
    focusStep = index + 1;
    selection = { x: s.x, y: s.y };
    if (!layers.critical) {
      layers.critical = true;
      criticalToggle.set(true);
    }
    showLegend();
    reveal(selection);
    showInspector();
    showPath();
    paint();
    animate();
  }

  // ---------------------------------------------------------------- Puntero y teclado
  const local = (e) => {
    const r = overlay.getBoundingClientRect();
    return [e.clientX - r.left, e.clientY - r.top];
  };
  let drag = null;
  overlay.addEventListener('pointerdown', (e) => {
    if (e.button !== 0 || !view) return;
    drag = { x: e.clientX, y: e.clientY, from: view, moved: false };
    overlay.setPointerCapture(e.pointerId);
  });
  overlay.addEventListener('pointermove', (e) => {
    if (!painter || !view) return;
    if (drag) {
      const [dx, dy] = [e.clientX - drag.x, e.clientY - drag.y];
      if (!drag.moved && Math.hypot(dx, dy) < 4) return;
      drag.moved = true;
      hideTooltip();
      view = { ...drag.from, ox: drag.from.ox + dx, oy: drag.from.oy + dy };
      fitted = false;
      paint();
      return;
    }
    const at = painter.hit(view, ...local(e));
    if (at?.x !== hover?.x || at?.y !== hover?.y) {
      hover = at;
      paintOverlay();
    }
    if (at) showTooltip(e.clientX, e.clientY, ...describe(at));
    else hideTooltip();
  });
  const release = (e) => {
    if (drag && !drag.moved && e.type === 'pointerup') select(painter.hit(view, ...local(e)));
    drag = null;
  };
  overlay.addEventListener('pointerup', release);
  overlay.addEventListener('pointercancel', release);
  overlay.addEventListener('pointerleave', () => {
    hover = null;
    hideTooltip();
    paintOverlay();
  });
  overlay.addEventListener('wheel', (e) => {
    if (!wheelZooms(e)) return;
    e.preventDefault();
    hideTooltip();
    zoom(Math.exp(-Math.max(-100, Math.min(100, e.deltaY)) * 0.0022), ...local(e));
  }, { passive: false });
  overlay.addEventListener('keydown', (e) => {
    if (!model) return;
    const move = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] }[e.key];
    if (move) {
      const from = selection ?? { x: 0, y: 1 };
      const to = { x: from.x + move[0], y: from.y + move[1] };
      if (model.kind(to.x, to.y)) select(to);
    } else if (e.key === '+' || e.key === '=') zoom(1.3);
    else if (e.key === '-') zoom(1 / 1.3);
    else if (e.key === '0') fit();
    else if (e.key === 'Escape') select(null);
    else return;
    e.preventDefault();
  });

  // ---------------------------------------------------------------- Textos
  function describe({ x, y }) {
    const t = model.at(x, y);
    const { luts, dffs, brams, dsps, ios } = model.plan;
    const kind = model.kind(x, y);
    if (kind === 'io') {
      const pads = t.ios.map((i) => `${ios[i].pin ?? 'sin pin'} ${ios[i].dir === 'input' ? '→' : '←'} ${portName(ios[i])}`);
      return [`E/S (${x}, ${y})`, pads.length ? pads : ['Sin usar']];
    }
    if (kind === 'bram') {
      const shared = model.dspColumns.has(x);
      return [`${shared ? 'BRAM y DSP' : 'BRAM'} (${x}, ${y})`, [
        t.bram === null ? (shared ? 'BRAM sin usar' : 'Sin usar') : `Memoria ${brams[t.bram].name}`,
        ...(shared ? [t.dsp === null ? 'DSP sin usar' : `DSP ${dsps[t.dsp].name}: ${dsps[t.dsp].a.length} × ${dsps[t.dsp].b.length} bits`] : []),
      ]];
    }
    if (!t.luts.length && !t.dffs.length) return [`CLB (${x}, ${y})`, ['Sin usar']];
    return [
      `CLB (${x}, ${y}): ${t.luts.length}/4 LUT4, ${t.dffs.length}/4 DFF`,
      [...t.luts.map((i) => `LUT ${luts[i].slot} → ${luts[i].output}`), ...t.dffs.map((i) => `DFF ${dffs[i].slot} → ${dffs[i].q}`)],
    ];
  }

  let liveValues = () => {};
  function showInspector() {
    liveValues = inspect(inspector, model, selection);
    liveValues();
  }

  function showPath() {
    const t = model.report.timing;
    if (!t.path.length) {
      pathPanel.replaceChildren(h('p', { class: 'muted' }, 'El diseño no tiene caminos que analizar.'), slackRows(t), ...timingAlerts(t));
      return;
    }
    const rows = t.path.map((s, i) =>
      h(
        'li',
        {},
        h(
          'button',
          { type: 'button', class: `step${focusStep === i + 1 ? ' current' : ''}`, 'aria-current': String(focusStep === i + 1), title: `${s.name} en (${s.x}, ${s.y})`, onclick: () => focusOn(i) },
          h('span', { class: 'n' }, String(i + 1)),
          h('span', { class: 'what ellipsis' }, h('b', {}, s.kind === 'IO' ? 'E/S' : s.kind), ` ${s.name}`),
          h('span', { class: 'at mono' }, decimal(s.arrival_ns, 2)),
          h('span', { class: 'parts mono' }, h('i', { class: 'swatch wire' }), `+${decimal(s.wire_ns, 2)}`, h('i', { class: 'swatch logic' }), `+${decimal(s.logic_ns, 2)}`),
        ),
      ),
    );
    const scroll = pathPanel.scrollTop;
    pathPanel.replaceChildren(
      slackRows(t),
      ...timingAlerts(t),
      h('div', { class: 'path-head' }, h('h4', {}, 'Camino crítico'), h('span', { class: 'muted' }, `${decimal(t.critical_path_ns, 2)} ns · ${pathKind(t)}`)),
      delayBar(t),
      h('div', { class: 'path-cols muted' }, h('span', {}, 'Paso'), h('span', {}, 'Acumulado, ns')),
      h('ol', { class: 'steps' }, rows),
    );
    pathPanel.scrollTop = scroll;
  }

  function showLegend() {
    const ramp = (colours, from, to, name) =>
      h('span', { class: 'key' }, `${name} ${from}`, h('span', { class: 'ramp' }, colours.map((c) => h('i', { style: { background: c } }))), to);
    const count = (kind) => {
      const r = state.report?.utilization.find((u) => u.kind === kind);
      return r ? `${integer(r.used)}/${integer(r.available)}` : '';
    };
    const mark = (cls, text) => h('span', { class: 'key' }, h('i', { class: `mark ${cls}` }), text);
    legend.replaceChildren(
      ...[
        ramp(OCCUPANCY, '0', '4', 'LUT4 por CLB'),
        mark('dff', dffKey),
        mark('bram', `BRAM ${count('BRAM')}`),
        state.report?.device.dsp > 0 && mark('dsp', `DSP ${count('DSP')}`),
        model?.carries.size > 0 && h('span', { class: 'key' }, `Acarreo ${integer(model.carries.size)} bits`),
        mark('in', 'Entrada'),
        mark('out', 'Salida'),
        layers.activity && mark('active', 'Cambió en el último ciclo'),
        layers.congestion && ramp(CONGESTION, '0', '100 %', 'Pistas ocupadas'),
        layers.critical && mark('critical', 'Camino crítico'),
      ].filter(Boolean),
    );
  }

  // ---------------------------------------------------------------- Estados
  function overflowMessage({ utilization, deviceId, suggested }) {
    const fits = deviceById(suggested);
    const device = deviceById(deviceId);
    const rows = utilization.map((r) =>
      h(
        'tr',
        { class: r.overflow ? 'over' : '' },
        h('th', { scope: 'row' }, RESOURCES[r.kind]),
        h('td', {}, integer(r.used)),
        h('td', {}, integer(r.available)),
        h('td', {}, percent(r.percent)),
        h('td', {}, r.overflow ? `faltan ${integer(r.used - r.available)}` : 'cabe'),
      ),
    );
    const node = emptyState(
      'error',
      `El diseño no cabe en ${device.name}`,
      fits ? `No hay floorplan que mostrar: faltan recursos en el chip elegido. ${fits.name} es el más pequeño con sitio suficiente.` : 'No cabe en ninguno de los tres chips: reduce el diseño.',
      fits && h('button', { type: 'button', class: 'btn primary', onclick: () => selectDevice(fits.id) }, `Cambiar a ${fits.name}`),
      state.report && h('button', {
        type: 'button', class: 'btn',
        onclick: () => {
          ignoreOverflow = true;
          update();
        },
      }, `Ver el diseño anterior (${state.report.name})`),
    );
    node.classList.add('overflow');
    node.querySelector('p').after(
      h(
        'table',
        { class: 'data' },
        h('thead', {}, h('tr', {}, ['Recurso', 'Necesita', 'Disponible', 'Ocupación', ''].map((t) => h('th', { scope: 'col' }, t)))),
        h('tbody', {}, rows),
      ),
    );
    return node;
  }

  function update() {
    let blocked = null;
    if (state.failure?.utilization && !ignoreOverflow) blocked = overflowMessage(state.failure);
    else if (!state.report) {
      blocked = state.failure
        ? emptyState('error', 'La síntesis ha fallado', 'Corrige los errores señalados en el editor y vuelve a sintetizar.')
        : emptyState('chip', state.busy ? 'Sintetizando…' : 'Todavía no hay floorplan', 'Aquí aparecerá el chip con cada LUT, registro y memoria en su sitio.',
          !state.busy && h('button', { type: 'button', class: 'btn primary', onclick: synthesize }, 'Sintetizar y enrutar'));
    }
    tools.hidden = body.hidden = blocked !== null;
    message.hidden = blocked === null;
    message.replaceChildren(...(blocked ? [blocked] : []));
    if (blocked || state.report === shownReport) return;

    shownReport = state.report;
    const sameChip = model?.device.id === state.report.device.id;
    model = new ChipModel(state.report);
    painter = new ChipPainter(model);
    if (!sameChip || view === framed) {
      fitted = true;
      if (layers.critical) framePath(true);
    }
    selection = null;
    hover = null;
    focusStep = 0;
    pathPanel.scrollTop = 0;
    showLegend();
    showInspector();
    showPath();
    paint();
    animate();
  }

  on('design', () => {
    ignoreOverflow = false;
    update();
  });
  on('busy', update);
  on('sim', () => {
    if (panel.hidden || !painter) return;
    pulseAt = performance.now();
    liveValues();
    animate();
  });
  update();

  return {
    panel,
    options: () => ({}),
    show() {
      paint();
      liveValues();
      animate();
    },
  };
}
