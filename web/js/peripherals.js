// Periféricos de la placa: pantalla VGA de 64×64 y terminal serie.

import { sendSerial, setTurbo, setTurboCycles, turboRate } from './sim.js';
import { on, save, state } from './store.js';
import { announce, h, icon, integer, setText, toggle } from './ui.js';

const SIZE = 64;
/** Píxeles de la página por cada píxel de la pantalla. */
const SCALE = 4;
const BURSTS = [256, 1024, 4096, 16384, 50000];
const CYCLES_PER_BIT = [2, 4, 8, 16, 32, 64, 104, 217, 434, 868, 1302, 5208];
/** Lo que conserva el terminal. */
const MAX_TEXT = 64 * 1024;

const decode = (base64) => Uint8Array.from(atob(base64), (c) => c.charCodeAt(0));

/** Cabecera con el nombre del periférico y sus controles; `note` sustituye al cuerpo si el diseño no lo usa. */
function part(name, cls, tools, body, note) {
  const head = h('div', { class: 'part-head' }, h('span', { class: 'silk' }, name), tools);
  const unused = h('p', { class: 'muted note' }, note);
  const node = h('div', { class: `part ${cls}` }, head, body, unused);
  node.use = (used) => {
    tools.hidden = body.hidden = !used;
    unused.hidden = used;
  };
  return node;
}

// ---------------------------------------------------------------- Pantalla

export function vgaScreen() {
  const canvas = h('canvas', { width: SIZE, height: SIZE, role: 'img', 'aria-label': 'Pantalla VGA de 64 por 64 píxeles' });
  const ctx = canvas.getContext('2d');
  const image = ctx.createImageData(SIZE, SIZE);
  /** RGB de la imagen que se ve, y las escrituras que llevaba al recibirla. */
  let pixels = new Uint8Array(SIZE * SIZE * 3);
  let writes = null;
  let hover = null;

  const grid = h('div', { class: 'vga-grid', hidden: true });
  const cursor = h('i', { class: 'vga-cursor', hidden: true });
  const glass = h('div', { class: 'vga-glass' }, canvas, grid, cursor);
  const probe = h('p', { class: 'probe mono' });
  const swatch = h('i', { class: 'vga-swatch' });
  const probeText = h('span');
  probe.append(swatch, probeText);
  const rate = h('p', { class: 'probe mono' });
  const cycles = h('select', {
    class: 'small-field', 'aria-label': 'Ciclos por imagen', title: 'Ciclos que avanza el reloj entre dos imágenes. Un barrido completo de la pantalla son 4.096 píxeles',
    onchange: () => setTurboCycles(Number(cycles.value)),
  }, BURSTS.map((n) => h('option', { value: String(n) }, `${integer(n)} ciclos/imagen`)));
  const turbo = toggle([icon('play'), 'Modo Turbo Display'], false, (v) => setTurbo(v), {
    title: 'Avanza el reloj a toda velocidad y redibuja la pantalla en cada ráfaga. No graba ondas: el analizador vuelve a empezar al detenerlo',
  });
  const tools = h('div', { class: 'part-tools' }, toggle('Rejilla', false, (v) => (grid.hidden = !v)));
  const body = h('div', { class: 'vga-body' }, glass, h('div', { class: 'vga-side' }, turbo, cycles, rate, probe));
  const node = part('VGA 64×64', 'vga', tools, body, 'Sin usar en este diseño. Conéctala con los pines VGA_X[5:0], VGA_Y[5:0], VGA_RGB[11:0] y VGA_WE.');

  function draw() {
    for (let i = 0, o = 0; i < pixels.length; i += 3, o += 4) {
      image.data[o] = pixels[i];
      image.data[o + 1] = pixels[i + 1];
      image.data[o + 2] = pixels[i + 2];
      image.data[o + 3] = 255;
    }
    ctx.putImageData(image, 0, 0);
  }

  function inspect() {
    cursor.hidden = swatch.hidden = !hover;
    if (!hover) {
      setText(probeText, 'Pasa el ratón por la pantalla');
      return;
    }
    const { x, y } = hover;
    const at = (y * SIZE + x) * 3;
    // Cada canal de 4 bits se amplía a 8 repitiéndolo: el dígito alto es el valor original.
    const rgb = `#${[0, 1, 2].map((c) => (pixels[at + c] >> 4).toString(16)).join('').toUpperCase()}`;
    setText(probeText, `x ${x}, y ${y}, ${rgb}`);
    swatch.style.background = rgb;
    Object.assign(cursor.style, { left: `${x * SCALE}px`, top: `${y * SCALE}px` });
  }

  glass.addEventListener('pointermove', (e) => {
    const r = canvas.getBoundingClientRect();
    const clamp = (v) => Math.max(0, Math.min(SIZE - 1, Math.floor(v * SIZE)));
    hover = { x: clamp((e.clientX - r.left) / r.width), y: clamp((e.clientY - r.top) / r.height) };
    inspect();
  });
  glass.addEventListener('pointerleave', () => {
    hover = null;
    inspect();
  });

  function showRate() {
    turbo.set(state.turbo);
    setText(rate, state.turbo ? `${Math.round(turboRate.fps)} FPS · ${integer(Math.round(turboRate.cycles))} ciclos/s` : 'Turbo detenido');
  }
  on('turbo design', () => {
    showRate();
    turbo.disabled = !state.report || state.busy;
  });
  on('busy', () => (turbo.disabled = !state.report || state.busy));

  draw();
  inspect();
  showRate();
  return {
    node,
    /** Escrituras de la imagen que ya se ve. */
    get since() {
      return writes ?? Number.MAX_SAFE_INTEGER;
    },
    forget() {
      writes = null;
    },
    show() {
      cycles.value = String(state.turboCycles);
      if (!cycles.value) cycles.value = '4096';
    },
    receive(vga) {
      if (!vga.rgb) return;
      writes = vga.pixel_writes;
      pixels = decode(vga.rgb);
      draw();
      inspect();
    },
  };
}

// ---------------------------------------------------------------- Terminal serie

export function serialTerminal() {
  let text = '';
  let received = 0;
  let decoder = new TextDecoder();

  const output = h('pre', { class: 'uart-output mono', tabIndex: 0, role: 'log', 'aria-label': 'Texto enviado por el diseño' });
  const status = h('p', { class: 'probe mono ellipsis' });
  const input = h('input', { type: 'text', class: 'small-field', maxLength: 4096, 'aria-label': 'Texto para el diseño', placeholder: 'Texto para UART_RX', autocomplete: 'off', spellcheck: false });
  const newline = h('input', { type: 'checkbox', 'aria-label': 'Añadir salto de línea' });
  const send = h('button', { type: 'submit', class: 'btn small' }, 'Enviar');
  const form = h(
    'form',
    {
      class: 'uart-form',
      onsubmit: async (e) => {
        e.preventDefault();
        const line = input.value + (newline.checked ? '\n' : '');
        if (line === '') return;
        input.value = '';
        if (await sendSerial({ text: line })) announce('Texto en la cola del puerto serie');
        else if (input.value === '') input.value = line.replace(/\n$/, '');
      },
    },
    input,
    h('label', { class: 'field', title: 'Termina el texto con un salto de línea' }, newline, '↵'),
    send,
  );
  const speed = h('select', {
    class: 'small-field', 'aria-label': 'Ciclos por bit', title: 'Ciclos de reloj que dura cada bit; debe coincidir con el del diseño',
    onchange: () => {
      state.uartCyclesPerBit = Number(speed.value);
      save();
      if (state.report) sendSerial({ uart_cycles_per_bit: state.uartCyclesPerBit });
    },
  });
  const showSpeed = () => {
    const all = [...new Set([...CYCLES_PER_BIT, state.uartCyclesPerBit])].sort((a, b) => a - b);
    speed.replaceChildren(...all.map((n) => h('option', { value: String(n), selected: n === state.uartCyclesPerBit }, `${integer(n)} ciclos/bit`)));
  };
  const clear = h('button', {
    type: 'button', class: 'btn small', title: 'Vacía la pantalla del terminal',
    onclick: () => {
      text = '';
      render();
    },
  }, 'Limpiar');
  const tools = h('div', { class: 'part-tools' }, speed, clear);
  const body = h('div', { class: 'uart-body' }, output, form, status);
  const node = part('UART 8N1', 'uart', tools, body, 'Sin usar en este diseño. Conéctalo con los pines UART_RX (entrada del diseño) y UART_TX (salida).');

  function render() {
    const bottom = output.scrollTop + output.clientHeight >= output.scrollHeight - 4;
    setText(output, text);
    if (bottom) output.scrollTop = output.scrollHeight;
  }

  showSpeed();
  return {
    node,
    /** Bytes ya recibidos. */
    get since() {
      return received;
    },
    forget() {
      [text, received, decoder] = ['', 0, new TextDecoder()];
      render();
    },
    show: showSpeed,
    receive(u) {
      if (u.received !== received) {
        // Si el registro circular del servidor ha descartado algo, se sigue desde donde se pueda.
        if (u.start > received) text += '\n… (se ha perdido texto)\n';
        text = (text + decoder.decode(decode(u.data), { stream: true })).slice(-MAX_TEXT);
        received = u.received;
        render();
      }
      const waiting = u.pending > 0 && `${integer(u.pending)} en cola${state.auto || state.turbo ? '' : ': avanza el reloj'}`;
      const errors = u.framing_errors > 0 && `${integer(u.framing_errors)} con error de trama: revisa los ciclos/bit`;
      setText(status, [`Enviados ${integer(u.sent)}`, waiting, `Recibidos ${integer(u.received)}`, errors].filter(Boolean).join(' · '));
      status.title = status.textContent;
      status.classList.toggle('over', u.framing_errors > 0);
    },
  };
}
