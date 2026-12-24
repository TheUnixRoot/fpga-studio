// Cliente de la API REST.

import { read, write } from './storage.js';
import { dismissNotice } from './ui.js';

const TIMEOUT_MS = 120_000;

/** Respuesta de error del servidor, con sus diagnósticos. */
export class ApiError extends Error {
  constructor(status, body) {
    super(body?.error || `El servidor ha respondido con el código ${status}`);
    this.status = status;
    this.diagnostics = body?.diagnostics ?? [];
    this.utilization = body?.utilization ?? null;
    /** Chip en el que sí cabría el diseño. */
    this.suggested = body?.suggested_device ?? null;
  }
}

/** No se ha podido hablar con el servidor. */
export class NetworkError extends Error {
  constructor() {
    super('No hay conexión con el servidor de fpga-studio');
  }
}

const KEY = 'fpga-studio.session';
/** Lo que se espera a que otra pestaña diga que ya usa la misma sesión. */
const CLAIM_MS = 100;

/** `fresh`: el servidor aún no la conoce, así que no hay nada que recuperar. */
export const session = { id: read('sessionStorage', KEY), fresh: false };

function renewSession() {
  const bytes = crypto.getRandomValues(new Uint8Array(12));
  session.id = `web-${[...bytes].map((b) => b.toString(16).padStart(2, '0')).join('')}`;
  session.fresh = true;
  write('sessionStorage', KEY, session.id);
}

/**
 * Cada pestaña maneja su propia placa, pero duplicarla copia también el identificador de sesión: se pregunta
 * a las demás y, si alguna lo usa, se estrena otro. Entre dos que preguntan a la vez gana el número menor.
 */
async function claimSession() {
  let channel;
  try {
    channel = new BroadcastChannel(KEY);
  } catch {
    // Sin canal no se puede preguntar; `setSim` detecta de todas formas que el diseño ya no es el suyo.
  }
  const [me] = crypto.getRandomValues(new Uint32Array(1));
  let settled = !session.id;
  let lose = () => {};
  if (channel) {
    channel.onmessage = ({ data: d }) => {
      if (d.id !== session.id || (d.to ?? me) !== me) return;
      if (d.to !== undefined) lose();
      else if (settled || d.from > me) channel.postMessage({ id: d.id, to: d.from });
      else lose();
    };
  }
  if (!settled && channel) {
    const taken = await new Promise((done) => {
      lose = () => done(true);
      channel.postMessage({ id: session.id, from: me });
      setTimeout(() => done(false), CLAIM_MS);
    });
    lose = () => {};
    if (taken) session.id = null;
  }
  if (!session.id) renewSession();
  settled = true;
}

/** Se cumple cuando `session` es definitiva; las peticiones que la usan ya la esperan. */
export const sessionReady = claimSession();

/** `interpret(texto, respuesta)` interpreta una respuesta correcta. */
async function request(path, options, interpret = parse) {
  let response;
  let text;
  try {
    response = await fetch(`/api${path}`, { ...options, signal: AbortSignal.timeout(TIMEOUT_MS) });
    text = await response.text();
  } catch {
    throw new NetworkError();
  }
  dismissNotice('net');
  if (response.ok) return interpret(text, response);
  let body = null;
  try {
    body = JSON.parse(text);
  } catch {
    // Lo que ha respondido no es fpga-studio; basta el código de estado.
  }
  throw new ApiError(response.status, body);
}

function parse(text) {
  try {
    return JSON.parse(text);
  } catch {
    throw new ApiError(502, { error: 'El servidor ha enviado una respuesta que no es JSON' });
  }
}

async function query(path, params) {
  await sessionReady;
  const q = new URLSearchParams({ session: session.id });
  for (const [k, v] of Object.entries(params)) if (v !== undefined) q.set(k, v);
  return `${path}?${q}`;
}

/** Sin `params`, la petición no depende de la sesión. */
export const get = async (path, params) => request(params ? await query(path, params) : path, {});

export async function post(path, body) {
  await sessionReady;
  return request(path, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ session: session.id, ...body }),
  });
}

/** Volcado VCD de la sesión: `{ name, text }`. */
export const getVcd = async () =>
  request(await query('/sim/vcd', {}), {}, (text, response) => ({
    name: /filename="([^"]+)"/.exec(response.headers.get('Content-Disposition'))?.[1] ?? 'fpga-studio.vcd', text,
  }));
