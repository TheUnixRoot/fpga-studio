// Cliente de la API REST.

const TIMEOUT_MS = 120_000;

/** Respuesta de error del servidor, con sus diagnósticos. */
export class ApiError extends Error {
  constructor(status, body) {
    super(body?.error || `El servidor ha respondido con el código ${status}`);
    this.status = status;
    this.diagnostics = body?.diagnostics ?? [];
    this.utilization = body?.utilization ?? null;
  }
}

/** No se ha podido hablar con el servidor. */
export class NetworkError extends Error {
  constructor() {
    super('No hay conexión con el servidor de fpga-studio');
  }
}

const KEY = 'fpga-studio.session';

function loadSession() {
  const saved = sessionStorage.getItem(KEY);
  if (saved) return { id: saved, fresh: false };
  const bytes = crypto.getRandomValues(new Uint8Array(12));
  const id = `web-${[...bytes].map((b) => b.toString(16).padStart(2, '0')).join('')}`;
  sessionStorage.setItem(KEY, id);
  return { id, fresh: true };
}

export const session = loadSession();

async function request(path, options) {
  let response;
  let body = null;
  try {
    response = await fetch(`/api${path}`, { ...options, signal: AbortSignal.timeout(TIMEOUT_MS) });
    const text = await response.text();
    try {
      body = JSON.parse(text);
    } catch {
      if (response.ok) throw new ApiError(502, { error: 'El servidor ha enviado una respuesta que no es JSON' });
    }
  } catch (e) {
    throw e instanceof ApiError ? e : new NetworkError();
  }
  if (!response.ok) throw new ApiError(response.status, body);
  return body;
}

function query(params) {
  const q = new URLSearchParams({ session: session.id });
  for (const [k, v] of Object.entries(params)) if (v !== undefined) q.set(k, v);
  return q;
}

export const get = (path, params) => request(params ? `${path}?${query(params)}` : path, {});

export const post = (path, body) =>
  request(path, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ session: session.id, ...body }),
  });

export const vcdUrl = () => `/api/sim/vcd?${query({})}`;
