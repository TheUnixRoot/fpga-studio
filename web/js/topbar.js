// Barra superior: diseño, chip, síntesis, reloj e indicadores.

import { importFiles, loadExample, selectDevice, synthesize } from './design.js';
import { reset, setAuto, setHz, step } from './sim.js';
import { currentExample, deviceById, isDirty, isEdited, on, state } from './store.js';
import { decimal, faces, h, icon, integer, menuButton, percent, setText } from './ui.js';

const RATES = [1, 5, 20, 100, 1000, 10000];

export function mountTopbar(root) {
  root.append(designBar(), clockBar());
}

function picker(items, onPick) {
  const key = h('span', { class: 'key' });
  const value = h('span', { class: 'ellipsis' });
  // Fuera del nombre, que es lo que se recorta si falta sitio.
  const note = h('span', { class: 'note' });
  const button = menuButton({ class: 'btn picker' }, items, onPick);
  button.append(key, value, note, icon('down'));
  button.show = (label, text, remark = '') => {
    setText(key, label);
    setText(value, text);
    setText(note, remark);
    button.title = remark ? `${text} (${remark})` : text;
    button.setAttribute('aria-label', `${label}: ${button.title}`);
  };
  return button;
}

function designBar() {
  const example = picker(
    () => state.examples.map((e) => ({ id: e.id, title: e.title, aside: deviceById(e.recommended_device).name, detail: e.description, checked: e.id === state.exampleId && !state.netlist })),
    loadExample,
  );
  const chip = picker(
    () =>
      state.devices.map((d) => ({
        id: d.id, title: d.name, checked: d.id === state.deviceId,
        detail: `${integer(d.lut4)} LUT4 · ${integer(d.dff)} DFF · ${d.bram} BRAM · ${d.io} E/S · ${d.clb_cols}×${d.clb_rows} CLB`,
      })),
    selectDevice,
  );
  const runFaces = faces([icon('chip'), 'Sintetizar y enrutar'], [h('span', { class: 'spinner' }), 'Sintetizando…']);
  const run = h('button', { type: 'button', class: 'btn primary', title: 'Sintetizar, colocar y enrutar (Ctrl+Intro)', onclick: synthesize }, runFaces);
  const file = h('input', {
    type: 'file', accept: '.json,.v,.sv,.pcf', multiple: true, hidden: true, 'aria-label': 'Fichero que importar',
    onchange: () => {
      const chosen = [...file.files];
      file.value = '';
      if (chosen.length) importFiles(chosen);
    },
  });
  const importer = h(
    'button',
    { type: 'button', class: 'btn', 'aria-label': 'Importar JSON Yosys', title: 'Importar una netlist JSON de Yosys o Verilog (.v), junto con sus pines (.pcf) o solo los pines. También puedes soltar los ficheros en la ventana.', onclick: () => file.click() },
    icon('upload'),
    h('span', { class: 'wide-only' }, 'Importar JSON Yosys'),
  );

  const showSource = () => {
    const e = currentExample();
    if (e) example.show('Ejemplo', e.title, isEdited() ? 'editado' : '');
    else example.show('Diseño', state.netlist?.name ?? 'propio');
    chip.show('Chip', deviceById(state.deviceId)?.name ?? '');
  };
  const showBusy = () => {
    run.disabled = example.disabled = chip.disabled = importer.disabled = state.busy;
    run.setAttribute('aria-busy', String(state.busy));
    runFaces.show(state.busy ? 1 : 0);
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
  const autoFaces = faces([icon('play'), 'Reloj auto OFF'], [icon('pause'), 'Reloj auto ON']);
  const auto = h('button', { type: 'button', class: 'btn small', onclick: () => setAuto(!state.auto) }, autoFaces);
  const rate = h(
    'select',
    { class: 'small-field', 'aria-label': 'Frecuencia del reloj automático', title: 'Frecuencia del reloj automático', onchange: () => setHz(Number(rate.value)) },
    RATES.map((hz) => h('option', { value: String(hz) }, `${integer(hz)} Hz`)),
  );
  const restart = h(
    'button',
    { type: 'button', class: 'btn small', title: 'Reconfigura la FPGA: ciclo 0, registros a su valor inicial y memorias al del diseño o al último que hayas cargado en «Programa BRAM»', onclick: reset },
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
    autoFaces.show(state.auto ? 1 : 0);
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
    { class: 'bar clock' },
    h('div', { class: 'group', role: 'group', 'aria-label': 'Avance manual' }, one, ten),
    auto, rate, restart,
    h('span', { class: 'sep' }),
    h('span', { class: 'cycle' }, 'Ciclo', cycle),
    hint,
    status,
  );
}
