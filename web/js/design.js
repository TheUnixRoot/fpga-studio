// Acciones sobre el diseño: sintetizar, cargar ejemplos, cambiar de chip e importar ficheros.

import * as api from './api.js';
import {
  currentSource, deviceById, emit, fingerprint, isEdited, joined, save, saveNetlist, setNetlist, setReport, sourceKey, state,
} from './store.js';
import { enqueue, refresh, reportFailure, setAuto, setInputs } from './sim.js';
import { announce, confirmDialog, dismissNotice, notice } from './ui.js';

const MAX_FILE = 18 * 1024 * 1024;

export async function synthesize() {
  if (state.busy) return;
  const source = currentSource();
  if (source.source === null) {
    notice('sim', { kind: 'warning', text: `Vuelve a importar «${state.netlist.name}»: es demasiado grande para conservarla en el navegador.` });
    return;
  }
  const key = sourceKey();
  const keep = state.report && state.inputs.switches;
  setAuto(false);
  state.busy = true;
  emit('busy');
  try {
    await enqueue(async () => {
      const report = await api.post('/synthesize', source);
      dismissNotice('sim');
      state.failure = null;
      state.inputs = { switches: 0, buttons: 0, reset: false };
      setReport(report, key);
      state.sim = null;
      emit('design');
      emit('inputs');
    });
    announce(`Diseño ${state.report.name} sintetizado en ${state.report.device.name}`);
    // Los interruptores de la placa siguen donde estaban.
    await (keep ? setInputs({ switches: keep }) : refresh());
  } catch (e) {
    if (e instanceof api.ApiError) {
      dismissNotice('net');
      state.failure = {
        message: e.message, diagnostics: e.diagnostics, deviceId: source.device_id,
        utilization: e.utilization?.some((r) => r.overflow) ? e.utilization : null,
      };
      announce(`La síntesis ha fallado: ${e.message}`);
      emit('design');
    } else {
      reportFailure(e, synthesize);
    }
  } finally {
    state.busy = false;
    emit('busy');
  }
}

/** Recupera tras recargar la página lo último que se sintetizó; si no hay nada, sintetiza. */
export async function resume() {
  if (api.session.fresh) return synthesize();
  try {
    const report = await api.get('/report', {});
    setReport(report, state.reportKey);
    emit('design');
    await refresh();
  } catch (e) {
    if (e.status === 409) await synthesize();
    else reportFailure(e, resume);
  }
}

function changed() {
  save();
  emit('source');
}

const mayDiscard = async (what) =>
  !isEdited() ||
  confirmDialog({
    title: '¿Descartar tus cambios?',
    text: `Has editado el código o los pines actuales. ${what} los sustituirá y no se podrán recuperar.`,
    accept: 'Descartar y continuar',
  });

function replaceCode(code, pcf, exampleId) {
  state.code = code;
  state.pcf = pcf;
  state.baseline = joined(code, pcf);
  state.exampleId = exampleId;
  state.failure = null;
  state.inputs = { ...state.inputs, switches: 0 };
  setNetlist(null);
  state.leftTab = 'verilog';
  changed();
  emit('replaced');
}

export async function loadExample(id) {
  const e = state.examples.find((x) => x.id === id);
  if (!e || state.busy || !(await mayDiscard(`Cargar «${e.title}»`))) return;
  state.deviceId = e.recommended_device;
  replaceCode(e.verilog, e.pcf, e.id);
  await synthesize();
}

export async function selectDevice(id) {
  if (state.busy || (id === state.deviceId && !state.failure)) return;
  state.deviceId = id;
  changed();
  await synthesize();
}

/** Chip más pequeño en el que caben los recursos indicados. */
export const fittingDevice = (utilization) =>
  state.devices.find((d) =>
    utilization.every((r) => r.used <= { LUT4: d.lut4, DFF: d.dff, BRAM: d.bram, IO: d.io }[r.kind]),
  );

export function editCode(text) {
  state.code = text;
  changed();
}

export function editPcf(text) {
  if (state.netlist) {
    state.netlist.pcf = text;
    saveNetlist();
  } else {
    state.pcf = text;
  }
  changed();
}

export async function backToVerilog() {
  setNetlist(null);
  state.failure = null;
  state.leftTab = 'verilog';
  changed();
  emit('replaced');
  await synthesize();
}

export async function importFile(file) {
  if (state.busy) return;
  const fail = (text) => notice('file', { kind: 'error', text });
  dismissNotice('file');
  if (file.size > MAX_FILE) return fail(`«${file.name}» ocupa demasiado: el máximo son ${MAX_FILE / 1024 / 1024} MB.`);
  let text;
  try {
    text = await file.text();
  } catch {
    return fail(`No se ha podido leer «${file.name}».`);
  }
  if (text.includes('\u0000')) return fail(`«${file.name}» no es un fichero de texto.`);
  if (text.trimStart().startsWith('{')) {
    setNetlist({ name: file.name, text, hash: fingerprint([text]), pcf: '' });
    state.failure = null;
    state.leftTab = 'json';
    changed();
    emit('replaced');
  } else if (/\.s?v$/i.test(file.name)) {
    if (!(await mayDiscard(`Abrir «${file.name}»`))) return;
    replaceCode(text, '', null);
  } else if (/\.pcf$/i.test(file.name)) {
    editPcf(text);
    state.leftTab = 'pcf';
    emit('replaced');
    return;
  } else {
    return fail(`No sé abrir «${file.name}»: se admiten netlists JSON de Yosys, Verilog (.v) y pines (.pcf).`);
  }
  state.deviceId ??= deviceById('edu1k').id;
  await synthesize();
}
