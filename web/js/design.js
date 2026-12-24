// Acciones sobre el diseño: sintetizar, cargar ejemplos, cambiar de chip e importar ficheros.

import * as api from './api.js';
import {
  currentExample, currentSource, deviceById, emit, fingerprint, isDirty, isEdited, joined, save, saveNetlist, setNetlist, sourceKey, state,
} from './store.js';
import { enqueue, refresh, reportFailure, setInputs, stopClock } from './sim.js';
import { announce, confirmDialog, dismissNotice, notice } from './ui.js';

const MAX_FILE = 18 * 1024 * 1024;

/** Errores que solo se deben a que los pines nombran puertos que el diseño no tiene (o tiene de otra forma). */
const PORT_MISMATCH = new Set(['PCF_UNKNOWN_PORT', 'PCF_DIRECTION', 'PCF_WIDTH']);

/** Los pines de `source` siguen siendo, sin tocar, los del ejemplo cargado. */
export const hasExamplePins = (source) => {
  const example = currentExample();
  return example !== undefined && !state.pcfTouched && source.pcf === example.pcf && source.pcf === state.pcf;
};

/**
 * Sintetiza `source`. Si falla porque alguien ha escrito su propio Verilog sobre un ejemplo y los pines
 * eran los de ese ejemplo, los quita y repite: el servidor los asigna por el nombre de los puertos.
 */
async function compile(source) {
  // El servidor devuelve la huella en `report.tag`: así se sabe qué texto corresponde a cada informe.
  const request = async (s) => {
    const tag = sourceKey(s);
    try {
      return await api.post('/synthesize', { ...s, tag, uart_cycles_per_bit: state.uartCyclesPerBit });
    } catch (e) {
      e.tag = tag;
      throw e;
    }
  };
  try {
    return { report: await request(source), source };
  } catch (e) {
    if (!(e instanceof api.ApiError) || !e.diagnostics.some((d) => PORT_MISMATCH.has(d.code)) || !hasExamplePins(source)) throw e;
    state.pcf = '';
    changed();
    emit('replaced');
    notice('pins', {
      text: `Tu código no tiene los mismos puertos que el ejemplo «${currentExample().title}», así que se han quitado los pines de ese ejemplo: ahora se asignan solos, por el nombre de cada puerto.`,
      action: 'Ver los pines', onAction: showPins,
    });
    const unpinned = { ...source, pcf: '' };
    return { report: await request(unpinned), source: unpinned };
  }
}

function showPins() {
  state.layout.leftOpen = true;
  emit('layout');
  state.leftTab = 'pcf';
  emit('tab');
}

/** Puertos sin conectar porque los pines siguen siendo los del ejemplo: se ofrece asignarlos, no se hace solo. */
function offerAutoPins(report, source) {
  if (source.source === currentExample()?.verilog || !hasExamplePins(source)) return;
  const free = report.diagnostics.filter((d) => d.code === 'PCF_UNCONSTRAINED').length;
  if (free === 0) return;
  notice('pins', {
    kind: 'warning',
    text: `${free === 1 ? 'Un puerto de tu código se ha quedado' : `${free} puertos de tu código se han quedado`} sin pin, porque los pines siguen siendo los del ejemplo «${currentExample().title}».`,
    action: 'Asignar pines automáticamente',
    onAction: () => {
      editPcf('');
      emit('replaced');
      return synthesize();
    },
  });
}

/** Repone tras sintetizar el programa que el usuario cargó, si su memoria sigue ahí con el mismo tamaño. */
async function restoreProgram(report) {
  const { program: p } = state;
  state.programWords = null;
  if (!p) return;
  const m = report.memories.find((x) => x.name === p.memory);
  if (m?.width !== p.width || m.depth !== p.depth) {
    state.program = null;
    return;
  }
  try {
    state.programWords = (await api.post('/bram/load', { memory: p.memory, mode: p.mode, source: p.source })).words;
    p.design = report.design;
    save();
  } catch (e) {
    if (!(e instanceof api.ApiError) || e.status === 409) throw e;
    state.program = null;
    notice('program', { kind: 'warning', text: `No se ha podido volver a cargar tu programa en «${p.memory}»: ${e.message}` });
    return;
  }
  // Una vez por programa; la pestaña «Programa BRAM» lo dice siempre.
  if (p.announced) return;
  p.announced = true;
  notice('program', {
    text: `Tu programa se ha vuelto a cargar en «${p.memory}» después de sintetizar.`,
    action: 'Usar el contenido del diseño', onAction: dropProgram,
  });
}

/** Deja en la memoria lo que dice el diseño en lugar del programa cargado: solo se consigue sintetizando. */
export function dropProgram() {
  if (state.busy) return;
  state.program = null;
  save();
  return synthesize();
}

export const synthesize = () => run(0);

/** `turnOff`: interruptores que se apagan si la síntesis funciona, porque el diseño es otro. */
async function run(turnOff) {
  if (state.busy) return;
  const source = currentSource();
  if (source.source === null) {
    notice('sim', { kind: 'warning', text: `Vuelve a importar «${state.netlist.name}»: es demasiado grande para conservarla en el navegador.` });
    return;
  }
  const focused = document.activeElement;
  stopClock();
  state.busy = true;
  emit('busy');
  try {
    await enqueue(async () => {
      dismissNotice('pins');
      dismissNotice('program');
      const { report, source: used } = await compile(source);
      dismissNotice('sim');
      state.failure = null;
      state.report = report;
      state.outdated = isDirty();
      state.sim = null;
      offerAutoPins(report, used);
      emit('design');
      await restoreProgram(report);
      emit('program');
    });
    announce(`Diseño ${state.report.name} sintetizado en ${state.report.device.name}`);
    // La placa nueva recibe los mandos tal como están ahora: se han podido mover durante la síntesis.
    await setInputs({ switches: state.inputs.switches & ~turnOff });
  } catch (e) {
    if (e instanceof api.ApiError && e.status !== 409) {
      state.failure = {
        message: e.message, diagnostics: e.diagnostics, deviceId: source.device_id,
        utilization: e.utilization?.some((r) => r.overflow) ? e.utilization : null,
      };
      state.outdated = sourceKey() !== e.tag;
      announce(`La síntesis ha fallado: ${e.message}`);
      emit('design');
    } else {
      reportFailure(e, synthesize);
    }
  } finally {
    state.busy = false;
    emit('busy');
    // Los botones desactivados durante la síntesis pierden el foco del teclado.
    if (document.activeElement === document.body) focused?.focus({ preventScroll: true });
  }
}

/** Recupera lo último que sintetizó esta sesión, tras recargar la página; si no hay nada, sintetiza. */
export async function resume() {
  try {
    await enqueue(async () => {
      state.report = await api.get('/report', {});
      state.outdated = isDirty();
      state.sim = null;
      emit('design');
      // El informe puede ser de una síntesis que terminó cuando la página ya no estaba para reponerlo.
      if (state.program && state.program.design !== state.report.design) await restoreProgram(state.report);
      emit('program');
    });
    await refresh();
    // Nadie sigue apretando los botones que se quedaron pulsados al recargar.
    if (state.inputs.buttons || state.inputs.reset) await setInputs({ buttons: 0, reset: false });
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
  state.pcfTouched = false;
  state.baseline = joined(code, pcf);
  state.exampleId = exampleId;
  state.failure = null;
  state.program = null;
  setNetlist(null);
  dismissNotice('pins');
  state.leftTab = 'verilog';
  changed();
  emit('replaced');
}

export async function loadExample(id) {
  const e = state.examples.find((x) => x.id === id);
  if (!e || state.busy || !(await mayDiscard(`Cargar «${e.title}»`))) return;
  state.deviceId = e.recommended_device;
  replaceCode(e.verilog, e.pcf, e.id);
  await run(state.inputs.switches);
}

export async function selectDevice(id) {
  if (state.busy || (id === state.deviceId && !state.failure)) return;
  state.deviceId = id;
  changed();
  await synthesize();
}

/** Cambia `targetMhz`, `useDsp` o `useCarry` y repite la síntesis. */
export async function setOption(key, value) {
  if (state.busy || state[key] === value) return;
  state[key] = value;
  changed();
  await synthesize();
}

/** Chip más pequeño en el que caben los recursos indicados. */
export const fittingDevice = (utilization) =>
  state.devices.find((d) =>
    utilization.every((r) => r.used <= { LUT4: d.lut4, DFF: d.dff, BRAM: d.bram, IO: d.io, DSP: d.dsp }[r.kind]),
  );

export function editCode(text) {
  state.code = text;
  changed();
}

export function editPcf(text) {
  dismissNotice('pins');
  if (state.netlist) {
    state.netlist.pcf = text;
    saveNetlist();
  } else {
    state.pcf = text;
    state.pcfTouched = true;
  }
  changed();
}

export async function backToVerilog() {
  setNetlist(null);
  state.failure = null;
  state.program = null;
  state.leftTab = 'verilog';
  changed();
  emit('replaced');
  await synthesize();
}

const isPins = (file) => /\.pcf$/i.test(file.name);
const isVerilog = (file) => /\.s?v$/i.test(file.name);

/** Abre un diseño (Verilog o netlist JSON), unos pines o las dos cosas a la vez. */
export async function importFiles(files) {
  const names = files.map((f) => `«${f.name}»`).join(', ');
  const fail = (text) => notice('file', { kind: 'error', text });
  if (state.busy) {
    notice('file', { kind: 'warning', text: `No se ha abierto ${names} porque hay una síntesis en marcha. Repítelo cuando termine.` });
    return;
  }
  dismissNotice('file');
  const designs = files.filter((f) => !isPins(f));
  const pins = files.filter(isPins);
  if (designs.length > 1 || pins.length > 1) {
    fail(`Solo se puede abrir un diseño cada vez, con su .pcf si lo tiene, y han llegado ${files.length} ficheros: ${names}. Si el diseño tiene varios módulos, júntalos en un único .v.`);
    return;
  }
  const texts = new Map();
  for (const file of files) {
    if (file.size > MAX_FILE) return fail(`«${file.name}» ocupa demasiado: el máximo son ${MAX_FILE / 1024 / 1024} MB.`);
    try {
      texts.set(file, await file.text());
    } catch {
      return fail(`No se ha podido leer «${file.name}».`);
    }
    if (texts.get(file).includes('\u0000')) return fail(`«${file.name}» no es un fichero de texto.`);
  }
  const [design] = designs;
  const pcf = pins.length ? texts.get(pins[0]) : '';
  if (!design) {
    editPcf(pcf);
    state.leftTab = 'pcf';
    emit('replaced');
    return;
  }
  const text = texts.get(design);
  let turnOff = 0;
  if (text.trimStart().startsWith('{')) {
    setNetlist({ name: design.name, text, hash: fingerprint([text]), pcf });
    state.failure = null;
    state.program = null;
    state.leftTab = 'json';
    changed();
    emit('replaced');
  } else if (isVerilog(design)) {
    if (!(await mayDiscard(`Abrir «${design.name}»`))) return;
    replaceCode(text, pcf, null);
    turnOff = state.inputs.switches;
  } else {
    fail(`No sé abrir «${design.name}»: se admiten netlists JSON de Yosys, Verilog (.v) y pines (.pcf).`);
    return;
  }
  state.deviceId ??= deviceById('edu1k').id;
  await run(turnOff);
}
