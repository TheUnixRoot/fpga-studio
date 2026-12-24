// Detalle de la posición seleccionada en el floorplan.

import { expression } from './boolean.js';
import { pinValue, portName } from './chip-model.js';
import { emit, state } from './store.js';
import { ellipsis, h, integer, setText } from './ui.js';

/** Rellena `root` y devuelve la función que refresca los valores en vivo. */
export function inspect(root, model, at) {
  const live = [];
  /** Indicador 0/1 que sigue a la simulación. */
  const bit = (read) => {
    const node = h('span', { class: 'bit' });
    live.push(() => {
      const v = read();
      node.hidden = v === null;
      setText(node, String(v));
      node.classList.toggle('one', v === 1);
    });
    return node;
  };
  const netRow = (label, net) => h('div', { class: 'net' }, h('span', { class: 'role' }, label), ellipsis('span', net, 'mono'), bit(() => model.value(net, state.sim)));

  root.replaceChildren(...content());
  return () => live.forEach((f) => f());

  function content() {
    if (!at) return [h('p', { class: 'muted hint' }, 'Pulsa un bloque del chip para ver sus LUT, registros, conexiones y valores en vivo.')];
    const { x, y } = at;
    const nets = model.netsOf(at);
    const key = [[nets.inputs, 'sel-in', 'Llega aquí'], [nets.outputs, 'sel', 'Sale de aquí']]
      .filter(([list]) => list.length > 0)
      .map(([, cls, text]) => h('span', { class: 'key' }, h('i', { class: `mark ${cls}` }), text));
    const t = model.at(x, y);
    const kind = model.kind(x, y);
    const names = { clb: 'CLB', bram: 'Bloque BRAM', io: 'Pads de E/S' };
    const head = (extra) =>
      h(
        'header',
        { class: 'inspect-head' },
        h('h3', {}, `${names[kind]} (${x}, ${y})`), h('span', { class: 'muted' }, extra),
        key.length > 0 && h('div', { class: 'keys', title: 'Colores de los cables resaltados en el chip' }, key),
      );
    if (kind === 'io') return t.ios.length ? [head(''), ...t.ios.map(pad)] : [head('sin usar')];
    if (kind === 'bram') return t.bram === null ? [head('sin usar')] : [head(''), memory(model.plan.brams[t.bram])];
    if (!t.luts.length && !t.dffs.length) return [head('sin usar')];
    const cells = [...t.luts.map((i) => lut(model.plan.luts[i])), ...t.dffs.map((i) => dff(model.plan.dffs[i]))];
    return [head(`${t.luts.length}/4 LUT4 · ${t.dffs.length}/4 DFF`), ...cells];
  }

  function lut(l) {
    const tt = parseInt(l.tt, 16);
    return h(
      'section',
      { class: 'cell' },
      h('h4', {}, `LUT ${l.slot}`, h('span', { class: 'mono muted' }, `0x${l.tt}`), l.latch && h('span', { class: 'muted' }, 'lazo de un latch')),
      netRow('Sal.', l.output),
      ...l.inputs.map((n, i) => netRow(`E${i}`, n)),
      h('div', { class: 'expr mono' }, `= ${expression(tt, l.inputs)}`),
      l.inputs.length > 0 && truthTable(tt, l.inputs),
    );
  }

  function truthTable(tt, inputs) {
    const k = inputs.length;
    const order = inputs.map((_, i) => k - 1 - i);
    const rows = Array.from({ length: 1 << k }, (_, i) =>
      h('tr', { class: (tt >> i) & 1 ? 'on' : '' }, order.map((b) => h('td', {}, String((i >> b) & 1))), h('td', {}, String((tt >> i) & 1))),
    );
    return h(
      'details',
      {},
      h('summary', {}, 'Tabla de verdad'),
      h('table', { class: 'truth mono' }, h('thead', {}, h('tr', {}, order.map((b) => h('th', { title: inputs[b] }, `E${b}`)), h('th', {}, 'Sal.'))), h('tbody', {}, rows)),
    );
  }

  function dff(d) {
    return h(
      'section',
      { class: 'cell' },
      h('h4', {}, `DFF ${d.slot}`, h('span', { class: 'muted' }, `valor inicial ${d.init}`)),
      netRow('Q', d.q),
      netRow('D', d.d),
      netRow('clk', d.clk),
      d.rst && netRow('rst', d.rst),
    );
  }

  function pad(i) {
    const io = model.plan.ios[i];
    return h(
      'section',
      { class: 'cell' },
      h('h4', {}, io.pin ?? 'Sin pin en la placa', h('span', { class: 'muted' }, `pad ${io.pad}`)),
      h('div', { class: 'net' }, h('span', { class: 'role' }, io.dir === 'input' ? 'Entra' : 'Sale'), ellipsis('span', portName(io), 'mono'), bit(() => (io.pin && state.sim ? pinValue(io.pin, state.sim.board) : null))),
      h('div', { class: 'net' }, h('span', { class: 'role' }, 'Net'), ellipsis('span', io.net, 'mono')),
    );
  }

  function memory(b) {
    const fact = (k, v) => [h('dt', {}, k), h('dd', { class: 'mono' }, v)];
    return h(
      'section',
      { class: 'cell' },
      h('h4', {}, b.name),
      h(
        'dl',
        { class: 'facts' },
        fact('Memoria', b.memory),
        fact('Organización', `${integer(b.depth)} × ${b.width} bits`),
        fact('Lecturas', `${b.reads} ${b.sync_read ? 'síncronas' : 'asíncronas'}`),
        fact('Escritura', b.writable ? 'síncrona' : 'no (ROM)'),
      ),
      ...b.addr.map((nets, i) => h('div', { class: 'net' }, h('span', { class: 'role' }, `Dir. ${i}`), ellipsis('span', nets.toReversed().join(', '), 'mono'))),
      h('button', {
        type: 'button', class: 'btn small',
        onclick: () => {
          state.watched = b.memory;
          state.centreTab = 'program';
          emit('tab');
        },
      }, 'Ver su contenido'),
    );
  }
}
