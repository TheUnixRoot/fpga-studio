// Construcción del DOM y componentes comunes. Los datos entran siempre como texto, nunca como HTML.

const SVG = 'http://www.w3.org/2000/svg';

const ICONS = {
  chip: 'M4.5 4.5h7v7h-7zM6 1.5v3M10 1.5v3M6 11.5v3M10 11.5v3M1.5 6h3M1.5 10h3M11.5 6h3M11.5 10h3',
  down: 'M3 6l5 5 5-5',
  check: 'M3 8.5l3.5 3.5L13 4.5',
  play: 'M5 3l8 5-8 5z',
  pause: 'M5 3v10M11 3v10',
  step: 'M3 3l6 5-6 5zM12.5 3v10',
  reset: 'M3 8a5 5 0 1 0 1.6-3.7M3 2.5v3h3',
  upload: 'M8 10.5V2.5M5 5l3-3 3 3M2.5 10.5v3h11v-3',
  download: 'M8 2.5v8M5 8l3 3 3-3M2.5 10.5v3h11v-3',
  error: 'M8 1.8a6.2 6.2 0 1 0 0 12.4A6.2 6.2 0 0 0 8 1.8zM8 4.8v4M8 11.1v.1',
  warning: 'M8 2.2L14.3 13.5H1.7zM8 6.5v3.2M8 11.6v.1',
  info: 'M8 1.8a6.2 6.2 0 1 0 0 12.4A6.2 6.2 0 0 0 8 1.8zM8 7.3v4M8 4.9v.1',
  plus: 'M8 3v10M3 8h10',
  minus: 'M3 8h10',
  fit: 'M2.5 6V2.5H6M10 2.5h3.5V6M13.5 10v3.5H10M6 13.5H2.5V10',
  collapseLeft: 'M10 3L5 8l5 5M13.5 3v10',
  collapseRight: 'M6 3l5 5-5 5M2.5 3v10',
  close: 'M4 4l8 8M12 4l-8 8',
  screen: 'M2 2.5h12v8.5H2zM8 11v2.5M5 13.5h6',
  terminal: 'M2 3h12v10H2zM4.5 6l2 2-2 2M8.5 10h3',
  exam: 'M4 2h8v12H4zM6 5.5l1 1 2-2M6 9.5l1 1 2-2',
  wave: 'M1.5 11.5h3v-7h4v7h3v-7h3',
  board: 'M2 3h12v10H2zM4.5 5.5h3v3h-3zM10 6h1.5M10 8.5h1.5M4.5 11h7',
  memory: 'M3 3.5h10v9H3zM3 6.5h10M3 9.5h10M6.5 3.5v9',
};

export function icon(name) {
  const svg = document.createElementNS(SVG, 'svg');
  svg.setAttribute('viewBox', '0 0 16 16');
  svg.setAttribute('class', 'icon');
  svg.setAttribute('aria-hidden', 'true');
  const path = document.createElementNS(SVG, 'path');
  path.setAttribute('d', ICONS[name]);
  svg.append(path);
  return svg;
}

/** `h('button', { class: 'btn', onclick: fn, 'aria-label': '…' }, 'texto', nodo)`. */
export function h(tag, props = {}, ...children) {
  const node = document.createElement(tag);
  for (const [key, value] of Object.entries(props)) {
    if (value === undefined || value === null) continue;
    if (key === 'class') node.className = value;
    else if (key === 'style') Object.assign(node.style, value);
    else if (key.startsWith('on')) node.addEventListener(key.slice(2), value);
    else if (key === 'role' || key.includes('-')) node.setAttribute(key, value);
    else node[key] = value;
  }
  node.append(...children.flat().filter((c) => c !== null && c !== undefined && c !== false));
  return node;
}

/** Elemento de texto con puntos suspensivos y el texto completo como ayuda emergente. */
export function ellipsis(tag, text, cls = '') {
  return h(tag, { class: `ellipsis ${cls}`, title: text }, text);
}

/**
 * Cara de un botón cuyo texto cambia: todas ocupan el mismo hueco, así que el botón mide siempre lo que la
 * mayor y no desplaza a sus vecinos. `show(i)` elige la visible.
 */
export function faces(...contents) {
  const all = contents.map((c) => h('span', { class: 'face' }, c));
  const node = h('span', { class: 'faces' }, all);
  node.show = (i) => all.forEach((f, k) => f.classList.toggle('off', k !== i));
  node.show(0);
  return node;
}

export function setText(node, text) {
  if (node.textContent !== text) node.textContent = text;
}

/** Agrupa repintados en el siguiente fotograma. */
export function frame(fn) {
  let pending = false;
  return () => {
    if (pending) return;
    pending = true;
    requestAnimationFrame(() => {
      pending = false;
      fn();
    });
  };
}

/** En pantallas estrechas las columnas se apilan y quien se desplaza es la página (ver layout.css). */
const stacked = matchMedia('(max-width: 1000px)');
/** Si la rueda debe hacer zoom; con la página desplazable hace falta Ctrl, para no atrapar el puntero. */
export const wheelZooms = (e) => !stacked.matches || e.ctrlKey || e.metaKey;

export const reducedMotion = matchMedia('(prefers-reduced-motion: reduce)');

const numbers = new Intl.NumberFormat('es-ES', { useGrouping: 'always' });
const formats = new Map();
export const integer = (n) => numbers.format(n);
export function decimal(n, digits) {
  if (!formats.has(digits)) {
    formats.set(digits, new Intl.NumberFormat('es-ES', { minimumFractionDigits: digits, maximumFractionDigits: digits }));
  }
  return formats.get(digits).format(n);
}
/** Con los decimales que tenga, dos como mucho. */
const short = new Intl.NumberFormat('es-ES', { maximumFractionDigits: 2 });
export const number = (n) => short.format(n);
/** Con su signo siempre a la vista. */
export const signed = (n, digits) => `${n < 0 ? '−' : '+'}${decimal(Math.abs(n), digits)}`;
/** Holgura en ns; con más decimales si redondeada parecería cero. */
export const slackNs = (n, digits) => {
  if (n === 0 || Math.abs(n) >= 0.5 * 10 ** -digits) return `${signed(n, digits)} ns`;
  if (Math.abs(n) >= 0.00005) return `${signed(n, 4)} ns`;
  return `${n < 0 ? '> ' : '< '}${signed(Math.sign(n) * 0.0001, 4)} ns`;
};
export const percent = (n) => `${n > 0 && n < 1 ? '<1' : Math.round(n)} %`;

export function announce(text) {
  document.getElementById('announcer').textContent = text;
}

/** Botón de dos estados. `onChange` recibe el nuevo valor. */
export function toggle(label, pressed, onChange, props = {}) {
  const button = h('button', { type: 'button', class: 'btn small', 'aria-pressed': String(pressed), ...props }, label);
  button.set = (v) => button.setAttribute('aria-pressed', String(v));
  button.addEventListener('click', () => {
    const next = button.getAttribute('aria-pressed') !== 'true';
    button.set(next);
    onChange(next);
  });
  return button;
}

let nextId = 0;
export const uid = (prefix) => `${prefix}-${++nextId}`;

/**
 * Pestañas accesibles con flechas, Inicio y Fin.
 * `items`: `[{ id, label, panel }]`; el panel se muestra u oculta aquí.
 */
export class Tabs {
  constructor(label, items, onSelect) {
    this.items = items;
    this.onSelect = onSelect;
    this.current = null;
    this.list = h('div', { class: 'tabs', role: 'tablist', 'aria-label': label });
    for (const item of items) {
      const id = uid('tab');
      item.button = h(
        'button',
        { type: 'button', class: 'tab', role: 'tab', id, tabIndex: -1, onclick: () => this.select(item.id) },
        item.label,
      );
      item.panel.id ||= uid('panel');
      item.panel.setAttribute('role', 'tabpanel');
      item.panel.setAttribute('aria-labelledby', id);
      item.button.setAttribute('aria-controls', item.panel.id);
      this.list.append(item.button);
    }
    this.list.addEventListener('keydown', (e) => this.onKey(e));
  }

  onKey(e) {
    const visible = this.items.filter((i) => !i.button.hidden);
    const at = visible.findIndex((i) => i.id === this.current);
    const n = visible.length;
    const to = { ArrowRight: (at + 1) % n, ArrowLeft: (at + n - 1) % n, Home: 0, End: n - 1 }[e.key];
    if (to === undefined) return;
    e.preventDefault();
    this.select(visible[to].id);
    visible[to].button.focus();
  }

  select(id) {
    if (!this.items.some((i) => i.id === id && !i.button.hidden)) id = this.items[0].id;
    const changed = id !== this.current;
    this.current = id;
    for (const item of this.items) {
      const on = item.id === id;
      item.button.setAttribute('aria-selected', String(on));
      item.button.tabIndex = on ? 0 : -1;
      item.panel.hidden = !on;
    }
    if (changed) this.onSelect(id);
  }

  show(id, visible) {
    this.items.find((i) => i.id === id).button.hidden = !visible;
    if (!visible && this.current === id) this.select(this.items[0].id);
  }

  /** Contador junto al nombre; 0 lo quita. */
  badge(id, count, severity = '') {
    const { button } = this.items.find((i) => i.id === id);
    button.querySelector('.count')?.remove();
    if (count > 0) button.append(h('span', { class: `count ${severity}` }, String(count)));
  }
}

/** Botón que abre una lista de opciones: `items()` → `[{ id, title, aside, detail, checked }]`. */
export function menuButton(props, items, onPick) {
  const button = h('button', { type: 'button', 'aria-haspopup': 'menu', 'aria-expanded': 'false', ...props });
  let menu = null;

  const close = (refocus) => {
    if (!menu) return;
    menu.remove();
    menu = null;
    button.setAttribute('aria-expanded', 'false');
    document.removeEventListener('pointerdown', outside, true);
    removeEventListener('resize', dismiss);
    if (refocus) button.focus();
  };
  const dismiss = () => close(false);
  const outside = (e) => {
    if (!menu.contains(e.target) && !button.contains(e.target)) close(false);
  };
  const open = () => {
    menu = h('div', { class: 'menu', role: 'menu', 'aria-label': props['aria-label'] ?? '' });
    for (const item of items()) {
      menu.append(
        h(
          'button',
          {
            type: 'button', class: 'menu-item', role: 'menuitemradio', tabIndex: -1, 'aria-checked': String(!!item.checked),
            onclick: () => {
              close(true);
              onPick(item.id);
            },
          },
          h('span', { class: 'check' }, item.checked ? icon('check') : ''),
          h('span', {}, item.title),
          h('span', { class: 'aside' }, item.aside ?? ''),
          item.detail && h('span', { class: 'detail' }, item.detail),
        ),
      );
    }
    document.body.append(menu);
    const r = button.getBoundingClientRect();
    menu.style.width = `${Math.min(Math.max(r.width, 420), innerWidth - 16)}px`;
    menu.style.left = `${Math.max(8, Math.min(r.left, innerWidth - menu.offsetWidth - 8))}px`;
    menu.style.top = `${r.bottom + 4}px`;
    menu.style.maxHeight = `${innerHeight - r.bottom - 12}px`;
    button.setAttribute('aria-expanded', 'true');
    (menu.querySelector('[aria-checked="true"]') ?? menu.firstElementChild)?.focus();
    menu.addEventListener('keydown', onKey);
    document.addEventListener('pointerdown', outside, true);
    addEventListener('resize', dismiss);
  };
  const onKey = (e) => {
    const all = [...menu.children];
    const at = all.indexOf(document.activeElement);
    const to = { ArrowDown: (at + 1) % all.length, ArrowUp: (at + all.length - 1) % all.length, Home: 0, End: all.length - 1 }[e.key];
    if (to !== undefined) all[to].focus();
    else if (e.key === 'Escape') close(true);
    else if (e.key === 'Tab') return close(true);
    else return;
    e.preventDefault();
  };
  button.addEventListener('click', () => (menu ? close(true) : open()));
  button.addEventListener('keydown', (e) => {
    if (e.key === 'ArrowDown' && !menu) {
      e.preventDefault();
      open();
    }
  });
  return button;
}

/** Diálogo de confirmación dentro de la página. Resuelve a `true` si se acepta. */
export function confirmDialog({ title, text, accept }) {
  return new Promise((resolve) => {
    const ok = h('button', { type: 'button', class: 'btn primary', onclick: () => dialog.close('ok') }, accept);
    const cancel = h('button', { type: 'button', class: 'btn', onclick: () => dialog.close() }, 'Cancelar');
    const heading = h('h2', { id: uid('dialog') }, title);
    const dialog = h(
      'dialog',
      { 'aria-labelledby': heading.id },
      heading,
      h('p', {}, text),
      h('div', { class: 'actions' }, cancel, ok),
    );
    dialog.addEventListener('close', () => {
      dialog.remove();
      resolve(dialog.returnValue === 'ok');
    });
    document.body.append(dialog);
    dialog.showModal();
    cancel.focus();
  });
}

const notices = new Map();

/** Aviso no bloqueante bajo la barra; repetir `id` lo sustituye. */
export function notice(id, { kind = 'info', text, action, onAction }) {
  dismissNotice(id);
  const node = h(
    'div',
    { class: `notice ${kind}` },
    icon(kind),
    h('span', { class: 'text' }, text),
    action &&
      h('button', {
        type: 'button', class: 'btn small',
        onclick: () => {
          dismissNotice(id);
          onAction();
        },
      }, action),
    h('button', { type: 'button', class: 'btn small square quiet', 'aria-label': 'Cerrar aviso', onclick: () => dismissNotice(id) }, icon('close')),
  );
  notices.set(id, node);
  document.getElementById('notices').append(node);
}

export function dismissNotice(id) {
  notices.get(id)?.remove();
  notices.delete(id);
}

export function emptyState(iconName, title, text, ...actions) {
  return h(
    'div',
    { class: 'empty' },
    icon(iconName),
    h('h3', {}, title),
    h('p', {}, text),
    actions.length > 0 && h('div', { class: 'actions' }, actions),
  );
}

/** Ayuda emergente única para lienzos. */
const tip = h('div', { class: 'tooltip', hidden: true });
export function showTooltip(x, y, title, lines) {
  if (!tip.isConnected) document.body.append(tip);
  tip.replaceChildren(h('b', {}, title), ...lines.map((l) => h('span', {}, l)));
  tip.hidden = false;
  const { offsetWidth: w, offsetHeight: hh } = tip;
  tip.style.left = `${x + 14 + w > innerWidth ? Math.max(4, x - w - 10) : x + 14}px`;
  tip.style.top = `${y + 16 + hh > innerHeight ? Math.max(4, y - hh - 10) : y + 16}px`;
}
export function hideTooltip() {
  tip.hidden = true;
}

/** Ajusta el lienzo a su tamaño CSS y a la densidad de la pantalla. Devuelve el contexto ya escalado. */
export function fitCanvas(canvas, width, height) {
  const dpr = devicePixelRatio || 1;
  const [w, hh] = [Math.max(1, Math.round(width * dpr)), Math.max(1, Math.round(height * dpr))];
  if (canvas.width !== w || canvas.height !== hh) {
    canvas.width = w;
    canvas.height = hh;
  }
  const ctx = canvas.getContext('2d');
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.clearRect(0, 0, width, height);
  return ctx;
}
