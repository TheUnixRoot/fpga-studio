// Presentación de diagnósticos y salto a su posición.

import { h, icon } from './ui.js';

const STAGES = {
  verilog: 'Verilog', yosys: 'Yosys', pcf: 'Pines', asm: 'Ensamblador', synth: 'Síntesis', pnr: 'Colocación y rutado', sta: 'Tiempos', sim: 'Simulación', suite: 'Suite',
};
const SEVERITIES = { error: 'Error', warning: 'Aviso', info: 'Información' };

/** Fichero al que se refiere la posición: `verilog`, `pcf` o `null`. */
export function fileOf(d) {
  if (d.stage === 'pcf') return 'pcf';
  return d.stage === 'verilog' || d.stage === 'synth' ? 'verilog' : null;
}

/** `goTo(diagnóstico)`; sin él, o sin línea, no hay enlace. */
export function diagnosticItem(d, goTo) {
  const place = d.line ? `${d.line}:${d.col ?? 1}` : null;
  return h(
    'li',
    { class: `diag ${d.severity}` },
    icon(d.severity),
    h(
      'div',
      {},
      h('div', { class: 'msg' }, h('span', { class: 'sr-only' }, `${SEVERITIES[d.severity]}: `), d.message),
      h(
        'div',
        { class: 'meta' },
        place &&
          (goTo
            ? h('button', { type: 'button', class: 'link mono', title: 'Ir a esta línea', onclick: () => goTo(d) }, `línea ${place}`)
            : h('span', { class: 'mono' }, `línea ${place}`)),
        h('span', {}, STAGES[d.stage] ?? d.stage),
        h('span', { class: 'mono' }, d.code),
      ),
    ),
  );
}
