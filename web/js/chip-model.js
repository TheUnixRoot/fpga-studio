// Índices sobre el informe de síntesis: qué hay en cada posición del chip y quién gobierna cada net.

/** Alto en tiles de una BRAM y de un DSP, que comparten columna. */
export const BRAM_ROWS = 4;

const EMPTY = () => ({ luts: [], dffs: [], ios: [], bram: null, dsp: null });

export class ChipModel {
  constructor(report) {
    this.report = report;
    this.device = report.device;
    this.plan = report.floorplan;
    this.steps = report.timing.path;
    this.tiles = new Map();
    this.drivers = new Map();
    this.sinks = new Map();
    this.routes = new Map();

    const { luts, dffs, brams, dsps, carries, ios, routes } = this.plan;
    luts.forEach((l, i) => {
      this.tile(l.x, l.y).luts.push(i);
      this.drivers.set(l.output, { kind: 'lut', i, x: l.x, y: l.y });
      for (const net of l.inputs) this.sink(net, l);
    });
    dffs.forEach((d, i) => {
      this.tile(d.x, d.y).dffs.push(i);
      this.drivers.set(d.q, { kind: 'dff', i, x: d.x, y: d.y });
      this.sink(d.d, d);
    });
    brams.forEach((b, i) => {
      for (let k = 0; k < BRAM_ROWS; k++) this.tile(b.x, b.y + k).bram = i;
      for (const net of b.addr.flat()) this.sink(net, b);
    });
    dsps.forEach((d, i) => {
      for (let k = 0; k < BRAM_ROWS; k++) this.tile(d.x, d.y + k).dsp = i;
      for (const net of [...d.a, ...d.b]) this.sink(net, d);
      d.p.forEach((net, bit) => this.drivers.set(net, { kind: 'dsp', i, bit, x: d.x, y: d.y }));
    });
    /** Bit de cadena de acarreo que usa cada LUT. */
    this.carries = new Map(carries.map((c) => [c.lut, c]));
    ios.forEach((io, i) => {
      this.tile(io.x, io.y).ios.push(i);
      if (io.dir === 'input') this.drivers.set(io.net, { kind: 'io', i, x: io.x, y: io.y });
      else this.sink(io.net, io);
    });
    routes.forEach((r, i) => this.routes.set(r.net, { segments: r.segments, lane: i }));
    for (const t of this.tiles.values()) {
      t.luts.sort((a, b) => luts[a].slot - luts[b].slot);
      t.dffs.sort((a, b) => dffs[a].slot - dffs[b].slot);
    }
    this.bramColumns = new Set(this.device.bram_columns);
    this.dspColumns = new Set(this.device.dsp_columns);
  }

  key(x, y) {
    return y * this.device.width + x;
  }
  tile(x, y) {
    const key = this.key(x, y);
    if (!this.tiles.has(key)) this.tiles.set(key, EMPTY());
    return this.tiles.get(key);
  }
  at(x, y) {
    return this.tiles.get(this.key(x, y)) ?? EMPTY();
  }
  sink(net, cell) {
    if (!this.sinks.has(net)) this.sinks.set(net, []);
    this.sinks.get(net).push({ x: cell.x, y: cell.y });
  }

  kind(x, y) {
    const { width, height } = this.device;
    if (x < 0 || y < 0 || x >= width || y >= height) return null;
    const [ex, ey] = [x === 0 || x === width - 1, y === 0 || y === height - 1];
    if (ex && ey) return null;
    if (ex || ey) return 'io';
    return this.bramColumns.has(x) ? 'bram' : 'clb';
  }

  /** Nets de entrada y de salida de todo lo que hay en una posición. */
  netsOf({ x, y }) {
    const t = this.at(x, y);
    const { luts, dffs, brams, dsps, ios } = this.plan;
    const inputs = [...t.luts.flatMap((i) => luts[i].inputs), ...t.dffs.map((i) => dffs[i].d)];
    const outputs = [...t.luts.map((i) => luts[i].output), ...t.dffs.map((i) => dffs[i].q)];
    if (t.bram !== null) {
      const b = brams[t.bram];
      inputs.push(...b.addr.flat());
      outputs.push(...[...this.routes.keys()].filter((n) => n.startsWith(`${b.name}.rd`)));
    }
    if (t.dsp !== null) {
      inputs.push(...dsps[t.dsp].a, ...dsps[t.dsp].b);
      outputs.push(...dsps[t.dsp].p);
    }
    for (const i of t.ios) (ios[i].dir === 'input' ? outputs : inputs).push(ios[i].net);
    return { inputs: [...new Set(inputs)], outputs: [...new Set(outputs)] };
  }

  /** Tramos por los que un net llega desde su origen hasta la posición `at`. */
  branch(net, at) {
    const route = this.routes.get(net);
    if (!route) return [];
    // En el árbol de rutado cada tile es destino de un único tramo.
    const into = new Map(route.segments.map((s) => [this.key(s[2], s[3]), s]));
    const { bram, dsp } = this.at(at.x, at.y);
    const block = this.plan.brams[bram] ?? this.plan.dsps[dsp] ?? null;
    const top = block === null ? at.y : block.y;
    const path = new Set();
    for (let y = top; y < top + (block === null ? 1 : BRAM_ROWS); y++) {
      for (let s = into.get(this.key(at.x, y)); s && !path.has(s); s = into.get(this.key(s[0], s[1]))) path.add(s);
    }
    return [...path].reverse();
  }

  /** Valor actual (0, 1) de un net, o null si no es observable (salidas de BRAM, relojes). */
  value(net, sim) {
    const d = this.drivers.get(net);
    if (!d || !sim) return null;
    if (d.kind === 'lut') return Number(sim.values.luts[d.i]);
    if (d.kind === 'dff') return Number(sim.values.dffs[d.i]);
    if (d.kind === 'dsp') return Number(sim.values.dsps[d.i].at(-1 - d.bit));
    return pinValue(this.plan.ios[d.i].pin, sim.board);
  }
}

/** Nivel de un mando de la placa: `SW[3]`, `BTN[0]`, `RST`. */
export function pinValue(pin, board) {
  if (pin === 'RST') return Number(board.reset);
  const m = /^(SW|BTN|LED|SEG_VAL)\[(\d+)\]$/.exec(pin ?? '');
  if (!m) return null;
  const word = { SW: board.switches, BTN: board.buttons, LED: board.leds, SEG_VAL: board.seg_value }[m[1]];
  return (word >> Number(m[2])) & 1;
}

export const portName = (p, bit = p.bit) => (bit === null ? p.port : `${p.port}[${bit}]`);

/** `7:0, 9` o `0:7` a partir de una lista de bits en el orden dado, como en Verilog. */
export function bitRange(bits) {
  const runs = [];
  for (const n of bits) {
    const r = runs.at(-1);
    const step = r && n - r.to;
    if (r && Math.abs(step) === 1 && (r.step ?? step) === step) Object.assign(r, { to: n, step });
    else runs.push({ from: n, to: n, step: null });
  }
  return runs.map(({ from, to }) => (from === to ? `${from}` : `${from}:${to}`)).join(', ');
}

/** `1, 4–6` a partir de una lista creciente. */
export function ranges(list) {
  const runs = [];
  for (const n of list) {
    const last = runs.at(-1);
    if (last && last[1] + 1 === n) last[1] = n;
    else runs.push([n, n]);
  }
  return runs.map(([a, b]) => (a === b ? `${a}` : `${a}–${b}`)).join(', ');
}
