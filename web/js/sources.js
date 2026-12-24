// Columna izquierda: editores de Verilog y pines, y vista de la netlist importada.

import { backToVerilog, editCode, editPcf, synthesize } from './design.js';
import { diagnosticItem, fileOf } from './diagnostics.js';
import { CodeEditor } from './editor.js';
import { currentExample, diagnostics, emit, isDirty, on, save, state } from './store.js';
import { h, icon, integer, Tabs } from './ui.js';

const MAX_PREVIEW = 40_000;

let tabs;
let editors;
const problems = {};
const usingNetlist = {};
let autoPins;
let netlistInfo;
let preview;

export function mountSources(root, collapseButton) {
  const hint = 'Ctrl+Intro: sintetizar';
  const editor = (language, label, onChange) =>
    new CodeEditor({ language, label, onChange, hint, onSubmit: synthesize, onMarks: showProblems });
  editors = { verilog: editor('verilog', 'Código Verilog', editCode), pcf: editor('pcf', 'Restricciones de pines (.pcf)', editPcf) };
  preview = new CodeEditor({ language: 'json', label: 'Netlist JSON importada', readOnly: true });

  const panels = {};
  for (const id of ['verilog', 'pcf']) {
    problems[id] = h('ul', { class: 'problems', 'aria-label': 'Problemas de este fichero' });
    panels[id] = h('div', { class: 'panel' }, editors[id].node, problems[id]);
  }
  usingNetlist.verilog = h('div', { class: 'strip' });
  panels.verilog.prepend(usingNetlist.verilog);
  autoPins = h('div', { class: 'pcf-auto' });
  panels.pcf.append(autoPins);
  netlistInfo = h('dl', { class: 'netlist-info' });
  usingNetlist.json = h('div', { class: 'strip' });
  panels.json = h('div', { class: 'panel' }, usingNetlist.json, netlistInfo, preview.node);

  tabs = new Tabs(
    'Ficheros del diseño',
    [
      { id: 'verilog', label: 'Verilog (.v)', panel: panels.verilog },
      { id: 'pcf', label: 'Pines (.pcf)', panel: panels.pcf },
      { id: 'json', label: 'JSON Yosys', panel: panels.json },
    ],
    (id) => {
      state.leftTab = id;
      save();
    },
  );
  root.append(h('div', { class: 'tabs-row' }, tabs.list, collapseButton), panels.verilog, panels.pcf, panels.json);

  on('replaced', loadTexts);
  on('tab', () => tabs.select(state.leftTab));
  on('design', () => {
    showMarks();
    showAutoPins();
  });
  on('source', showAutoPins);
  loadTexts();
}

function loadTexts() {
  const n = state.netlist;
  editors.verilog.value = state.code;
  editors.pcf.value = n ? n.pcf : state.pcf;
  tabs.show('json', n !== null);
  tabs.select(state.leftTab);
  for (const strip of Object.values(usingNetlist)) {
    strip.hidden = !n;
    if (!n) continue;
    strip.replaceChildren(
      icon('info'),
      h('span', { class: 'text ellipsis', title: n.name }, `En uso: netlist ${n.name}`),
      h('button', { type: 'button', class: 'btn small', onclick: backToVerilog }, 'Volver a Verilog'),
    );
  }
  if (n) showNetlist(n);
  showMarks();
  showAutoPins();
}

/** Resumen de la netlist; el JSON se recorta porque puede ocupar decenas de megas. */
function showNetlist(n) {
  const rows = [['Fichero', n.name]];
  if (n.text === null) {
    rows.push(['Contenido', 'demasiado grande para conservarlo al recargar']);
    preview.value = '';
  } else {
    rows.push(['Tamaño', `${integer(Math.ceil(n.text.length / 1024))} KB`]);
    try {
      const count = (o) => Object.keys(o ?? {}).length;
      // Los módulos sin celdas son solo la declaración de las primitivas de la biblioteca.
      const modules = Object.entries(JSON.parse(n.text).modules).filter(([, m]) => count(m.cells) > 0);
      for (const [name, m] of modules.slice(0, 5)) {
        rows.push([`Módulo ${name}`, `${integer(count(m.ports))} puertos, ${integer(count(m.cells))} celdas`]);
      }
      if (modules.length > 5) rows.push(['Otros', `${integer(modules.length - 5)} módulos`]);
    } catch {
      rows.push(['Módulos', 'no se han podido leer']);
    }
    preview.value =
      n.text.length > MAX_PREVIEW ? `${n.text.slice(0, MAX_PREVIEW)}\n… (recortado: faltan ${integer(n.text.length - MAX_PREVIEW)} caracteres)` : n.text;
  }
  netlistInfo.replaceChildren(...rows.flatMap(([k, v]) => [h('dt', { class: 'ellipsis', title: k }, k), h('dd', { class: 'ellipsis', title: v }, v)]));
}

/** Diagnósticos que corresponden al texto de los editores. */
let active = [];
const relevant = (file) => active.filter((d) => fileOf(d) === file && !(state.netlist && file === 'verilog'));

function showMarks() {
  active = state.failure || !isDirty() ? diagnostics() : [];
  for (const file of ['verilog', 'pcf']) editors[file].setMarks(state.outdated ? [] : relevant(file));
  showProblems();
}

function showProblems() {
  for (const file of ['verilog', 'pcf']) {
    const list = relevant(file).filter((d) => d.severity !== 'info');
    problems[file].replaceChildren(...list.map((d) => diagnosticItem(d, hasPlace(d) ? goToDiagnostic : null)));
    tabs.badge(file, list.length, list.some((d) => d.severity === 'error') ? 'error' : 'warning');
  }
}

/** Sin fichero de pines, el servidor los asigna por nombre: se ofrece copiarlos para editarlos. */
function showAutoPins() {
  const empty = editors.pcf.value.trim() === '';
  autoPins.hidden = !empty;
  if (!empty) return;
  const example = currentExample();
  const fill = (label, pcf) =>
    h('button', {
      type: 'button', class: 'link',
      onclick: () => {
        editors.pcf.value = pcf;
        editPcf(editors.pcf.value);
      },
    }, label);
  autoPins.replaceChildren(
    h('p', {}, 'Vacío: los pines se asignan por el nombre de cada puerto.'),
    ...[
      state.report && !isDirty() && !state.failure && fill('Copiar aquí la asignación automática', state.report.pcf),
      example && fill(`Copiar los del ejemplo «${example.title}»`, example.pcf),
    ].filter(Boolean),
  );
}

/** Si `goToDiagnostic` puede llevar a algún sitio. */
export const hasPlace = (d) => !state.outdated && Boolean(d.line) && fileOf(d) !== null && !(state.netlist && fileOf(d) === 'verilog');

/** Abre el fichero del diagnóstico en su línea. */
export function goToDiagnostic(d) {
  const file = fileOf(d);
  if (!hasPlace(d)) return;
  if (!state.layout.leftOpen) {
    state.layout.leftOpen = true;
    emit('layout');
  }
  tabs.select(file);
  editors[file].goTo(d.line, d.col ?? 1);
}
