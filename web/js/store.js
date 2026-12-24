// Estado de la aplicación, avisos de cambio y persistencia local.

const KEY = 'fpga-studio.v1';
const NETLIST_KEY = 'fpga-studio.netlist';
const SYNTH_KEY = 'fpga-studio.synth';
/** Los navegadores limitan localStorage a unos 5 MB en total. */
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
  /** Netlist importada: `{ name, text, hash, pcf }`; `text` es null si no se pudo conservar al recargar. */
  netlist: null,
  /** Programas en edición por modo: `{ mips: { source, preset }, … }`. */
  asm: {},
  // Interfaz
  leftTab: 'verilog',
  centreTab: 'chip',
  layout: { left: null, right: null, leftOpen: true, rightOpen: true },
  hz: 5,
  // Resultados
  report: null,
  /** Huella del fuente que generó `report`. */
  reportKey: null,
  /** Último fallo de síntesis: `{ message, diagnostics, utilization, deviceId }`. */
  failure: null,
  busy: false,
  /** Última respuesta de `/api/sim/*`. */
  sim: null,
  /** Mandos de la placa tal como los ve el usuario (se adelantan a la respuesta del servidor). */
  inputs: { switches: 0, buttons: 0, reset: false },
  auto: false,
  /** Memoria que se vigila en «Programa BRAM». */
  watched: null,
};

const listeners = new Map();

/** Temas: catalog, source, design, busy, sim, inputs, clock, tab. */
export function on(topics, fn) {
  for (const t of topics.split(' ')) {
    if (!listeners.has(t)) listeners.set(t, []);
    listeners.get(t).push(fn);
  }
}

export function emit(topic) {
  for (const fn of listeners.get(topic) ?? []) fn();
}

const PERSISTED = ['code', 'pcf', 'pcfTouched', 'baseline', 'exampleId', 'deviceId', 'asm', 'leftTab', 'centreTab', 'layout', 'hz'];

/** Devuelve `false` si no había nada guardado (primera visita). */
export function restore() {
  let saved = null;
  try {
    saved = JSON.parse(localStorage.getItem(KEY));
    state.netlist = JSON.parse(localStorage.getItem(NETLIST_KEY));
    state.reportKey = sessionStorage.getItem(SYNTH_KEY);
  } catch {
    // Datos dañados o almacenamiento bloqueado: se empieza de cero.
  }
  if (!saved || typeof saved !== 'object') return false;
  for (const k of PERSISTED) if (saved[k] !== undefined && saved[k] !== null) state[k] = saved[k];
  return state.baseline !== '';
}

let timer = 0;

export function save() {
  clearTimeout(timer);
  timer = setTimeout(flush, 250);
}

function flush() {
  clearTimeout(timer);
  timer = 0;
  write(localStorage, KEY, JSON.stringify(Object.fromEntries(PERSISTED.map((k) => [k, state[k]]))));
}
addEventListener('pagehide', () => timer && flush());

function write(storage, key, value) {
  try {
    if (value === null) storage.removeItem(key);
    else storage.setItem(key, value);
  } catch {
    // Sin espacio o sin permiso: la aplicación sigue funcionando sin persistencia.
  }
}

export function setNetlist(netlist) {
  state.netlist = netlist;
  saveNetlist();
}

export function saveNetlist() {
  const n = state.netlist;
  const stored = n && n.text?.length > MAX_STORED_NETLIST ? { ...n, text: null } : n;
  write(localStorage, NETLIST_KEY, stored && JSON.stringify(stored));
}

export function setReport(report, key) {
  state.report = report;
  state.reportKey = key;
  if (key !== null) write(sessionStorage, SYNTH_KEY, key);
}

/** Lo que se sintetizaría ahora mismo. */
export function currentSource() {
  const n = state.netlist;
  return n
    ? { kind: 'yosys', source: n.text, pcf: n.pcf, device_id: state.deviceId }
    : { kind: 'verilog', source: state.code, pcf: state.pcf, device_id: state.deviceId };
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
  return fingerprint([s.kind, s.device_id, s.pcf, state.netlist ? state.netlist.hash : s.source]);
}

export const isDirty = () => state.report !== null && sourceKey() !== state.reportKey;
export const joined = (code, pcf) => `${code}\u0000${pcf}`;
export const isEdited = () => state.code.trim() !== '' && joined(state.code, state.pcf) !== state.baseline;
export const deviceById = (id) => state.devices.find((d) => d.id === id);

/** Ejemplo del que procede el diseño en edición, o `undefined`. */
export const currentExample = () => (state.netlist ? undefined : state.examples.find((e) => e.id === state.exampleId));

const GRAVITY = { error: 0, warning: 1, info: 2 };

/** Diagnósticos de la última síntesis, haya funcionado o no, con los más graves delante. */
export const diagnostics = () =>
  ((state.failure ?? state.report)?.diagnostics ?? []).toSorted((a, b) => GRAVITY[a.severity] - GRAVITY[b.severity]);
