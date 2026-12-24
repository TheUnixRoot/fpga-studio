// Dibujo del chip. Unidades del mundo: 1 = un tile; `view = { k, ox, oy }` pasa a píxeles.
//
// Cada tile tiene el bloque en su esquina superior izquierda y deja a la derecha y debajo el canal de
// rutado, así que las conexiones entre vecinos discurren entre bloques, como en una FPGA real.

import { BRAM_ROWS, ranges } from './chip-model.js';

const EDGE = 0.07;
const BODY = 0.62;
const CHANNEL = 0.88;
/** En las columnas con DSP, la BRAM ocupa la parte izquierda y el DSP la derecha. */
const HALF = 0.29;
const TALL = BRAM_ROWS - 1 + BODY;
const LANES = 9;
/** Píxeles por tile a partir de los que se distinguen las cuatro celdas de un CLB. */
export const DETAIL = 17;
/** Ídem para que quepan los nombres de las LUT. */
const NAMES = 90;
const [LABEL_MIN, LABEL_MAX] = [9, 11];

export const OCCUPANCY = ['#171d26', '#1f3350', '#2a4d7d', '#3a6fb3', '#5b9ae8'];
export const CONGESTION = ['#33291a', '#5f4819', '#91691d', '#c69129', '#ffd27a'];
const CRITICAL = '#ff3b3b';
const ACCENT = '#3ec1d3';
const ACTIVE = [216, 236, 255];
/** Opacidad de una celda activa en reposo; el destello la lleva hasta 1. */
const ACTIVE_REST = 0.55;
/** Aclarado de las LUT usadas sobre el color de su CLB. */
const SLOT_TINT = 0.17;

const offset = (lane) => (((lane * 5) % LANES) / (LANES - 1) - 0.5) * 0.26;
const mono = (px) => `${px}px "JetBrains Mono", "Cascadia Mono", Menlo, Consolas, "DejaVu Sans Mono", monospace`;

const rgb = (hex) => [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16));
const mix = (under, over, alpha) => under.map((c, i) => c + (over[i] - c) * alpha);
const luminance = (colour) => {
  const [r, g, b] = colour.map((c) => (c / 255 <= 0.04045 ? c / 255 / 12.92 : ((c / 255 + 0.055) / 1.055) ** 2.4));
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
};
/** Negro o blanco, el que más contraste: siempre al menos 4,5:1. */
const inkOn = (colour) => (luminance(colour) > 0.179 ? '#000000' : '#ffffff');
const clip = (text, max) => (text.length > max ? `${text.slice(0, Math.max(0, max - 1))}…` : text);

/** Centro del hueco `slot` (0..3) de un CLB. */
const slotCentre = (x, y, slot) => [x + EDGE + BODY * (slot & 1 ? 0.75 : 0.25), y + EDGE + BODY * (slot & 2 ? 0.75 : 0.25)];

export class ChipPainter {
  constructor(model) {
    this.model = model;
    const { pads } = model.device;
    const shared = new Set(pads.filter((p) => p.slot > 0).map((p) => model.key(p.x, p.y)));
    const used = new Map(model.plan.ios.map((io) => [io.pad, io]));
    this.pads = pads.map((p) => ({ ...p, io: used.get(p.index), ...this.padShape(p, shared.has(model.key(p.x, p.y))) }));
    this.labelGap = this.closestLabels();
    this.badges = this.groupSteps();
  }

  /** Separación, en tiles, entre las dos etiquetas de pines más próximas de un mismo lado. */
  closestLabels() {
    const along = { top: [], bottom: [], left: [], right: [] };
    for (const p of this.pads) if (p.io) along[p.side].push(p.side === 'top' || p.side === 'bottom' ? p.cx : p.cy);
    const gaps = Object.values(along).flatMap((v) => v.sort((a, b) => a - b).slice(1).map((c, i) => c - v[i]));
    return Math.min(1, ...gaps);
  }

  labelSize(k) {
    return Math.max(LABEL_MIN, Math.min(LABEL_MAX, k * this.labelGap));
  }

  padShape(p, shared) {
    const { height } = this.model.device;
    const shift = shared ? (p.slot === 0 ? -0.21 : 0.21) : 0;
    const vertical = p.y === 0 || p.y === height - 1;
    const [cx, cy] = [p.x + EDGE + BODY / 2 + (vertical ? shift : 0), p.y + EDGE + BODY / 2 + (vertical ? 0 : shift)];
    const side = vertical ? (p.y === 0 ? 'top' : 'bottom') : p.x === 0 ? 'left' : 'right';
    return { cx, cy, w: vertical ? 0.3 : 0.56, h: vertical ? 0.56 : 0.3, side };
  }

  /** Pasos del camino crítico agrupados por posición, para numerarlos sin solaparse. */
  groupSteps() {
    const groups = new Map();
    this.model.steps.forEach((s, i) => {
      const key = this.model.key(s.x, s.y);
      if (!groups.has(key)) groups.set(key, { x: s.x, y: s.y, steps: [] });
      groups.get(key).steps.push(i + 1);
    });
    return [...groups.values()];
  }

  stepCentre(s) {
    if (s.kind === 'DSP') return [s.x + EDGE + BODY - HALF / 2, s.y + EDGE + BODY / 2];
    if (s.kind === 'BRAM') return [s.x + EDGE + this.bramWidth(s.x) / 2, s.y + EDGE + BODY / 2];
    if (s.kind !== 'IO') return slotCentre(s.x, s.y, s.slot);
    const pad = this.pads.find((p) => p.x === s.x && p.y === s.y && p.slot === s.slot);
    return pad ? [pad.cx, pad.cy] : [s.x + 0.5, s.y + 0.5];
  }

  bramWidth(x) {
    return this.model.dspColumns.has(x) ? HALF : BODY;
  }

  begin(ctx, view) {
    this.ctx = ctx;
    this.view = view;
    this.px = (x) => x * view.k + view.ox;
    this.py = (y) => y * view.k + view.oy;
  }

  rect(x, y, w, h, fill, stroke, lineWidth = 1) {
    const { ctx, view: { k } } = this;
    const [a, b] = [Math.round(this.px(x)), Math.round(this.py(y))];
    const [c, d] = [Math.max(1, Math.round(w * k)), Math.max(1, Math.round(h * k))];
    if (fill) {
      ctx.fillStyle = fill;
      ctx.fillRect(a, b, c, d);
    }
    if (stroke) {
      ctx.strokeStyle = stroke;
      ctx.lineWidth = lineWidth;
      ctx.strokeRect(a + 0.5, b + 0.5, c - 1, d - 1);
    }
  }

  // ------------------------------------------------------------------ Capa estática

  drawBase(ctx, view, { routes, congestion }) {
    this.begin(ctx, view);
    const { device, plan } = this.model;
    this.rect(-0.12, -0.12, device.width + 0.24, device.height + 0.24, '#0f141b', '#30363d');
    if (congestion) this.drawCongestion(plan.congestion);
    if (routes) {
      ctx.strokeStyle = congestion ? '#8fa3b84d' : view.k > DETAIL ? '#7f95ad8c' : '#7f95ad59';
      ctx.lineWidth = Math.max(0.5, Math.min(1.2, view.k / 36));
      ctx.beginPath();
      for (const r of this.model.routes.values()) this.trace(r.segments, offset(r.lane));
      ctx.stroke();
    }
    this.drawBlocks();
    this.drawPads();
  }

  drawBlocks() {
    const { model, ctx, view: { k } } = this;
    const { device, plan } = model;
    for (let y = 1; y < device.height - 1; y++) {
      for (let x = 1; x < device.width - 1; x++) {
        if (model.kind(x, y) !== 'clb') continue;
        const t = model.at(x, y);
        this.rect(x + EDGE, y + EDGE, BODY, BODY, OCCUPANCY[t.luts.length], t.luts.length + t.dffs.length ? '#0a0e13' : '#28313c');
        if (k < DETAIL) continue;
        for (const i of t.luts) this.slot(plan.luts[i], `rgb(255 255 255 / ${SLOT_TINT})`);
        for (const i of t.dffs) {
          const [cx, cy] = slotCentre(x, y, plan.dffs[i].slot);
          this.rect(cx + 0.02, cy + 0.02, 0.1, 0.1, '#f0e2c0');
        }
      }
    }
    for (const s of device.bram_sites) {
      const i = model.at(s.x, s.y).bram;
      const used = i !== null;
      const w = this.bramWidth(s.x);
      this.rect(s.x + EDGE, s.y + EDGE, w, TALL, used ? '#45367a' : '#1a1826', used ? '#8468c9' : '#3a3352');
      if (used) this.blockLabel(s.x + EDGE, s.y, w, plan.brams[i].name, '#efeaff');
    }
    for (const s of device.dsp_sites) {
      const i = model.at(s.x, s.y).dsp;
      const used = i !== null;
      this.rect(s.x + EDGE + BODY - HALF, s.y + EDGE, HALF, TALL, used ? '#17614c' : '#13211d', used ? '#3fbf97' : '#2b4a40');
      if (used) this.blockLabel(s.x + EDGE + BODY - HALF, s.y, HALF, plan.dsps[i].name, '#e4fff5');
    }
    ctx.textAlign = 'left';
  }

  slot({ x, y, slot }, fill, stroke) {
    const [cx, cy] = slotCentre(x, y, slot);
    this.rect(cx - 0.125, cy - 0.125, 0.25, 0.25, fill, stroke);
  }

  /** Nombre de cada LUT, sobre su celda ya coloreada según `active` (cadena de 0 y 1, o null) y `alpha`. */
  slotNames(active, alpha) {
    const { ctx, view: { k }, model: { plan } } = this;
    const size = Math.min(12, k * 0.1);
    const max = Math.floor((k * 0.25) / (size * 0.6));
    ctx.font = mono(size);
    ctx.textAlign = 'center';
    ctx.textBaseline = 'middle';
    plan.luts.forEach((l, i) => {
      const [x, y] = slotCentre(l.x, l.y, l.slot).map((v, axis) => (axis ? this.py(v) : this.px(v)));
      if (x < 0 || y < 0 || x > ctx.canvas.width || y > ctx.canvas.height) return;
      const body = rgb(OCCUPANCY[this.model.at(l.x, l.y).luts.length]);
      const cell = mix(body, [255, 255, 255], SLOT_TINT);
      ctx.fillStyle = inkOn(active?.[i] === '1' ? mix(cell, ACTIVE, alpha) : cell);
      // En la mitad superior de la celda: abajo a la derecha está la marca del DFF.
      ctx.fillText(clip(l.output, max), x, y - k * 0.055);
    });
  }

  /** Nombre de un bloque alto, en vertical. */
  blockLabel(x, y, w, name, colour) {
    const { ctx, view: { k } } = this;
    const size = Math.min(13, k * w * 0.65);
    if (size < 6) return;
    const max = Math.floor((k * (BRAM_ROWS - 0.6)) / (size * 0.6));
    if (max < 2) return;
    ctx.save();
    ctx.translate(this.px(x + w / 2), this.py(y + EDGE + TALL / 2));
    ctx.rotate(-Math.PI / 2);
    ctx.font = mono(size);
    ctx.fillStyle = colour;
    ctx.textAlign = 'center';
    ctx.textBaseline = 'middle';
    ctx.fillText(clip(name, max), 0, 0);
    ctx.restore();
  }

  drawPads() {
    const { ctx, view: { k } } = this;
    const { width, height } = this.model.device;
    const size = this.labelSize(k);
    ctx.font = mono(size);
    ctx.textBaseline = 'middle';
    /** Última etiqueta escrita en cada lado: con el chip muy alejado se saltan las que se pisarían. */
    const written = {};
    for (const p of this.pads) {
      this.rect(p.cx - p.w / 2, p.cy - p.h / 2, p.w, p.h, p.io ? (p.io.dir === 'input' ? '#8f9baa' : '#5d6978') : '#151b23', p.io ? null : '#2b343f');
      if (!p.io) continue;
      const text = padLabel(p.io);
      ctx.fillStyle = '#a5afbb';
      const vertical = p.side === 'top' || p.side === 'bottom';
      const along = (vertical ? p.cx : p.cy) * k;
      if (Math.abs(along - written[p.side]) < size * 0.85) continue;
      written[p.side] = along;
      const near = p.side === 'top' || p.side === 'left';
      const [x, y] = vertical ? [p.cx, near ? -0.12 : height + 0.12] : [near ? -0.12 : width + 0.12, p.cy];
      ctx.save();
      ctx.translate(this.px(x) + (vertical ? 0 : near ? -4 : 4), this.py(y) + (vertical ? (near ? -4 : 4) : 0));
      if (vertical) ctx.rotate(-Math.PI / 2);
      ctx.textAlign = (vertical ? !near : near) ? 'right' : 'left';
      ctx.fillText(text, 0, 0);
      ctx.restore();
    }
  }

  drawCongestion({ horizontal, vertical, capacity }) {
    const w = 0.3;
    const colour = (n) => CONGESTION[Math.min(4, Math.floor((n / capacity) * 5))];
    horizontal.forEach((row, y) => row.forEach((n, x) => n && this.rect(x + CHANNEL, y + CHANNEL - w / 2, 1, w, colour(n))));
    vertical.forEach((row, y) => row.forEach((n, x) => n && this.rect(x + CHANNEL - w / 2, y + CHANNEL, w, 1, colour(n))));
  }

  /** Añade al trazado actual los tramos de un net, desplazados a su pista. */
  trace(segments, shift) {
    const { ctx } = this;
    const c = CHANNEL + shift;
    let [lx, ly] = [-1, -1];
    for (const [x0, y0, x1, y1] of segments) {
      if (x0 !== lx || y0 !== ly) ctx.moveTo(this.px(x0 + c), this.py(y0 + c));
      ctx.lineTo(this.px(x1 + c), this.py(y1 + c));
      [lx, ly] = [x1, y1];
    }
  }

  // ------------------------------------------------------------------ Capa dinámica

  drawOverlay(ctx, view, { activity, pulse, selection, hover, critical, focusStep, dash }) {
    this.begin(ctx, view);
    const alpha = ACTIVE_REST + (1 - ACTIVE_REST) * pulse;
    if (activity) this.drawActivity(activity, alpha);
    if (view.k >= NAMES) this.slotNames(activity?.luts, alpha);
    if (selection) this.drawSelection(selection);
    if (critical) this.drawCritical(dash);
    if (hover) this.outline(hover, '#c9d4e0', 1);
    if (selection) this.outline(selection, '#ffffff', 2.5);
    // Encima de los contornos, que si no taparían el número del paso elegido.
    if (critical) this.drawSteps(focusStep);
  }

  drawActivity({ luts, dffs, brams, dsps }, alpha) {
    const { plan } = this.model;
    const fill = `rgb(${ACTIVE.join(' ')} / ${alpha})`;
    const fine = this.view.k >= DETAIL;
    plan.luts.forEach((l, i) => {
      if (luts[i] !== '1') return;
      if (fine) this.slot(l, fill, '#ffffff');
      else this.rect(l.x + EDGE + BODY / 4, l.y + EDGE + BODY / 4, BODY / 2, BODY / 2, fill);
    });
    plan.dffs.forEach((d, i) => dffs[i] === '1' && fine && this.slot(d, fill, '#ffffff'));
    plan.brams.forEach((b, i) => brams[i] === '1' && this.rect(b.x + EDGE, b.y + EDGE, this.bramWidth(b.x), TALL, null, `rgb(217 204 255 / ${alpha})`, 2));
    plan.dsps.forEach((d, i) => dsps[i] === '1' && this.rect(d.x + EDGE + BODY - HALF, d.y + EDGE, HALF, TALL, null, `rgb(196 255 232 / ${alpha})`, 2));
  }

  outline({ x, y }, colour, width) {
    const { model } = this;
    const kind = model.kind(x, y);
    if (!kind) return;
    if (kind === 'bram') {
      const top = 1 + Math.floor((y - 1) / BRAM_ROWS) * BRAM_ROWS;
      this.rect(x + EDGE - 0.03, top + EDGE - 0.03, BODY + 0.06, TALL + 0.06, null, colour, width);
    } else {
      this.rect(x + EDGE - 0.03, y + EDGE - 0.03, BODY + 0.06, BODY + 0.06, null, colour, width);
    }
  }

  drawSelection(at) {
    const { ctx, model, view: { k } } = this;
    const { inputs, outputs } = model.netsOf(at);
    const width = Math.max(1.2, Math.min(2.5, k / 14));
    for (const [nets, colour] of [[inputs, '#d3dce6'], [outputs, ACCENT]]) {
      ctx.strokeStyle = colour;
      ctx.lineWidth = width;
      ctx.beginPath();
      for (const net of nets) {
        const r = model.routes.get(net);
        if (r) this.trace(colour === ACCENT ? r.segments : model.branch(net, at), offset(r.lane));
      }
      ctx.stroke();
      for (const net of nets) {
        const ends = colour === ACCENT ? (model.sinks.get(net) ?? []) : [model.drivers.get(net)];
        for (const e of ends) if (e) this.outline(e, colour, 1);
      }
    }
  }

  drawCritical(dash) {
    const { ctx, model: { steps, report }, view: { k } } = this;
    const at = (x, y) => [this.px(x + CHANNEL), this.py(y + CHANNEL)];
    ctx.save();
    ctx.lineJoin = ctx.lineCap = 'round';
    ctx.beginPath();
    steps.forEach((s, i) => {
      const prev = steps[i - 1];
      if (!prev) return;
      const [a, b] = [this.stepCentre(prev), this.stepCentre(s)].map(([x, y]) => [this.px(x), this.py(y)]);
      ctx.moveTo(...a);
      if (prev.x !== s.x || prev.y !== s.y) {
        ctx.lineTo(...at(prev.x, prev.y));
        ctx.moveTo(...at(s.x, s.y));
      }
      ctx.lineTo(...b);
    });
    this.trace(report.timing.segments, 0);
    const width = Math.max(1.5, Math.min(3, k / 11));
    ctx.strokeStyle = '#0d1117';
    ctx.lineWidth = width + 2.5;
    ctx.stroke();
    ctx.strokeStyle = '#a32020';
    ctx.lineWidth = width;
    ctx.stroke();
    ctx.strokeStyle = CRITICAL;
    ctx.setLineDash([k * 0.45, k * 0.3]);
    ctx.lineDashOffset = -dash * k * 0.75;
    ctx.stroke();
    ctx.restore();

    for (const g of this.badges) this.outline(g, CRITICAL, 1.5);
  }

  /** Números de los pasos del camino crítico. El elegido siempre; de los demás, los que no se pisen. */
  drawSteps(focus) {
    const { ctx, view: { k } } = this;
    const size = Math.max(9, Math.min(11, k * 0.4));
    const height = size * 1.3;
    ctx.font = `600 ${mono(size)}`;
    ctx.textAlign = 'center';
    ctx.textBaseline = 'middle';
    const placed = [];
    const focused = (g) => g.steps.includes(focus);
    for (const g of [...this.badges].sort((a, b) => focused(b) - focused(a))) {
      let text = ranges(g.steps);
      if (ctx.measureText(text).width + 6 > k * 1.05) text = String(focused(g) ? focus : g.steps[0]);
      const w = ctx.measureText(text).width + 6;
      const [x, y] = [this.px(g.x + EDGE) - 4, this.py(g.y + EDGE) - 1 - height / 2];
      if (placed.some((p) => x < p.x + p.w && p.x < x + w && Math.abs(y - p.y) < height)) continue;
      placed.push({ x, y, w });
      ctx.fillStyle = focused(g) ? '#ffffff' : CRITICAL;
      ctx.beginPath();
      ctx.roundRect(x, y, w, height, 2);
      ctx.fill();
      ctx.fillStyle = focused(g) ? '#a00000' : '#1c0000';
      ctx.fillText(text, x + w / 2, y + height / 2 + 0.5);
    }
  }

  /** Tile bajo un punto de la pantalla, o null. */
  hit(view, sx, sy) {
    const [x, y] = [Math.floor((sx - view.ox) / view.k), Math.floor((sy - view.oy) / view.k)];
    return this.model.kind(x, y) ? { x, y } : null;
  }

  /** Vista que encaja en `w × h` píxeles los tiles del camino crítico. */
  fitPath(w, h) {
    const [xs, ys] = [this.badges.map((g) => g.x), this.badges.map((g) => g.y)];
    const [x0, y0] = [Math.min(...xs) - 0.8, Math.min(...ys) - 0.8];
    const [sx, sy] = [Math.max(...xs) + 1.8 - x0, Math.max(...ys) + 1.8 - y0];
    const k = Math.min(w / sx, h / sy, 90);
    return { k, ox: (w - sx * k) / 2 - x0 * k, oy: (h - sy * k) / 2 - y0 * k };
  }

  /** Vista que encaja el chip con sus etiquetas en `w × h` píxeles. */
  fit(w, h) {
    const { width, height } = this.model.device;
    const longest = Math.max(3, ...this.model.plan.ios.map((io) => padLabel(io).length));
    let k = 10;
    for (let i = 0; i < 4; i++) {
      const margin = longest * this.labelSize(k) * 0.62 + 12;
      k = Math.max(4, Math.min((w - 2 * margin) / width, (h - 2 * margin) / height, 80));
    }
    return { k, ox: (w - width * k) / 2, oy: (h - height * k) / 2 };
  }
}

/** `SW[3]` → `SW3`, `SEG_VAL[3]` → `VAL3`: en el borde del chip no sobra espacio. */
const padLabel = (io) => (io.pin ?? 'sin pin').replace(/^(SEG|VGA|UART)_/, '').replace(/[[\]]/g, '');
