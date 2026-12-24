// Cola única de peticiones de simulación, mandos de la placa y reloj automático.

import * as api from './api.js';
import { emit, save, state } from './store.js';
import { notice } from './ui.js';

let tail = Promise.resolve();
let queued = 0;
let queuedInputs = 0;
let resynthesize = () => {};
let reloadReport = () => {};
let viewOptions = () => ({});

/** `options()` devuelve lo que necesita la vista activa: `samples`, `signals`, `bram`. */
export function configure({ options, onLostDesign, onOtherDesign }) {
  viewOptions = options;
  resynthesize = onLostDesign;
  reloadReport = onOtherDesign;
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
  stopClock();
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

/**
 * Muestra el estado que ha devuelto el servidor. Si es de un diseño distinto al del informe (una síntesis
 * abandonada al recargar la página que ha terminado después), primero hay que pedir el informe nuevo.
 */
export function setSim(sim) {
  if (sim.design !== state.report.design) {
    reloadReport();
    return;
  }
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

/** Pasos en cola o en curso. */
let stepping = 0;
/** Botones que han cambiado después del último paso: ningún flanco ha visto todavía cómo están. */
let unseen = 0;

export async function step(cycles) {
  unseen = 0;
  stepping++;
  await send('/sim/step', { cycles });
  stepping--;
}

export function reset() {
  return send('/sim/reset', {});
}

const pressed = ({ buttons, reset }) => buttons | (reset ? 32 : 0);

/** Cambio de mandos: se ve al instante y cada transición llega al servidor en orden. */
export async function setInputs(change) {
  const old = pressed(state.inputs);
  state.inputs = { ...state.inputs, ...change };
  const now = pressed(state.inputs);
  if (state.auto) catchUp((unseen & (old ^ now)) !== 0);
  unseen |= old ^ now;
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
/** Cambia al arrancar o parar: un `tick` que vuelve de una petición de otro arranque no debe continuar. */
let run = 0;
let last = 0;
/** Ciclos pendientes de pedir; negativo si se ha adelantado alguno. */
let owed = 0;

export function setAuto(on) {
  if (on === state.auto || (on && !state.report)) return;
  if (on) setTurbo(false);
  state.auto = on;
  if (on) startTicking();
  else stopTicking();
  emit('clock');
  // Al parar, las vistas recuperan la ventana completa que no se pide en cada tic.
  if (!on && state.sim) refresh();
}

export function setHz(hz) {
  state.hz = hz;
  if (state.auto) startTicking();
  save();
  emit('clock');
}

function stopTicking() {
  run++;
  clearTimeout(timer);
}

function startTicking() {
  stopTicking();
  last = performance.now();
  owed = 0;
  schedule();
}

function schedule() {
  timer = setTimeout(tick, Math.max(TICK_MS, Math.min(1000 / state.hz, 1000)));
}

/** Ciclos enteros que han vencido desde la última vez; quien llama debe ejecutarlos. */
function takeDue() {
  const now = performance.now();
  // Si el servidor no da abasto se pierden ciclos, no se acumulan.
  owed = Math.min(owed + ((now - last) * state.hz) / 1000, Math.max(1, state.hz / 2));
  last = now;
  const cycles = Math.max(0, Math.floor(owed + 1e-3));
  owed -= cycles;
  return cycles;
}

/**
 * Antes de mover un mando se ejecutan los ciclos que ya tocaban con los mandos como estaban. Con `missed`,
 * cambia otra vez un botón que ningún flanco ha visto como estaba: se adelanta un ciclo para que ni una
 * pulsación más corta que el periodo ni la pausa entre dos se pierdan.
 */
function catchUp(missed) {
  const cycles = stepping > 0 ? 0 : takeDue();
  if (cycles > 0) step(cycles);
  else if (missed) {
    owed = Math.max(owed - 1, -1);
    step(1);
  }
}

async function tick() {
  const mine = run;
  const cycles = queued === 0 ? takeDue() : 0;
  if (cycles > 0) await step(cycles);
  if (mine === run && !document.hidden) schedule();
}

document.addEventListener('visibilitychange', () => {
  if (!state.auto) return;
  if (document.hidden) stopTicking();
  else startTicking();
});

// ---------------------------------------------------------------- Modo turbo

/** Velocidad real, medida cada medio segundo: imágenes y ciclos por segundo. */
export const turboRate = { fps: 0, cycles: 0 };
let burst = 0;

/** Una ráfaga de ciclos por cada imagen del navegador, sin grabar ondas. */
export function setTurbo(on) {
  if (on === state.turbo || (on && !state.report)) return;
  if (on) setAuto(false);
  state.turbo = on;
  burst++;
  if (on) runBursts(burst);
  emit('turbo');
}

/** Detiene el reloj automático y el modo turbo. */
export function stopClock() {
  setAuto(false);
  setTurbo(false);
}

export function setTurboCycles(n) {
  state.turboCycles = n;
  save();
}

async function runBursts(mine) {
  let [since, frames, cycle] = [performance.now(), 0, state.sim?.cycle ?? 0];
  Object.assign(turboRate, { fps: 0, cycles: 0 });
  while (mine === burst) {
    // Con la pestaña oculta el navegador no da más fotogramas, y el turbo se detiene solo.
    await new Promise(requestAnimationFrame);
    if (mine !== burst || !(await send('/sim/run-burst', { cycles: state.turboCycles }))) return;
    frames++;
    const elapsed = performance.now() - since;
    if (elapsed < 500 || mine !== burst) continue;
    const now = state.sim?.cycle ?? 0;
    Object.assign(turboRate, { fps: (frames * 1000) / elapsed, cycles: Math.max(0, ((now - cycle) * 1000) / elapsed) });
    [since, frames, cycle] = [performance.now(), 0, now];
    emit('turbo');
  }
}

// ---------------------------------------------------------------- Puerto serie

/** Escribe en el terminal serie. Devuelve `false` si el servidor no lo acepta. */
export function sendSerial(body) {
  return enqueue(async () => {
    if (!state.report) return false;
    try {
      await api.post('/board/uart/send', body);
      if (state.sim) setSim(await api.get('/sim/state', viewOptions()));
      return true;
    } catch (e) {
      reportFailure(e, refresh);
      return false;
    }
  });
}
