// Barra superior: diseño, chip, síntesis, reloj e indicadores.

import { importFile, loadExample, selectDevice, synthesize } from './design.js';
import { reset, setAuto, setHz, step } from './sim.js';
import { deviceById, isDirty, isEdited, on, state } from './store.js';
import { decimal, h, icon, integer, menuButton, percent, setText } from './ui.js';

const RATES = [1, 5, 20, 100, 1000, 10000];

export function mountTopbar(root) {
  root.append(designBar(), clockBar());
}

function picker(label, key, items, onPick) {
  const value = h('span', { class: 'ellipsis' });
  const button = menuButton({ class: 'btn picker', 'aria-label': label }, items, onPick);
  button.append(h('span', { class: 'key' }, key), value, icon('down'));
  button.show = (text) => {
    setText(value, text);
    button.title = text;
    button.setAttribute('aria-label', `${label}: ${text}`);
  };
  return button;
}

function designBar() {
  const example = picker(
    'Ejemplo',
    'Ejemplo',
    () => state.examples.map((e) => ({ id: e.id, title: e.title, aside: deviceById(e.recommended_device).name, detail: e.description, checked: e.id === state.exampleId && !state.netlist })),
    loadExample,
  );
  const chip = picker(
    'Chip',
    'Chip',
    () =>
      state.devices.map((d) => ({
        id: d.id, title: d.name, checked: d.id === state.deviceId,
        detail: `${integer(d.lut4)} LUT4 · ${integer(d.dff)} DFF · ${d.bram} BRAM · ${d.io} E/S · ${d.clb_cols}×${d.clb_rows} CLB`,
      })),
    selectDevice,
  );
  const run = h('button', { type: 'button', class: 'btn primary', title: 'Sintetizar, colocar y enrutar (Ctrl+Intro)', onclick: synthesize });
  const file = h('input', {
    type: 'file', accept: '.json,.v,.sv,.pcf', hidden: true, 'aria-label': 'Fichero que importar',
    onchange: () => {
      const [f] = file.files;
      file.value = '';
      if (f) importFile(f);
    },
  });
  const importer = h(
    'button',
    { type: 'button', class: 'btn', title: 'Netlist JSON de Yosys, Verilog (.v) o pines (.pcf). También puedes soltar el fichero en la ventana.', onclick: () => file.click() },
    icon('upload'),
    'Importar JSON Yosys',
  );

  const showSource = () => {
    const e = state.examples.find((x) => x.id === state.exampleId);
    const name = state.netlist ? state.netlist.name : (e?.title ?? 'Diseño propio');
    example.show(!state.netlist && e && isEdited() ? `${name} (editado)` : name);
    chip.show(deviceById(state.deviceId)?.name ?? '');
  };
  const showBusy = () => {
    run.disabled = example.disabled = chip.disabled = importer.disabled = state.busy;
    run.setAttribute('aria-busy', String(state.busy));
    run.replaceChildren(state.busy ? h('span', { class: 'spinner' }) : icon('chip'), state.busy ? 'Sintetizando…' : 'Sintetizar y enrutar');
  };
  on('catalog source', showSource);
  on('busy', showBusy);
  showSource();
  showBusy();
  return h(
    'div',
    { class: 'bar' },
    h('span', { class: 'brand' }, icon('chip'), 'fpga-studio'),
    example, chip, run, importer, file,
    badges(),
  );
}

function badges() {
  const make = (key, title) => {
    const val = h('span', { class: 'val' }, '–');
    const node = h('span', { class: 'badge', title }, h('span', { class: 'key' }, key), val);
    return { node, val };
  };
  const use = { LUT4: make('LUT4', ''), DFF: make('DFF', ''), BRAM: make('BRAM', '') };
  const fmax = make('Fmax', '');
  on('design', () => {
    const utilization = state.failure?.utilization ?? state.report?.utilization;
    for (const [kind, b] of Object.entries(use)) {
      const r = utilization?.find((x) => x.kind === kind);
      setText(b.val, r ? percent(r.percent) : '–');
      b.node.title = r ? `${integer(r.used)} de ${integer(r.available)} ${kind}` : '';
      b.node.classList.toggle('over', !!r?.overflow);
    }
    const t = state.failure?.utilization ? null : state.report?.timing;
    setText(fmax.val, t?.fmax_mhz ? `${decimal(t.fmax_mhz, 1)} MHz` : '–');
    fmax.node.title = t?.combinational_only ? 'Diseño combinacional: frecuencia equivalente a su retardo' : 'Frecuencia máxima de reloj según el análisis estático de tiempos';
  });
  return h('div', { class: 'badges push', 'aria-label': 'Ocupación y frecuencia', role: 'group' }, ...Object.values(use).map((b) => b.node), fmax.node);
}

function clockBar() {
  const one = h('button', { type: 'button', class: 'btn small', onclick: () => step(1) }, icon('step'), '+1 ciclo');
  const ten = h('button', { type: 'button', class: 'btn small', onclick: () => step(10) }, '+10 ciclos');
  const auto = h('button', { type: 'button', class: 'btn small', onclick: () => setAuto(!state.auto) });
  const rate = h(
    'select',
    { class: 'small-field', 'aria-label': 'Frecuencia del reloj automático', title: 'Frecuencia del reloj automático', onchange: () => setHz(Number(rate.value)) },
    RATES.map((hz) => h('option', { value: String(hz) }, `${integer(hz)} Hz`)),
  );
  const restart = h(
    'button',
    { type: 'button', class: 'btn small', title: 'Reconfigura la FPGA: ciclo 0, registros y memorias a su valor inicial', onclick: reset },
    icon('reset'),
    'Reset',
  );
  const cycle = h('output', { 'aria-label': 'Ciclo actual' }, '–');
  const hint = h('span', { class: 'clock-hint ellipsis' });
  const design = h('span', { class: 'ellipsis' });
  const status = h('div', { class: 'design-state push', role: 'status' }, h('span', { class: 'dot' }), design);

  const showClock = () => {
    const off = !state.report || state.busy;
    for (const b of [one, ten, auto, restart, rate]) b.disabled = off;
    rate.value = String(state.hz);
    auto.setAttribute('aria-pressed', String(state.auto));
    auto.replaceChildren(icon(state.auto ? 'pause' : 'play'), `Reloj auto ${state.auto ? 'ON' : 'OFF'}`);
    setText(hint, state.report || state.busy ? '' : 'Sintetiza un diseño para poder mover el reloj.');
  };
  const showStatus = () => {
    const r = state.report;
    const place = r && `${r.name} en ${r.device.name}`;
    let [cls, text] = r ? ['ok', `Sintetizado: ${place}`] : ['', 'Nada sintetizado todavía'];
    if (state.busy) [cls, text] = ['', 'Sintetizando…'];
    else if (state.failure) [cls, text] = ['failed', r ? `Síntesis fallida; se conserva ${place}` : 'Síntesis fallida'];
    else if (isDirty()) [cls, text] = ['dirty', `Cambios sin sintetizar (se muestra ${place})`];
    status.className = `design-state push ${cls}`;
    setText(design, text);
    status.title = text;
  };
  on('design busy clock', showClock);
  on('design busy source', showStatus);
  on('design sim', () => setText(cycle, state.sim ? integer(state.sim.cycle) : '–'));
  showClock();
  showStatus();
  return h(
    'div',
    { class: 'bar' },
    h('div', { class: 'group', role: 'group', 'aria-label': 'Avance manual' }, one, ten),
    auto, rate, restart,
    h('span', { class: 'sep' }),
    h('span', { class: 'cycle' }, 'Ciclo', cycle),
    hint,
    status,
  );
}
