// Cola única de peticiones de simulación, mandos de la placa y reloj automático.

import * as api from './api.js';
import { emit, save, state } from './store.js';
import { dismissNotice, notice } from './ui.js';

let tail = Promise.resolve();
let queued = 0;
let queuedInputs = 0;
let resynthesize = () => {};
let viewOptions = () => ({});

/** `options()` devuelve lo que necesita la vista activa: `samples`, `signals`, `bram`. */
export function configure({ options, onLostDesign }) {
  viewOptions = options;
  resynthesize = onLostDesign;
}

/** Ejecuta `job` cuando terminen todas las peticiones anteriores. */
export function enqueue(job) {
  queued++;
  const result = tail.then(job).finally(() => queued--);
  tail = result.catch(() => {});
  return result;
}

/** Aviso para un fallo que no tiene un sitio propio en la interfaz. */
export function reportFailure(error, retry) {
  setAuto(false);
  if (error instanceof api.NetworkError) {
    notice('net', {
      kind: 'error',
      text: `${error.message}. Tu código está a salvo en este navegador.`,
      action: 'Reintentar',
      onAction: retry,
    });
  } else if (error.status === 409) {
    notice('sim', {
      kind: 'warning',
      text: 'El servidor ya no conserva este diseño (se ha reiniciado o la sesión ha caducado).',
      action: 'Volver a sintetizar',
      onAction: () => resynthesize(),
    });
  } else {
    notice('sim', { kind: 'error', text: error.message ?? 'Error inesperado' });
  }
}

export function setSim(sim) {
  dismissNotice('net');
  state.sim = sim;
  if (queuedInputs === 0) {
    const { switches, buttons, reset } = sim.board;
    const i = state.inputs;
    if (i.switches !== switches || i.buttons !== buttons || i.reset !== reset) {
      state.inputs = { switches, buttons, reset };
      emit('inputs');
    }
  }
  emit('sim');
}

/** Petición de simulación: el estado devuelto pasa a ser el visible. Nunca rechaza. */
function send(path, body) {
  return enqueue(async () => {
    if (!state.report) return false;
    try {
      setSim(await api.post(path, { ...viewOptions(), ...body }));
      return true;
    } catch (e) {
      reportFailure(e, refresh);
      return false;
    }
  });
}

export const step = (cycles) => send('/sim/step', { cycles });

export function reset() {
  return send('/sim/reset', {});
}

/** Cambio de mandos: se ve al instante y cada transición llega al servidor en orden. */
export async function setInputs(change) {
  state.inputs = { ...state.inputs, ...change };
  emit('inputs');
  const { switches, buttons, reset } = state.inputs;
  queuedInputs++;
  await enqueue(async () => {
    queuedInputs--;
    if (!state.report) return;
    try {
      setSim(await api.post('/sim/inputs', { ...viewOptions(), switches, buttons, reset }));
    } catch (e) {
      if (state.sim && queuedInputs === 0) setSim(state.sim);
      reportFailure(e, refresh);
    }
  });
}

/** Vuelve a pedir el estado actual con los datos que necesita la vista activa. */
export function refresh() {
  return enqueue(async () => {
    if (!state.report) return;
    try {
      setSim(await api.get('/sim/state', viewOptions()));
    } catch (e) {
      reportFailure(e, refresh);
    }
  });
}

// ---------------------------------------------------------------- Reloj automático

const TICK_MS = 50;
let timer = 0;
let last = 0;
let owed = 0;

export function setAuto(on) {
  if (on === state.auto || (on && !state.report)) return;
  state.auto = on;
  clearTimeout(timer);
  if (on) startTicking();
  emit('clock');
  // Al parar, las vistas recuperan la ventana completa que no se pide en cada tic.
  if (!on && state.sim) refresh();
}

export function setHz(hz) {
  state.hz = hz;
  owed = 0;
  save();
  emit('clock');
}

function startTicking() {
  last = performance.now();
  owed = 0;
  schedule();
}

function schedule() {
  timer = setTimeout(tick, Math.max(TICK_MS, Math.min(1000 / state.hz, 1000)));
}

async function tick() {
  const now = performance.now();
  // Si el servidor no da abasto se pierden ciclos, no se acumulan.
  owed = Math.min(owed + ((now - last) * state.hz) / 1000, Math.max(1, state.hz / 2));
  last = now;
  const cycles = Math.floor(owed + 1e-3);
  if (cycles > 0 && queued === 0) {
    owed = Math.max(0, owed - cycles);
    await step(cycles);
  }
  if (state.auto && !document.hidden) schedule();
}

document.addEventListener('visibilitychange', () => {
  if (!state.auto) return;
  clearTimeout(timer);
  if (!document.hidden) startTicking();
});
