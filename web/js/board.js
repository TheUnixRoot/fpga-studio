// Pestaña «Placa virtual»: visualizador, LED, interruptores, pulsadores, periféricos y tabla de pines.

import { bitRange, pinValue, portName } from './chip-model.js';
import { synthesize } from './design.js';
import { serialTerminal, vgaScreen } from './peripherals.js';
import { refresh, setInputs } from './sim.js';
import { currentExample, isDirty, isEdited, on, state } from './store.js';
import { ellipsis, emptyState, h, integer, setText, toggle, uid } from './ui.js';

const SVG = 'http://www.w3.org/2000/svg';
/** Segmentos a..g en una caja de 40 × 68. */
const SEGMENTS = [
  '9,5 13,1.5 27,1.5 31,5 27,8.5 13,8.5', '32,6 35.5,10 35.5,28 32,32 28.5,28 28.5,10', '32,36 35.5,40 35.5,58 32,62 28.5,58 28.5,40',
  '9,63 13,59.5 27,59.5 31,63 27,66.5 13,66.5', '8,36 11.5,40 11.5,58 8,62 4.5,58 4.5,40', '8,6 11.5,10 11.5,28 8,32 4.5,28 4.5,10',
  '9,34 13,30.5 27,30.5 31,34 27,37.5 13,37.5',
];
const DECIMAL = [0x3f, 0x06, 0x5b, 0x4f, 0x66, 0x6d, 0x7d, 0x07, 0x7f, 0x6f];
const DASH = 0x40;
const CORES = { mips: 'Mini-MIPS32', arm: 'Mini-ARM32', rv32i: 'Mini-RV32I' };
const BUTTONS = [['C', 'centro'], ['U', 'arriba'], ['D', 'abajo'], ['L', 'izquierda'], ['R', 'derecha']];
const COLUMNS = Array.from({ length: 16 }, (_, i) => 15 - i);
const hex = (v, digits) => `0x${v.toString(16).toUpperCase().padStart(digits, '0')}`;

export function boardView() {
  let decimalMode = false;
  let latch = false;
  /** Pin de la placa → nombre del puerto que lo usa. */
  let ports = new Map();
  let pinRows = [];

  // ---------------------------------------------------------------- Visualizador
  const digits = [3, 2, 1, 0].map(() => {
    const svg = document.createElementNS(SVG, 'svg');
    svg.setAttribute('viewBox', '0 0 40 68');
    const parts = SEGMENTS.map((points) => {
      const p = document.createElementNS(SVG, 'polygon');
      p.setAttribute('points', points);
      svg.append(p);
      return p;
    });
    return { svg, parts, lit: -1 };
  });
  const caption = h('p', { class: 'seg-caption mono' });
  const modeButton = (text, value) =>
    h('button', {
      type: 'button', class: 'btn small', 'aria-pressed': String(decimalMode === value),
      onclick: () => {
        decimalMode = value;
        modes[0].setAttribute('aria-pressed', String(!value));
        modes[1].setAttribute('aria-pressed', String(value));
        showDisplay();
      },
    }, text);
  const modes = [modeButton('Hex', false), modeButton('Dec', true)];
  const glass = h('div', { class: 'seg-glass', role: 'img' }, digits.map((d) => d.svg));
  const display = h(
    'div',
    { class: 'part display' },
    h('div', { class: 'part-head' }, h('span', { class: 'silk' }, 'SEG_VAL'), h('div', { class: 'group', role: 'group', 'aria-label': 'Base del visualizador' }, modes)),
    glass,
    caption,
  );

  // ---------------------------------------------------------------- LED e interruptores
  const leds = COLUMNS.map((i) => {
    const node = h('div', { class: 'led', role: 'img' }, h('i', {}), h('span', { class: 'silk' }, String(i)));
    return { i, pin: `LED[${i}]`, node };
  });
  const switches = COLUMNS.map((i) => {
    const node = h(
      'button',
      { type: 'button', class: 'switch', role: 'switch', 'data-i': String(i) },
      h('i', {}), h('span', { class: 'silk' }, String(i)),
    );
    return { i, pin: `SW[${i}]`, node };
  });
  /** Pone en `v` los interruptores de `a` a `b`, en cualquier orden. */
  const setSwitches = (a, b, v) => {
    const { switches: old } = state.inputs;
    const mask = (2 << Math.max(a, b)) - (1 << Math.min(a, b));
    const next = v ? old | mask : old & ~mask;
    if (next !== old) setInputs({ switches: next });
  };
  const isOn = (i) => ((state.inputs.switches >> i) & 1) === 1;
  const bank = h('div', { class: 'bank switches', role: 'group', 'aria-label': 'Interruptores' }, switches.map((s) => s.node));
  const [ledPorts, switchPorts] = [h('div', { class: 'bank ports' }), h('div', { class: 'bank ports' })];
  const row = (name, controls, brackets) => h('div', { class: 'bank-row' }, h('span', { class: 'silk' }, name), controls, brackets);
  // Arrastrar por la fila pone todos los interruptores en la posición del primero.
  let painting = null;
  let painted = 0;
  const switchAt = (e) => document.elementFromPoint(e.clientX, e.clientY)?.closest('.switch');
  bank.addEventListener('pointerdown', (e) => {
    const node = switchAt(e);
    if (e.button !== 0 || !node) return;
    const i = Number(node.dataset.i);
    painting = !isOn(i);
    painted = i;
    setSwitches(i, i, painting);
    bank.setPointerCapture(e.pointerId);
  });
  bank.addEventListener('pointermove', (e) => {
    const node = painting === null || e.buttons !== 1 ? null : switchAt(e);
    if (!node) return;
    // Un movimiento rápido se salta interruptores entre dos eventos.
    const i = Number(node.dataset.i);
    setSwitches(painted, i, painting);
    painted = i;
  });
  bank.addEventListener('lostpointercapture', () => {
    painting = null;
  });
  // Los clics de puntero ya se han atendido; estos son de teclado o de tecnologías de apoyo.
  bank.addEventListener('click', (e) => {
    const node = e.target.closest('.switch');
    if (!node || e.detail !== 0) return;
    const i = Number(node.dataset.i);
    setSwitches(i, i, !isOn(i));
  });
  bank.addEventListener('keydown', (e) => {
    const delta = { ArrowLeft: -1, ArrowRight: 1 }[e.key];
    if (!delta) return;
    e.preventDefault();
    const at = switches.findIndex((s) => s.node === document.activeElement);
    switches[at + delta]?.node.focus();
  });

  // ---------------------------------------------------------------- Pulsadores
  const pushButton = (label, name, pin, isDown, set) => {
    const node = h('button', { type: 'button', class: 'push-button', 'aria-label': name, 'aria-pressed': 'false' }, h('i', {}), h('span', { class: 'silk' }, label));
    // Lo que hace el usuario, no lo que dice `state.inputs`: el servidor puede no haberlo confirmado aún.
    let held = false;
    const press = () => {
      held = !latch;
      set(latch ? !isDown() : true);
    };
    const release = () => {
      if (!held) return;
      held = false;
      set(false);
    };
    node.addEventListener('pointerdown', (e) => {
      if (e.button !== 0) return;
      node.setPointerCapture(e.pointerId);
      press();
    });
    node.addEventListener('lostpointercapture', release);
    node.addEventListener('keydown', (e) => {
      if (e.key !== ' ' && e.key !== 'Enter') return;
      e.preventDefault();
      if (!e.repeat) press();
    });
    node.addEventListener('keyup', (e) => (e.key === ' ' || e.key === 'Enter') && release());
    node.addEventListener('blur', release);
    return { node, pin, isDown };
  };
  const buttons = BUTTONS.map(([letter, where], i) => {
    const mask = 1 << i;
    return pushButton(`BTN${letter}`, `Pulsador BTN${letter}, ${where}`, `BTN[${i}]`, () => (state.inputs.buttons & mask) !== 0, (v) =>
      setInputs({ buttons: v ? state.inputs.buttons | mask : state.inputs.buttons & ~mask }));
  });
  const resetButton = pushButton('RESET', 'Pulsador RESET (pin RST)', 'RST', () => state.inputs.reset, (v) => setInputs({ reset: v }));
  resetButton.node.classList.add('reset');
  const hold = toggle('Mantener pulsados', latch, (v) => {
    latch = v;
    if (!v && (state.inputs.buttons || state.inputs.reset)) setInputs({ buttons: 0, reset: false });
  }, { title: 'Cada pulsación queda fija hasta la siguiente: sirve para avanzar el reloj con un botón pulsado' });
  const pad = h(
    'div',
    { class: 'part pad' },
    h('div', { class: 'part-head' }, h('span', { class: 'silk' }, 'Pulsadores'), hold),
    h('div', { class: 'cross' }, buttons.map((b, i) => (b.node.classList.add(`at-${BUTTONS[i][0]}`), b.node)), resetButton.node),
  );

  // ---------------------------------------------------------------- Centro: procesador o descripción
  const about = h('div', { class: 'part about' });
  const core = { pc: h('dd', { class: 'mono' }), instr: h('dd', { class: 'mono' }), asm: h('p', { class: 'asm mono' }), bram: h('dd', { class: 'mono ellipsis' }) };

  // ---------------------------------------------------------------- Periféricos
  const [screen, terminal] = [vgaScreen(), serialTerminal()];
  /** Ciclo del último estado: si retrocede, la placa se ha reiniciado y los periféricos también. */
  let lastCycle = 0;

  const pinTable = h('tbody');
  const heading = h('h3', { id: uid('pins') }, 'Pines asignados');
  const top = h('div', { class: 'pcb-top' }, display, about, pad);
  const [peripherals, idle] = [h('div', { class: 'peripherals' }), h('div', { class: 'peripherals idle' })];
  const pcb = h(
    'div',
    { class: 'pcb' },
    top,
    peripherals,
    row('LED', h('div', { class: 'bank leds', role: 'group', 'aria-label': 'LED' }, leds.map((l) => l.node)), ledPorts),
    row('SW', bank, switchPorts),
    idle,
  );
  const board = h(
    'div',
    { class: 'board' },
    pcb,
    h(
      'section',
      { class: 'pins' },
      heading,
      h(
        'table',
        { class: 'pin-table', 'aria-labelledby': heading.id },
        h('thead', {}, h('tr', {}, ['Puerto', 'Pin de la placa', 'Dirección', 'Valor'].map((t) => h('th', { scope: 'col' }, t)))),
        pinTable,
      ),
    ),
  );
  const empty = emptyState('board', 'La placa está sin configurar', 'Sintetiza un diseño para cargarlo en la FPGA y manejarlo con los interruptores y pulsadores.',
    h('button', { type: 'button', class: 'btn primary', onclick: synthesize }, 'Sintetizar y enrutar'));
  const panel = h('div', { class: 'panel' }, board, empty);

  // ---------------------------------------------------------------- Actualización
  function showDesign() {
    const r = state.report;
    board.hidden = !r;
    empty.hidden = r !== null;
    if (!r) return;
    ports = new Map(r.floorplan.ios.filter((io) => io.pin).map((io) => [io.pin, portName(io)]));
    for (const { pin, node } of [...leds, ...switches]) {
      const port = ports.get(pin);
      node.classList.toggle('unused', !port);
      node.title = port ? `${pin} ↔ ${port}` : `${pin}: sin usar en este diseño`;
    }
    for (const { pin, node } of [...buttons, resetButton]) {
      const port = ports.get(pin);
      node.classList.toggle('unused', !port);
      node.title = port ? `${pin} → ${port}` : `${pin}: sin usar en este diseño`;
    }
    const seg = [...ports.keys()].some((p) => /^(SEG|AN)/.test(p));
    display.classList.toggle('unused', !seg);
    screen.node.use(r.peripherals.vga);
    terminal.node.use(r.peripherals.uart);
    // Lo que el diseño usa, a la vista sin desplazarse; lo demás, al final.
    const used = [r.peripherals.vga && screen.node, r.peripherals.uart && terminal.node].filter(Boolean);
    peripherals.replaceChildren(...used);
    peripherals.hidden = used.length === 0;
    peripherals.classList.toggle('both', used.length === 2);
    idle.replaceChildren(...[screen.node, terminal.node].filter((n) => !used.includes(n)));
    idle.hidden = used.length === 2;
    showBrackets(r, 'LED', ledPorts);
    showBrackets(r, 'SW', switchPorts);
    showAbout(r);
    showPins(r);
  }

  /** Un corchete bajo cada tramo de pines que pertenece a bits consecutivos de un puerto. */
  function showBrackets(r, bank, root) {
    const byPin = new Map(r.floorplan.ios.map((io) => [io.pin, io]));
    const runs = [];
    for (const i of COLUMNS) {
      const io = byPin.get(`${bank}[${i}]`);
      if (!io) continue;
      const run = runs.at(-1);
      if (run && run.last === i + 1 && run.port === io.port && run.bits.at(-1) === io.bit + 1) {
        run.bits.push(io.bit);
        run.last = i;
      } else runs.push({ port: io.port, bits: [io.bit], first: i, last: i });
    }
    root.replaceChildren(
      ...runs.map((x) => {
        const node = ellipsis('span', x.bits[0] === null ? x.port : `${x.port}[${bitRange(x.bits)}]`, 'port mono');
        node.style.gridColumn = `${16 - x.first} / span ${x.bits.length}`;
        return node;
      }),
    );
  }

  function showAbout(r) {
    if (r.softcore) {
      about.replaceChildren(
        h('div', { class: 'part-head' }, h('span', { class: 'silk' }, 'Procesador'), h('span', { class: 'muted' }, CORES[r.softcore.isa] ?? r.softcore.isa)),
        core.asm,
        h('dl', { class: 'facts' }, h('dt', {}, 'PC'), core.pc, h('dt', {}, 'Instrucción'), core.instr, h('dt', {}, 'BRAM activa'), core.bram),
      );
      return;
    }
    const example = !isDirty() && !isEdited() && currentExample();
    about.replaceChildren(
      h('div', { class: 'part-head' }, h('span', { class: 'silk' }, 'Diseño'), ellipsis('span', r.name, 'mono muted')),
      h('p', { class: 'muted' }, example ? example.description : 'Mueve los interruptores y pulsa los botones conectados: los LED responden al instante. Si tiene registros, avanza el reloj.'),
    );
  }

  /** Una fila por tramo contiguo de cada puerto. */
  function showPins(r) {
    pinRows = [];
    const groups = new Map();
    for (const p of r.pins) {
      const [, name, index] = /^(\w+?)(?:\[(\d+)\])?$/.exec(p.pin);
      const key = `${p.port} ${name}`;
      if (!groups.has(key)) groups.set(key, { port: p.port, name, bits: [] });
      const g = groups.get(key);
      g.bits.push({ bit: p.bit, raw: p.pin, pin: index === undefined ? null : Number(index) });
    }
    const widths = new Map(r.floorplan.ios.map((io) => [io.port, io.bit === null ? 1 : 2]));
    pinTable.replaceChildren(
      ...[...groups.values()].map((g) => {
        const input = /^(CLK|RST|SW|BTN|UART_RX)$/.test(g.name);
        const value = h('td', { class: 'mono' });
        // De más a menos peso, y los pines en ese mismo orden: si están cruzados se ve `s[3:0]` ↔ `SW[0:3]`.
        g.bits.sort((a, b) => b.bit - a.bit);
        const bits = g.bits.map((b) => b.bit);
        const [high, low] = [bits[0], bits.at(-1)];
        // Un tramo seguido vale lo que `s[7:4]` en Verilog; si faltan bits, cada uno conserva su peso en el puerto.
        const base = high - low === bits.length - 1 ? low : 0;
        pinRows.push({ value, bits: g.bits, base, digits: Math.ceil((high - base + 1) / 4) });
        const pins = g.bits.map((b) => b.pin).filter((i) => i !== null);
        const port = widths.get(g.port) === 1 ? g.port : `${g.port}[${bitRange(bits)}]`;
        return h(
          'tr',
          {},
          h('td', { class: 'mono' }, ellipsis('div', port)),
          h('td', { class: 'mono' }, pins.length ? `${g.name}[${bitRange(pins)}]` : g.name),
          h('td', {}, input ? 'entrada' : 'salida'),
          value,
        );
      }),
    );
  }

  function showInputs() {
    for (const { i, node } of switches) {
      node.setAttribute('aria-checked', String(isOn(i)));
      node.setAttribute('aria-label', `Interruptor SW${i}${ports.has(`SW[${i}]`) ? `, puerto ${ports.get(`SW[${i}]`)}` : ', sin usar'}`);
    }
    for (const { node, isDown } of [...buttons, resetButton]) node.setAttribute('aria-pressed', String(isDown()));
  }

  function showDisplay() {
    const b = state.sim?.board;
    if (!b) return;
    const byValue = b.seg_mode === 'value';
    for (const m of modes) m.disabled = !byValue;
    const value = b.seg_value;
    const decimalOn = decimalMode && byValue;
    const tooBig = decimalOn && value > 9999;
    const lit = decimalOn
      ? [0, 1, 2, 3].map((i) => (tooBig ? DASH : value >= 10 ** i || i === 0 ? DECIMAL[Math.floor(value / 10 ** i) % 10] : 0))
      : b.digits;
    digits.forEach((d, k) => {
      const on = lit[3 - k];
      if (d.lit === on) return;
      d.lit = on;
      d.parts.forEach((p, s) => p.classList.toggle('on', ((on >> s) & 1) === 1));
    });
    let text = `${hex(value, 4)} = ${integer(value)}`;
    if (tooBig) text = `${integer(value)} no cabe en 4 dígitos`;
    else if (b.seg_mode === 'multiplexed') text = 'Barrido por AN y SEG';
    else if (!byValue) text = 'Sin conectar';
    setText(caption, text);
    caption.classList.toggle('over', tooBig);
    glass.setAttribute('aria-label', `Visualizador: ${text}`);
  }

  function showSim() {
    const s = state.sim;
    if (!s || !state.report) return;
    for (const { i, node } of leds) {
      const on = ((s.board.leds >> i) & 1) === 1;
      node.classList.toggle('on', on);
      node.setAttribute('aria-label', `LED${i} ${on ? 'encendido' : 'apagado'}`);
    }
    showDisplay();
    if (s.vga) screen.receive(s.vga);
    if (s.uart) terminal.receive(s.uart);
    for (const { value, bits, base, digits: width } of pinRows) {
      const levels = bits.map((b) => pinValue(b.raw, s.board));
      if (levels.some((v) => v === null)) setText(value, bits[0].raw === 'CLK' ? 'reloj' : '–');
      else if (levels.length === 1) setText(value, String(levels[0]));
      else setText(value, hex(levels.reduce((v, level, i) => v + level * 2 ** (bits[i].bit - base), 0), width));
    }
    if (s.softcore) {
      setText(core.pc, hex(s.softcore.pc, 8));
      setText(core.instr, `0x${s.softcore.instr.toUpperCase()}`);
      setText(core.asm, s.softcore.asm);
      const active = state.report.floorplan.brams.filter((_, i) => s.activity.brams[i] === '1').map((b) => b.memory);
      setText(core.bram, [...new Set(active)].join(', ') || 'ninguna');
    }
  }

  const visible = () => !panel.hidden;
  const forget = () => {
    screen.forget();
    terminal.forget();
    lastCycle = 0;
  };
  on('design', () => {
    forget();
    showDesign();
    showInputs();
    showSim();
  });
  on('inputs', showInputs);
  on('sim', () => {
    if (state.sim.cycle < lastCycle) {
      forget();
      // Lo que traía la respuesta era solo lo nuevo respecto a la placa anterior.
      if (visible()) refresh();
      return;
    }
    lastCycle = state.sim.cycle;
    if (visible()) showSim();
  });

  showDesign();

  return {
    panel,
    options() {
      const used = state.report?.peripherals;
      return { ...(used?.vga && { vga_since: screen.since }), ...(used?.uart && { uart_since: terminal.since }) };
    },
    show() {
      screen.show();
      terminal.show();
      showSim();
    },
  };
}
