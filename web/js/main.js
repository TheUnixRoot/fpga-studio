// Arranque: carga el catálogo, recupera la sesión y monta las vistas.

import * as api from './api.js';
import { boardView } from './board.js';
import { chipView } from './chip.js';
import { collapseButton, mountColumns } from './columns.js';
import { fileOf } from './diagnostics.js';
import { importFiles, loadExample, resume, synthesize } from './design.js';
import { graderView } from './grader.js';
import { programView } from './program.js';
import { mountReport, RESOURCES } from './report.js';
import { configure, refresh, reportFailure, setTurbo } from './sim.js';
import { goToDiagnostic, hasPlace, mountSources } from './sources.js';
import { deviceById, diagnostics, emit, isDirty, on, restore, save, state } from './store.js';
import { mountTopbar } from './topbar.js';
import { h, icon, notice, Tabs } from './ui.js';
import { wavesView } from './waves.js';

const FIRST_EXAMPLE = '01_alu_8bit';

/** Cada vista: `{ panel, show(), options() }`; `show` se llama al hacerse visible. */
const views = { chip: chipView(), board: boardView(), waves: wavesView(), program: programView(), grader: graderView() };
const TITLES = { chip: 'Chip y floorplan', board: 'Placa virtual', waves: 'Analizador lógico', program: 'Programa BRAM', grader: 'Evaluador (Testbench)' };

function mountCentre(root) {
  const strip = staleStrip();
  const tabs = new Tabs(
    'Vistas del simulador',
    Object.entries(views).map(([id, v]) => ({ id, label: TITLES[id], panel: v.panel })),
    (id) => {
      state.centreTab = id;
      save();
      if (id !== 'board') setTurbo(false);
      strip.update();
      views[id].show();
      if (state.sim && Object.keys(views[id].options()).length > 0) refresh();
    },
  );
  on('tab', () => tabs.select(state.centreTab));
  root.append(tabs.list, strip, ...Object.values(views).map((v) => v.panel));
  tabs.select(state.centreTab);
}

/** Deja claro que lo mostrado no corresponde al código actual y, si la síntesis ha fallado, por qué. */
function staleStrip() {
  const strip = h('div', { class: 'strip', hidden: true });
  const update = () => {
    const { report: r, failure } = state;
    // El evaluador trabaja con el código del editor, no con el último diseño sintetizado.
    strip.hidden = state.busy || state.centreTab === 'grader' || !(failure || isDirty());
    if (strip.hidden) return;
    strip.className = `strip ${failure ? 'error' : 'warning'}`;
    const shown = r && `«${r.name}» en ${r.device.name}`;
    const text = h('div', { class: 'text' });
    strip.replaceChildren(icon(failure ? 'error' : 'warning'), text);
    const typing = state.outdated ? h('p', { class: 'muted' }, 'Has seguido editando durante la síntesis: el error es del texto anterior.') : '';
    if (!failure) {
      text.append(`Cambios sin sintetizar. Se muestra el último diseño sintetizado, ${shown}.`);
      return;
    }
    const errors = diagnostics().filter((d) => d.severity === 'error');
    const others = errors.length > 1 ? ` (y ${errors.length - 1} ${errors.length === 2 ? 'error' : 'errores'} más)` : '';
    const reason = failure.utilization
      ? [h('b', {}, `No cabe en ${deviceById(failure.deviceId).name}: `), `faltan ${failure.utilization.filter((u) => u.overflow).map((u) => RESOURCES[u.kind]).join(', ')}.`]
      : [h('b', {}, 'La síntesis ha fallado: '), `${errors[0]?.message ?? failure.message}${others}`];
    text.append(
      h('p', { class: 'reason' }, reason),
      typing,
      shown ? h('p', { class: 'muted' }, `Se muestra el diseño anterior, ${shown}.`) : '',
    );
    if (errors[0] && hasPlace(errors[0])) {
      const place = `${fileOf(errors[0]) === 'pcf' ? 'Pines' : 'Verilog'}, línea ${errors[0].line}`;
      strip.append(h('button', { type: 'button', class: 'btn small', title: 'Abrir el fichero en el error', onclick: () => goToDiagnostic(errors[0]) }, place));
    }
  };
  on('design busy source', update);
  strip.update = update;
  return strip;
}

function mountDropzone() {
  const zone = h('div', { class: 'dropzone', hidden: true }, 'Suelta aquí un JSON de Yosys o un Verilog (.v), con su .pcf si lo tiene');
  document.body.append(zone);
  let depth = 0;
  const hasFiles = (e) => e.dataTransfer?.types.includes('Files');
  addEventListener('dragenter', (e) => {
    if (hasFiles(e)) zone.hidden = ++depth <= 0;
  });
  addEventListener('dragleave', (e) => {
    if (hasFiles(e)) zone.hidden = --depth <= 0;
  });
  addEventListener('dragover', (e) => {
    if (hasFiles(e)) e.preventDefault();
  });
  addEventListener('drop', (e) => {
    if (!hasFiles(e)) return;
    e.preventDefault();
    depth = 0;
    zone.hidden = true;
    const files = [...e.dataTransfer.files];
    if (files.length) importFiles(files);
  });
}

async function start(returning) {
  try {
    const [catalogue, { devices }] = await Promise.all([api.get('/examples'), api.get('/devices')]);
    Object.assign(state, catalogue, { devices });
  } catch (e) {
    reportFailure(e, () => start(returning));
    return;
  }
  if (!state.devices.some((d) => d.id === state.deviceId)) state.deviceId = state.devices[0].id;
  emit('catalog');
  await api.sessionReady;
  if (returning) await (api.session.fresh ? synthesize() : resume());
  else await loadExample(FIRST_EXAMPLE);
}

const returning = restore();
configure({ options: () => views[state.centreTab]?.options() ?? {}, onLostDesign: synthesize, onOtherDesign: resume });
mountTopbar(document.getElementById('topbar'));
mountSources(document.getElementById('left'), collapseButton('left', 'el editor'));
mountCentre(document.getElementById('centre'));
mountReport(document.getElementById('right'), collapseButton('right', 'el informe'));
mountColumns();
mountDropzone();
addEventListener('keydown', (e) => {
  if (e.key === 'Enter' && (e.ctrlKey || e.metaKey) && !document.querySelector('dialog[open]')) {
    e.preventDefault();
    synthesize();
  }
});
addEventListener('unhandledrejection', (e) => {
  e.preventDefault();
  notice('sim', { kind: 'error', text: `Error inesperado en la interfaz: ${e.reason?.message ?? e.reason}` });
});
start(returning);
