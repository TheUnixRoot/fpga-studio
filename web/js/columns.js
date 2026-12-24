// Tres columnas con divisores arrastrables y paneles laterales plegables.

import { emit, on, save, state } from './store.js';
import { h, icon } from './ui.js';

const LIMITS = { left: [260, 0.55], right: [220, 0.4] };
const MIN_CENTRE = 420;
const RAIL = 30;

const byId = (id) => document.getElementById(id);

/** Botón para plegar un lado; se coloca en la cabecera de su columna. */
export const collapseButton = (side, name) =>
  h('button', {
    type: 'button', class: 'btn small square quiet', title: `Plegar ${name}`, 'aria-label': `Plegar ${name}`,
    onclick: () => setOpen(side, false),
  }, icon(side === 'left' ? 'collapseLeft' : 'collapseRight'));

function setOpen(side, open) {
  state.layout[`${side}Open`] = open;
  emit('layout');
  (open ? byId(side).querySelector('button:not(.rail)') : byId(side).querySelector('.rail')).focus();
}

export function mountColumns() {
  for (const [side, name] of [['left', 'Editor'], ['right', 'Informe']]) {
    byId(side).append(
      h(
        'button',
        { type: 'button', class: 'rail', 'aria-label': `Desplegar ${name.toLowerCase()}`, title: 'Desplegar', onclick: () => setOpen(side, true) },
        icon(side === 'left' ? 'collapseRight' : 'collapseLeft'),
        h('span', {}, name),
      ),
    );
    mountSplitter(side, name);
  }
  on('layout', () => {
    apply();
    save();
  });
  addEventListener('resize', apply);
  apply();
}

const defaultWidth = (side) => Math.round(Math.min(Math.max(innerWidth * (side === 'left' ? 0.285 : 0.195), 256), side === 'left' ? 560 : 340));
const width = (side) => state.layout[side] ?? defaultWidth(side);

function clamp(side, value) {
  const other = side === 'left' ? 'right' : 'left';
  const taken = state.layout[`${other}Open`] ? width(other) : RAIL;
  const [min, share] = LIMITS[side];
  return Math.round(Math.max(min, Math.min(value, innerWidth * share, innerWidth - taken - MIN_CENTRE)));
}

function apply() {
  for (const side of ['left', 'right']) {
    const open = state.layout[`${side}Open`];
    byId(side).classList.toggle('collapsed', !open);
    const px = clamp(side, width(side));
    byId('columns').style.setProperty(`--w-${side}`, `${open ? px : RAIL}px`);
    byId(`split-${side}`).setAttribute('aria-valuenow', String(px));
  }
}

function mountSplitter(side, name) {
  const bar = byId(`split-${side}`);
  const sign = side === 'left' ? 1 : -1;
  bar.tabIndex = 0;
  bar.setAttribute('role', 'separator');
  bar.setAttribute('aria-orientation', 'vertical');
  bar.setAttribute('aria-label', `Ancho de la columna ${name}`);
  bar.setAttribute('aria-valuemin', String(LIMITS[side][0]));
  bar.title = 'Arrastra para cambiar el ancho; doble clic para restablecerlo';

  const resize = (px) => {
    state.layout[side] = clamp(side, px);
    state.layout[`${side}Open`] = true;
    emit('layout');
  };
  bar.addEventListener('pointerdown', (e) => {
    if (e.button !== 0) return;
    const from = e.clientX - sign * byId(side).offsetWidth;
    const move = (ev) => resize(sign * (ev.clientX - from));
    bar.setPointerCapture(e.pointerId);
    bar.classList.add('dragging');
    document.body.classList.add('resizing');
    bar.addEventListener('pointermove', move);
    bar.addEventListener('lostpointercapture', () => {
      bar.removeEventListener('pointermove', move);
      bar.classList.remove('dragging');
      document.body.classList.remove('resizing');
    }, { once: true });
  });
  bar.addEventListener('dblclick', () => {
    state.layout[side] = null;
    emit('layout');
  });
  bar.addEventListener('keydown', (e) => {
    const delta = { ArrowLeft: -16, ArrowRight: 16 }[e.key];
    if (!delta) return;
    e.preventDefault();
    resize(byId(side).offsetWidth + sign * delta);
  });
}
