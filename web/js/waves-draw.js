// Dibujo de las ondas y de la regla de ciclos. `view = { start, px }`: ciclo del borde izquierdo y píxeles por ciclo.

import { changeAt, format, niceStep } from './waves-format.js';
import { integer } from './ui.js';

const ROW = 26;
const TOP = 5;
const BOTTOM = ROW - 6;
const FONT = '11px "JetBrains Mono", "Cascadia Mono", Menlo, Consolas, "DejaVu Sans Mono", monospace';
const CHAR = 6.7;
const COLOURS = { bit: '#74cf9b', bus: '#82b4f2', clock: '#94a3b4', cursor: '#3ec1d3', marker: '#dcb877', grid: '#1c232d', text: '#e6edf3' };

/** `lines`: filas visibles `{ signal, clock, format }` (signal sin datos = fila vacía). */
export function drawWaves(ctx, w, h, { lines, first, count, view, scrollTop, cursor, marker }) {
  ctx.font = FONT;
  ctx.textBaseline = 'middle';
  drawGrid(ctx, w, h, view);
  const x = (cycle) => (cycle - view.start) * view.px;
  const end = first + count;
  const from = Math.max(0, Math.floor(view.start - first));
  const to = Math.min(count, Math.ceil(view.start - first + w / view.px));
  const top = Math.floor(scrollTop / ROW);
  for (let i = top; i < Math.min(lines.length, top + Math.ceil(h / ROW) + 1); i++) {
    const line = lines[i];
    const y = i * ROW - scrollTop;
    ctx.fillStyle = COLOURS.grid;
    ctx.fillRect(0, Math.round(y + ROW) - 1, w, 1);
    if (!line.shown || to <= from) continue;
    if (line.clock) drawClock(ctx, y, x, first + from, first + to, view.px);
    else if (line.signal && line.width === 1) drawBit(ctx, line.signal.changes, y, x, first, from, to);
    else if (line.signal) drawBus(ctx, line, y, x, first, from, to, w);
  }
  // Fuera de lo capturado no hay datos.
  ctx.fillStyle = '#0a0d1299';
  if (x(end) < w) ctx.fillRect(Math.max(0, x(end)), 0, w, h);
  if (marker !== null) vertical(ctx, x(marker) + view.px / 2, h, COLOURS.marker, [4, 3]);
  if (cursor !== null) {
    ctx.fillStyle = '#3ec1d31c';
    ctx.fillRect(x(cursor), 0, view.px, h);
    vertical(ctx, x(cursor) + view.px / 2, h, COLOURS.cursor, []);
  }
}

function vertical(ctx, x, h, colour, dash) {
  ctx.save();
  ctx.setLineDash(dash);
  ctx.strokeStyle = colour;
  ctx.lineWidth = 1;
  ctx.beginPath();
  ctx.moveTo(Math.round(x) + 0.5, 0);
  ctx.lineTo(Math.round(x) + 0.5, h);
  ctx.stroke();
  ctx.restore();
}

function ticks(view, w, visit) {
  const step = niceStep(view.px, 56);
  for (let c = Math.ceil(view.start / step) * step; (c - view.start) * view.px < w; c += step) visit(c, (c - view.start) * view.px);
}

function drawGrid(ctx, w, h, view) {
  ctx.fillStyle = COLOURS.grid;
  ticks(view, w, (_, x) => ctx.fillRect(Math.round(x), 0, 1, h));
}

/** El ciclo empieza con el flanco de subida, igual que en el VCD. */
function drawClock(ctx, y, x, from, to, px) {
  ctx.strokeStyle = COLOURS.clock;
  if (px < 5) {
    ctx.fillStyle = `${COLOURS.clock}55`;
    ctx.fillRect(x(from), y + TOP, x(to) - x(from), BOTTOM - TOP);
    return;
  }
  ctx.lineWidth = 1.2;
  ctx.beginPath();
  for (let c = from; c < to; c++) {
    ctx.moveTo(x(c), y + BOTTOM);
    ctx.lineTo(x(c), y + TOP);
    ctx.lineTo(x(c) + px / 2, y + TOP);
    ctx.lineTo(x(c) + px / 2, y + BOTTOM);
    ctx.lineTo(x(c) + px, y + BOTTOM);
  }
  ctx.stroke();
}

/** Recorre los tramos de valor constante visibles. */
function runs(changes, from, to, visit) {
  for (let i = changeAt(changes, from); i < changes.length && changes[i][0] < to; i++) {
    visit(Math.max(changes[i][0], from), Math.min(changes[i + 1]?.[0] ?? to, to), changes[i][1], changes[i][0] >= from && i > 0);
  }
}

function drawBit(ctx, changes, y, x, first, from, to) {
  ctx.strokeStyle = COLOURS.bit;
  ctx.fillStyle = `${COLOURS.bit}1f`;
  ctx.lineWidth = 1.4;
  ctx.beginPath();
  let started = false;
  runs(changes, from, to, (a, b, hex) => {
    const level = y + (hex === '1' ? TOP : BOTTOM);
    if (started) ctx.lineTo(x(first + a), level);
    else ctx.moveTo(x(first + a), level);
    started = true;
    ctx.lineTo(x(first + b), level);
    if (hex === '1') ctx.fillRect(x(first + a), y + TOP, x(first + b) - x(first + a), BOTTOM - TOP);
  });
  ctx.stroke();
}

function drawBus(ctx, line, y, x, first, from, to, w) {
  const mid = y + (TOP + BOTTOM) / 2;
  ctx.strokeStyle = COLOURS.bus;
  ctx.fillStyle = COLOURS.text;
  ctx.lineWidth = 1.2;
  ctx.beginPath();
  const labels = [];
  runs(line.signal.changes, from, to, (a, b, hex, edge) => {
    const [x0, x1] = [x(first + a), x(first + b)];
    const slope = Math.min(4, (x1 - x0) / 2);
    ctx.moveTo(x0, edge || a === 0 ? mid : y + TOP);
    if (edge || a === 0) ctx.lineTo(x0 + slope, y + TOP);
    ctx.lineTo(x1 - slope, y + TOP);
    ctx.lineTo(x1, mid);
    ctx.lineTo(x1 - slope, y + BOTTOM);
    ctx.lineTo(x0 + slope, y + BOTTOM);
    if (edge || a === 0) ctx.lineTo(x0, mid);
    // Solo cuenta lo que se ve: un tramo que empieza fuera del lienzo no debe perder las primeras cifras.
    const left = Math.max(x0, 0);
    const room = Math.floor((Math.min(x1, w) - left - 10) / CHAR);
    if (room < 1) return;
    const text = format(hex, line.width, line.format);
    if (text.length <= room) labels.push([text, left + 7]);
    else if (room >= 3) labels.push([`${text.slice(0, room - 1)}…`, left + 7]);
  });
  ctx.stroke();
  for (const [text, at] of labels) ctx.fillText(text, at, mid + 0.5);
}

export function drawRuler(ctx, w, h, { view, cursor, marker }) {
  ctx.font = FONT;
  ctx.textBaseline = 'middle';
  ctx.fillStyle = '#a5afbb';
  ticks(view, w, (c, x) => {
    ctx.fillRect(Math.round(x), h - 6, 1, 6);
    ctx.fillText(integer(c), x + 4, h / 2);
  });
  const flag = (cycle, colour, letter) => {
    const text = `${letter}${integer(cycle)}`;
    const width = text.length * CHAR + 8;
    const x = Math.max(0, Math.min(w - width, (cycle - view.start + 0.5) * view.px - width / 2));
    ctx.fillStyle = colour;
    ctx.fillRect(x, 3, width, h - 7);
    ctx.fillStyle = '#04181c';
    ctx.fillText(text, x + 4, h / 2);
  };
  if (marker !== null) flag(marker, COLOURS.marker, 'B ');
  if (cursor !== null) flag(cursor, COLOURS.cursor, '');
}
