// Estado de la aplicación, avisos de cambio y persistencia local.

import { readJson, write } from './storage.js';

const KEY = 'fpga-studio.v1';
const NETLIST_KEY = 'fpga-studio.netlist';
/** Cada pestaña recupera lo suyo; `localStorage`, lo último guardado por cualquiera, es para las pestañas nuevas. */
const AREAS = ['sessionStorage', 'localStorage'];
/** Los navegadores limitan cada almacén a unos 5 MB en total. */
const MAX_STORED_NETLIST = 2_000_000;

export const state = {
  // Catálogo
  examples: [],
  programs: [],
  devices: [],
  // Fuente en edición
  code: '',
  pcf: '',
  /** El usuario ha tocado los pines: dejan de considerarse los del ejemplo aunque coincidan. */
  pcfTouched: false,
  /** Texto de partida (`code` + `pcf`), para saber si el usuario ha editado algo. */
  baseline: '',
  exampleId: null,
  deviceId: null,
  /** Opciones de síntesis: reloj objetivo, bloques DSP y cadenas de acarreo. */
  targetMhz: 50,
  useDsp: true,
  useCarry: true,
  /** Velocidad del terminal serie de la placa. */
  uartCyclesPerBit: 8,
  /** Netlist importada: `{ name, text, hash, pcf }`; `text` es null si no se pudo conservar al recargar. */
  netlist: null,
  /** Programas en edición por modo: `{ mips: { source, preset }, … }`. */
  asm: {},
  /** Último programa cargado en una BRAM: `{ memory, width, depth, mode, source }`; se repone al sintetizar. */
  program: null,
  // Interfaz
  leftTab: 'verilog',
  centreTab: 'chip',
  layout: { left: null, right: null, leftOpen: true, rightOpen: true },
  hz: 5,
  // Resultados
  report: null,
  /** Último fallo de síntesis: `{ message, diagnostics, utilization, deviceId }`. */
  failure: null,
  /** El texto ha cambiado durante la síntesis: las líneas de los diagnósticos son las del texto anterior. */
  outdated: false,
  busy: false,
  /** Última respuesta de `/api/sim/*`. */
  sim: null,
  /** Palabras del listado de `program`, con su línea de código; `null` si se cargó antes de abrir la página. */
  programWords: null,
  /** Mandos de la placa tal como los ve el usuario (se adelantan a la respuesta del servidor). */
  inputs: { switches: 0, buttons: 0, reset: false },
  auto: false,
  /** Modo turbo de la pantalla: ráfagas de `turboCycles` ciclos por imagen. */
  turbo: false,
  turboCycles: 4096,
  /** Memoria que se vigila en «Programa BRAM». */
  watched: null,
  /** Evaluador: suite en edición `{ preset, text }`. */
  suite: null,
};

const listeners = new Map();

/** Temas: catalog, source, replaced, design, program, busy, sim, inputs, clock, turbo, tab, layout. */
export function on(topics, fn) {
  for (const t of topics.split(' ')) {
    if (!listeners.has(t)) listeners.set(t, []);
    listeners.get(t).push(fn);
  }
}

export function emit(topic) {
  for (const fn of listeners.get(topic) ?? []) fn();
}

const isText = (v) => typeof v === 'string';
const isObject = (v) => typeof v === 'object' && v !== null && !Array.isArray(v);
const isWidth = (v) => v === null || Number.isFinite(v);
const onlyValid = (o, valid) => (isObject(o) ? Object.fromEntries(Object.entries(o).filter(([k, v]) => valid(v, k))) : {});

/** Límites del reloj objetivo que admite el servidor. */
export const isTargetMhz = (v) => Number.isFinite(v) && v >= 0.1 && v <= 1000;

/** Lo que se guarda y cómo se comprueba al leerlo: puede ser de otra versión o estar manipulado. */
const PERSISTED = {
  code: isText, pcf: isText, baseline: isText, pcfTouched: (v) => typeof v === 'boolean',
  exampleId: isText, deviceId: isText, leftTab: isText, centreTab: isText,
  hz: (v) => Number.isFinite(v) && v >= 1,
  targetMhz: (v) => isTargetMhz(v), useDsp: (v) => typeof v === 'boolean', useCarry: (v) => typeof v === 'boolean',
  uartCyclesPerBit: (v) => Number.isInteger(v) && v >= 2 && v <= 65535,
  turboCycles: (v) => Number.isInteger(v) && v >= 1 && v <= 50_000,
  suite: (v) => isObject(v) && isText(v.text) && (v.preset === null || isText(v.preset)),
  asm: isObject, layout: isObject,
  program: (v) => isObject(v) && [v.memory, v.mode, v.source].every(isText),
};

/** Devuelve `false` si no había nada guardado (primera visita) o no servía. */
export function restore() {
  for (const area of AREAS) {
    const saved = readJson(area, KEY);
    if (!isObject(saved) || ![saved.code, saved.pcf, saved.baseline].every(isText)) continue;
    const { layout } = state;
    Object.assign(state, onlyValid(saved, (v, k) => PERSISTED[k]?.(v)));
    state.asm = onlyValid(state.asm, (v) => isObject(v) && isText(v.source));
    state.layout = { ...layout, ...onlyValid(state.layout, (v, k) => (k.endsWith('Open') ? typeof v === 'boolean' : isWidth(v))) };
    const n = readJson(area, NETLIST_KEY);
    state.netlist = isObject(n) && [n.name, n.hash, n.pcf, n.text ?? ''].every(isText) ? n : null;
    // Una pestaña nueva se queda con su propia copia.
    save();
    saveNetlist();
    return state.baseline !== '';
  }
  return false;
}

let timer = 0;

export function save() {
  clearTimeout(timer);
  timer = setTimeout(flush, 250);
}

function flush() {
  clearTimeout(timer);
  timer = 0;
  const text = JSON.stringify(Object.fromEntries(Object.keys(PERSISTED).map((k) => [k, state[k]])));
  // Si no cabe, mejor nada que una versión antigua que taparía la de `localStorage`.
  for (const area of AREAS) if (!write(area, KEY, text) && area === 'sessionStorage') write(area, KEY, null);
}
addEventListener('pagehide', () => timer && flush());

export function setNetlist(netlist) {
  state.netlist = netlist;
  saveNetlist();
}

export function saveNetlist() {
  const n = state.netlist;
  const bare = n && JSON.stringify({ ...n, text: null });
  const full = n && (n.text?.length > MAX_STORED_NETLIST ? bare : JSON.stringify(n));
  for (const area of AREAS) if (!write(area, NETLIST_KEY, full)) write(area, NETLIST_KEY, bare);
}

/** Lo que se sintetizaría ahora mismo. */
export function currentSource() {
  const n = state.netlist;
  const options = { device_id: state.deviceId, use_dsp: state.useDsp, use_carry_chains: state.useCarry, target_freq_mhz: state.targetMhz };
  return n
    ? { kind: 'yosys', source: n.text, pcf: n.pcf, ...options }
    : { kind: 'verilog', source: state.code, pcf: state.pcf, ...options };
}

/** Huella de 64 bits (dos FNV-1a) de una lista de textos. */
export function fingerprint(parts) {
  let a = 0x811c9dc5;
  let b = 0x1000193;
  for (const part of parts) {
    for (let i = 0; i < part.length; i++) {
      const c = part.charCodeAt(i);
      a = Math.imul(a ^ c, 0x01000193);
      b = Math.imul(b ^ c, 0x5bd1e995);
    }
    a = Math.imul(a ^ 0x1ff, 0x01000193);
  }
  return `${(a >>> 0).toString(16)}-${(b >>> 0).toString(16)}`;
}

/** Huella del fuente en edición; la de una netlist (que puede ser enorme) se calcula al importarla. */
export function sourceKey(s = currentSource()) {
  const options = [s.device_id, s.use_dsp, s.use_carry_chains, s.target_freq_mhz].join();
  return fingerprint([s.kind, options, s.pcf, state.netlist ? state.netlist.hash : s.source]);
}

/** `report.tag` es la huella del fuente que generó el informe: se envía con él y el servidor la devuelve. */
export const isDirty = () => state.report !== null && sourceKey() !== state.report.tag;
export const joined = (code, pcf) => `${code}\u0000${pcf}`;
export const isEdited = () => state.code.trim() !== '' && joined(state.code, state.pcf) !== state.baseline;
export const deviceById = (id) => state.devices.find((d) => d.id === id);

/** Ejemplo del que procede el diseño en edición, o `undefined`. */
export const currentExample = () => (state.netlist ? undefined : state.examples.find((e) => e.id === state.exampleId));

const GRAVITY = { error: 0, warning: 1, info: 2 };

/** Diagnósticos de la última síntesis, haya funcionado o no, con los más graves delante. */
export const diagnostics = () =>
  ((state.failure ?? state.report)?.diagnostics ?? []).toSorted((a, b) => GRAVITY[a.severity] - GRAVITY[b.severity]);
