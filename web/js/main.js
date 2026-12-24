// Arranque: carga el catálogo, recupera la sesión y monta las vistas.

import * as api from './api.js';
import { boardView } from './board.js';
import { chipView } from './chip.js';
import { collapseButton, mountColumns } from './columns.js';
import { importFile, loadExample, resume, synthesize } from './design.js';
import { programView } from './program.js';
import { mountReport } from './report.js';
import { configure, refresh, reportFailure } from './sim.js';
import { mountSources } from './sources.js';
import { deviceById, emit, isDirty, on, restore, save, state } from './store.js';
import { mountTopbar } from './topbar.js';
import { h, icon, notice, Tabs } from './ui.js';
import { wavesView } from './waves.js';

const FIRST_EXAMPLE = '01_alu_8bit';

/** Cada vista: `{ panel, show(), options() }`; `show` se llama al hacerse visible. */
const views = { chip: chipView(), board: boardView(), waves: wavesView(), program: programView() };
const TITLES = { chip: 'Chip y floorplan', board: 'Placa virtual', waves: 'Analizador lógico', program: 'Programa BRAM' };

function mountCentre(root) {
  const tabs = new Tabs(
    'Vistas del simulador',
    Object.entries(views).map(([id, v]) => ({ id, label: TITLES[id], panel: v.panel })),
    (id) => {
      state.centreTab = id;
      save();
      views[id].show();
      if (state.sim && Object.keys(views[id].options()).length > 0) refresh();
    },
  );
  on('tab', () => tabs.select(state.centreTab));
  root.append(tabs.list, staleStrip(), ...Object.values(views).map((v) => v.panel));
  tabs.select(state.centreTab);
}

/** Deja claro que lo mostrado no corresponde al código actual. */
function staleStrip() {
  const text = h('span', { class: 'text' });
  const strip = h('div', { class: 'strip warning', hidden: true }, icon('warning'), text);
  const update = () => {
    const r = state.report;
    const visible = r && !state.busy && (state.failure || isDirty());
    strip.hidden = !visible;
    if (!visible) return;
    const shown = `«${r.name}» en ${r.device.name}`;
    strip.classList.toggle('error', state.failure !== null);
    if (state.failure?.utilization) text.textContent = `No cabe en ${deviceById(state.failure.deviceId).name}. En la placa sigue el diseño anterior, ${shown}.`;
    else if (state.failure) text.textContent = `La síntesis ha fallado. Se muestra el diseño anterior, ${shown}.`;
    else text.textContent = `Cambios sin sintetizar. Se muestra el último diseño sintetizado, ${shown}.`;
  };
  on('design busy source', update);
  return strip;
}

function mountDropzone() {
  const zone = h('div', { class: 'dropzone', hidden: true }, 'Suelta aquí un JSON de Yosys, un Verilog (.v) o un .pcf');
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
    const [file] = e.dataTransfer.files;
    if (file) importFile(file);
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
  if (returning) await resume();
  else await loadExample(FIRST_EXAMPLE);
}

const returning = restore();
configure({ options: () => views[state.centreTab]?.options() ?? {}, onLostDesign: synthesize });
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
