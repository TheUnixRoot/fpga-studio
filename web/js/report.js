// Columna derecha: ocupación, tiempos, síntesis y mensajes del diseño.

import { selectDevice } from './design.js';
import { diagnosticItem } from './diagnostics.js';
import { goToDiagnostic, hasPlace } from './sources.js';
import { deviceById, diagnostics, on, state } from './store.js';
import { decimal, h, icon, integer, number, percent, slackNs, toggle } from './ui.js';

export const RESOURCES = { LUT4: 'LUT4', DFF: 'DFF', BRAM: 'BRAM', IO: 'E/S', DSP: 'DSP' };
const FILTERS = { error: 'Errores', warning: 'Avisos', info: 'Info' };
const shown = { error: true, warning: true, info: true };

let body;

export function mountReport(root, collapseButton) {
  body = h('div', { class: 'report' });
  root.append(h('div', { class: 'column-title' }, h('h2', {}, 'Informe'), collapseButton), body);
  on('design', render);
  render();
}

function render() {
  const over = state.failure?.utilization;
  const r = state.report;
  const parts = [];
  if (state.failure && !over) parts.push(log());
  if (over) parts.push(utilization(over, deviceById(state.failure.deviceId).name, deviceById(state.failure.suggested)));
  else if (r) {
    if (state.failure) parts.push(h('p', { class: 'report-note' }, `Datos del diseño anterior: ${r.name} en ${r.device.name}.`));
    parts.push(utilization(r.utilization, r.device.name), timing(r), synthesis(r));
  } else if (!state.failure) parts.push(h('p', { class: 'report-note' }, 'La ocupación y los tiempos aparecerán aquí al sintetizar.'));
  if (over || (r && !state.failure)) parts.push(log());
  body.replaceChildren(...parts);
}

const section = (title, aside, ...children) =>
  h('section', { class: 'report-section' }, h('header', {}, h('h3', {}, title), h('span', { class: 'ellipsis muted', title: aside }, aside)), ...children);

/** `fits`: chip en el que sí cabría. */
function utilization(resources, deviceName, fits = null) {
  const over = resources.filter((r) => r.overflow);
  return section(
    'Ocupación',
    deviceName,
    over.length > 0 &&
      h(
        'div',
        { class: 'alert' },
        icon('error'),
        h(
          'div',
          {},
          `No cabe: ${over.map((r) => `${RESOURCES[r.kind]} ${integer(r.used)}/${integer(r.available)}`).join(', ')}. `,
          fits && h('button', { type: 'button', class: 'link', onclick: () => selectDevice(fits.id) }, `Usar ${fits.name}`),
        ),
      ),
    h(
      'div',
      { class: 'uses' },
      resources.map((r) =>
        h(
          'div',
          { class: `use${r.overflow ? ' over' : ''}` },
          h('span', { class: 'key' }, RESOURCES[r.kind]),
          h('div', { class: 'track' }, h('div', { class: 'fill', style: { width: `${Math.min(100, r.percent)}%` } })),
          h('span', { class: 'val mono' }, `${integer(r.used)}/${integer(r.available)}`),
          h('span', { class: 'pct mono' }, percent(r.percent)),
        ),
      ),
    ),
  );
}

const rows = (items) =>
  h('dl', { class: 'facts' }, items.filter(Boolean).flatMap(([k, v, title, bad]) => [h('dt', { title: title ?? '' }, k), h('dd', { class: `mono${bad ? ' bad' : ''}` }, v)]));

/** Extremos del camino crítico. */
export const pathKind = (t) => `${t.path_kind ?? ''}${t.half_cycle ? ' · medio ciclo' : ''}`;

/** Barra apilada lógica/cable; también la usa el panel del camino crítico. */
export function delayBar(t) {
  const part = (cls, label, ns, pct) =>
    h('span', {}, h('i', { class: `swatch ${cls}` }), `${label} `, h('b', { class: 'mono' }, `${decimal(ns, 2)} ns`), ` · ${Math.round(pct)} %`);
  return h(
    'div',
    { class: 'delay' },
    h(
      'div',
      { class: 'delay-bar', role: 'img', 'aria-label': `Lógica ${Math.round(t.logic_pct)} %, enrutado ${Math.round(t.routing_pct)} %` },
      h('div', { class: 'logic', style: { flexGrow: String(t.logic_ns) } }),
      h('div', { class: 'wire', style: { flexGrow: String(t.routing_ns) } }),
    ),
    h('div', { class: 'delay-key' }, part('logic', 'Lógica', t.logic_ns, t.logic_pct), part('wire', 'Enrutado', t.routing_ns, t.routing_pct)),
  );
}

const nanoseconds = (ns) => (ns === null ? 'sin caminos' : slackNs(ns, 2));

/** Fmax, reloj objetivo y holguras; también en la pestaña «Chip y floorplan». */
export const slackRows = (t, withFmax = true) =>
  rows([
    withFmax && ['Fmax', t.fmax_mhz ? `${decimal(t.fmax_mhz, 1)} MHz` : '–', 'Frecuencia más alta a la que funciona el diseño'],
    ['Objetivo', `${number(t.target_freq_mhz)} MHz`, `Periodo de ${decimal(t.target_period_ns, 2)} ns. Se cambia en la barra superior`],
    ['Holgura de setup', nanoseconds(t.setup_slack_ns), 'Lo que le sobra al camino más lento en un periodo del reloj objetivo. Negativa: no llega a tiempo', t.setup_slack_ns < 0],
    ['Holgura de hold', nanoseconds(t.hold_slack_ns), 'Lo que tarda de más el camino más corto entre registros respecto al mínimo que pide el DFF. No depende de la frecuencia', t.hold_slack_ns < 0],
  ]);

/** Avisos de tiempos: objetivo sin cumplir y cruces de reloj sin sincronizar. */
export function timingAlerts(t) {
  const { crossings, unsafe_crossings: unsafe, synchronized } = t.cdc;
  const names = [...new Set(crossings.map((c) => `${c.from} (${c.from_clock}) → ${c.to} (${c.to_clock})`))];
  return [
    unsafe > 0 && h(
      'div',
      { class: 'alert warning' },
      icon('warning'),
      h(
        'div',
        {},
        h('b', {}, `CDC: ${unsafe === 1 ? 'un cruce' : `${integer(unsafe)} cruces`} de reloj sin sincronizar`),
        h('ul', {}, names.slice(0, 5).map((n) => h('li', { class: 'mono' }, n)), names.length > 5 && h('li', {}, `y ${integer(names.length - 5)} más`)),
        h('p', {}, 'Pasa cada señal por dos registros seguidos del reloj de destino.'),
      ),
    ),
    t.cdc.clocks.length > 1 && unsafe === 0 && h('p', { class: 'cdc-ok' }, icon('check'), `${t.cdc.clocks.length} relojes${synchronized ? `; ${integer(synchronized)} ${synchronized === 1 ? 'cruce sincronizado' : 'cruces sincronizados'}` : ', sin cruces entre ellos'}`),
  ].filter(Boolean);
}

function timing({ timing: t }) {
  if (!t.fmax_mhz) return section('Tiempos', '', h('p', { class: 'muted' }, 'El diseño no tiene caminos que analizar.'), slackRows(t), ...timingAlerts(t));
  const reg = t.fmax_reg2reg_mhz;
  return section(
    'Tiempos',
    pathKind(t),
    h('div', { class: 'fmax' }, h('b', { class: 'mono' }, decimal(t.fmax_mhz, 1)), ' MHz', h('span', { class: 'muted' }, 'Fmax')),
    t.combinational_only && h('p', { class: 'muted' }, 'Sin registros: la frecuencia solo es orientativa.'),
    delayBar(t),
    slackRows(t, false),
    ...timingAlerts(t),
    rows([
      ['Periodo mínimo', `${decimal(1000 / t.fmax_mhz, 2)} ns`, t.half_cycle ? 'El doble del camino crítico, que va de un flanco del reloj al contrario' : 'Lo que tarda el camino crítico'],
      ['LUT4 en el camino', integer(t.lut_levels), 'LUT4 encadenadas en el camino crítico, el más lento contando también los cables'],
      reg && Math.abs(reg - t.fmax_mhz) > 0.05 && ['Fmax reg→reg', `${decimal(reg, 1)} MHz`, 'Límite entre registros, sin contar las patillas de entrada y salida'],
      ['Extremos analizados', integer(t.endpoints)],
    ]),
  );
}

function synthesis(r) {
  const s = r.stats;
  return section(
    'Síntesis',
    `${integer(r.elapsed_ms)} ms`,
    rows([
      ['Nodos AIG', integer(s.aig_nodes), 'Puertas AND de la lógica optimizada, antes de agruparla en LUT4'],
      ['Profundidad LUT4', integer(s.depth_levels), 'La cadena de LUT4 más larga de todo el diseño. No siempre es el camino crítico: uno con menos LUT4 puede tardar más por sus cables o por la BRAM'],
      ['Registros eliminados', integer(s.removed_regs), 'Constantes, duplicados o sin efecto en ninguna salida'],
      s.latches > 0 && ['Latches', integer(s.latches)],
      s.carry_bits > 0 && ['Bits de acarreo', integer(s.carry_bits), 'Sumas, restas y comparaciones hechas con las cadenas de acarreo del chip'],
      ['Mapeo', r.goal === 'area' ? 'por área' : 'por velocidad', 'Si no cabe optimizando velocidad, se repite optimizando área'],
      ['Longitud de cable', `${integer(r.floorplan.wirelength)} tramos`],
      ['Canal más lleno', percent(r.floorplan.congestion.max_percent), 'Pistas ocupadas en el canal de cables con más tráfico. El 100 % no es un error: el diseño está enrutado por completo, pero justo ahí no cabe otro cable'],
    ]),
  );
}

function log() {
  const all = diagnostics();
  const list = h('ul', { class: 'log' });
  const fill = () => {
    const visible = all.filter((d) => shown[d.severity]);
    list.replaceChildren(...visible.map((d) => diagnosticItem(d, hasPlace(d) ? goToDiagnostic : null)));
    if (visible.length === 0) list.append(h('li', { class: 'report-note' }, all.length ? 'Ningún mensaje con este filtro.' : 'Sin mensajes: diseño limpio.'));
  };
  const filters = Object.entries(FILTERS).map(([severity, name]) =>
    toggle(`${name} ${all.filter((d) => d.severity === severity).length}`, shown[severity], (v) => {
      shown[severity] = v;
      fill();
    }),
  );
  fill();
  return section('Mensajes', '', h('div', { class: 'group filters', role: 'group', 'aria-label': 'Filtrar por gravedad' }, filters), list);
}
