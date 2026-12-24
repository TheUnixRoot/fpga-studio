// Pestaña «Evaluador (Testbench)»: suite de pruebas, nota, restricciones y casos con lo esperado y lo obtenido.

import * as api from './api.js';
import { diagnosticItem } from './diagnostics.js';
import { hasExamplePins, loadExample } from './design.js';
import { CodeEditor } from './editor.js';
import { reportFailure } from './sim.js';
import { currentSource, on, save, sourceKey, state } from './store.js';
import { announce, confirmDialog, decimal, dismissNotice, emptyState, faces, h, icon, integer, notice, number, uid } from './ui.js';

const OWN = 'propia';
const TEMPLATE = `{
  "name": "Mi práctica",
  "max_lut4": 100,
  "forbid_latches": true,
  "tests": [
    { "name": "Primer caso", "points": 1, "steps": [
      { "reset": true },
      { "sw": "0x0001", "cycles": 10, "expect_led": "0x0001" }
    ] }
  ]
}
`;

/** Nombre, relación con el límite y formato de cada restricción. */
const CONSTRAINTS = {
  device: ['Chip', '', String],
  max_lut4: ['LUT4', '≤ ', integer],
  max_dff: ['DFF', '≤ ', integer],
  max_bram: ['BRAM', '≤ ', integer],
  max_dsp: ['DSP', '≤ ', integer],
  min_fmax_mhz: ['Fmax', '≥ ', (v) => `${number(v)} MHz`],
  forbid_latches: ['Latches', '', integer],
};
const CHECKS = { expect_led: 'LED', expect_seg: 'Visualizador', expect_uart_tx_contains: 'Texto en UART_TX', expect_vga_pixel: 'Píxel VGA' };

export function graderView() {
  let presets = [];
  let busy = false;
  /** Última evaluación: `{ report, key, text }`, para saber si sigue siendo la del código y la suite actuales. */
  let last = null;

  // ---------------------------------------------------------------- Suite
  const editor = new CodeEditor({
    language: 'json', label: 'Suite de pruebas (JSON)', hint: 'Ctrl+Intro: ejecutar evaluación', onSubmit: run,
    onChange: (text) => {
      state.suite ??= { preset: null, text: '' };
      state.suite.text = text;
      save();
      showStale();
    },
  });
  const problems = h('ul', { class: 'problems', 'aria-label': 'Problemas de la evaluación', 'aria-live': 'polite' });
  const select = h('select', { class: 'small-field', 'aria-label': 'Suite', onchange: () => choose(select.value) });
  const openExample = h('button', { type: 'button', class: 'btn small', title: 'Carga en el editor el ejemplo que resuelve esta suite', onclick: () => loadExample(preset()?.example) }, 'Abrir su ejemplo');
  const runFaces = faces([icon('exam'), 'Ejecutar Evaluación'], [h('span', { class: 'spinner' }), 'Evaluando…']);
  const runButton = h('button', { type: 'button', class: 'btn small primary push', title: 'Sintetiza el código del editor y le pasa todas las pruebas (Ctrl+Intro en el editor de la suite)', onclick: run }, runFaces);
  const tools = h('div', { class: 'toolbar' }, h('label', { class: 'field' }, h('span', { class: 'muted' }, 'Suite'), select), openExample, runButton);

  const results = h('div', { class: 'grade-results' });
  const stale = h('div', { class: 'strip warning', hidden: true }, icon('warning'), h('div', { class: 'text' }, 'El código o la suite han cambiado desde esta evaluación.'));
  const panel = h(
    'div',
    { class: 'panel' },
    tools,
    h('div', { class: 'grader' }, h('div', { class: 'program-left' }, editor.node, problems), h('div', { class: 'grade-side' }, stale, results)),
  );

  const preset = (id = state.suite?.preset) => presets.find((p) => p.id === id);

  function showSelect() {
    const chosen = state.suite.preset;
    select.replaceChildren(
      ...presets.map((p) => h('option', { value: p.id }, p.title)),
      // Todavía sin el catálogo: se conserva el nombre de la que estaba elegida.
      ...(chosen && !preset() ? [h('option', { value: chosen }, chosen)] : []),
      h('option', { value: OWN }, 'Suite propia'),
    );
    select.value = chosen ?? OWN;
    openExample.hidden = !preset();
  }

  async function choose(id) {
    // Sin el catálogo no se sabe si la incluida está editada: se pregunta siempre.
    const original = state.suite.preset ? preset()?.suite : TEMPLATE;
    const accepted = state.suite.text === original || state.suite.text.trim() === '' || (await confirmDialog({
      title: '¿Descartar tu suite?',
      text: 'Has editado la suite actual. Si eliges otra, se sustituirá y no se podrá recuperar.',
      accept: 'Descartar y cambiar',
    }));
    if (accepted) setSuite(preset(id) ? id : null);
    else select.value = state.suite.preset ?? OWN;
  }

  function setSuite(id) {
    state.suite = { preset: id, text: preset(id)?.suite ?? TEMPLATE };
    save();
    editor.value = state.suite.text;
    problems.replaceChildren();
    showSelect();
    showStale();
  }

  let loading = null;
  /** Carga las suites incluidas la primera vez que hace falta. */
  function load() {
    if (loading) return loading;
    if (state.suite) {
      // Lo guardado se ve aunque el servidor no responda.
      if (editor.value !== state.suite.text) editor.value = state.suite.text;
      showSelect();
    }
    loading = api.get('/grade/presets').then(({ presets: list }) => {
      presets = list;
      // Mientras tanto se ha podido escribir en el editor: no se toca.
      if (state.suite) showSelect();
      else {
        const own = presets.find((p) => p.example === state.exampleId);
        setSuite((own ?? presets[0]).id);
      }
    }, (e) => {
      loading = null;
      reportFailure(e, load);
    });
    return loading;
  }

  // ---------------------------------------------------------------- Evaluación
  async function run() {
    if (busy || state.busy) return;
    if (!state.suite) await load();
    if (!state.suite || busy || state.busy) return;
    const focused = document.activeElement;
    const source = currentSource();
    if (source.source === null) {
      showProblems([{ severity: 'error', stage: 'sim', code: 'NETLIST', message: `Vuelve a importar «${state.netlist.name}»: es demasiado grande para conservarla en el navegador.` }]);
      return;
    }
    busy = runButton.disabled = true;
    runFaces.show(1);
    dismissNotice('grade');
    let online = true;
    const { text } = state.suite;
    const key = sourceKey(source);
    try {
      // La suite puede traer su chip y sus pines: solo ceden ante los que haya escrito el usuario.
      const { device_id: device, ...rest } = source;
      const body = { ...rest, suite: text, pcf: hasExamplePins(source) && suggests(text, 'pcf') ? '' : source.pcf };
      if (!suggests(text, 'device')) body.device_id = device;
      const report = await api.post('/grade', body);
      last = { report, key, text };
      showProblems([]);
      showResults();
      announce(`Evaluación terminada: ${report.score} de ${report.max_score} puntos`);
    } catch (e) {
      // Sin conexión, o un servidor saturado: ni el diseño ni la suite tienen la culpa.
      online = e instanceof api.ApiError;
      if (!online) reportFailure(e, run);
      else if (e.status >= 500) notice('grade', { kind: 'error', text: e.message, action: 'Reintentar', onAction: run });
      else {
        last = null;
        const place = /línea (\d+), columna (\d+)/.exec(e.message);
        const own = { severity: 'error', stage: 'suite', code: 'SUITE', message: e.message, line: place && Number(place[1]), col: place && Number(place[2]) };
        const errors = e.diagnostics.filter((d) => d.severity === 'error');
        showProblems(errors.length ? errors : [own], errors.length === 0);
        showFailure(errors, e.status === 413);
        announce(`No se ha podido evaluar: ${e.message}`);
      }
    } finally {
      busy = false;
      runFaces.show(0);
      runButton.disabled = state.busy;
      // Al desactivar el botón el navegador le quita el foco.
      if (document.activeElement === document.body) focused?.focus({ preventScroll: true });
      showStale();
      // Si antes no había conexión, el aviso para reintentarlo ya se ha retirado.
      if (online && presets.length === 0) load();
    }
  }

  /** ¿Trae la suite ese campo? Si el JSON no es válido ya lo dirá el servidor. */
  function suggests(text, field) {
    try {
      return Boolean(JSON.parse(text)?.[field]);
    } catch {
      return false;
    }
  }

  /** `inSuite`: las líneas de los errores son del editor de esta pestaña. */
  function showProblems(list, inSuite = false) {
    editor.setMarks(inSuite ? list : []);
    problems.replaceChildren(...list.map((d) => diagnosticItem(d, inSuite ? (x) => editor.goTo(x.line, x.col ?? 1) : null)));
  }

  function showStale() {
    stale.hidden = !last || (last.key === sourceKey() && last.text === state.suite.text);
  }

  // ---------------------------------------------------------------- Resultados
  function showEmpty() {
    results.replaceChildren(emptyState('exam', 'Pon nota a tu diseño', 'La evaluación sintetiza el código del editor, comprueba los límites de recursos y velocidad, y mueve la placa caso por caso sobre la netlist.'));
  }

  /** `errors`: los del diseño; si no hay ninguno, el problema es la suite. */
  function showFailure(errors, tooBig) {
    const pins = errors.some((d) => d.stage === 'pcf');
    const fits = errors.some((d) => d.stage === 'pnr');
    const actions = pins && preset() ? [h('button', { type: 'button', class: 'btn', onclick: () => loadExample(preset().example) }, 'Abrir su ejemplo')] : [];
    if (pins) results.replaceChildren(emptyState('error', 'El diseño no se puede evaluar', 'No encaja con los pines de esta suite: comprueba que tenga los mismos puertos que pide el enunciado.', ...actions));
    else if (fits) results.replaceChildren(emptyState('error', 'El diseño no se puede evaluar', 'No cabe en el chip con el que se evalúa: el motivo está en la lista de problemas.'));
    else if (errors.length && state.netlist) results.replaceChildren(emptyState('error', 'El diseño no se puede evaluar', 'La netlist importada tiene errores: vuelve a generarla e impórtala de nuevo.'));
    else if (errors.length) results.replaceChildren(emptyState('error', 'El diseño no se puede evaluar', 'El código tiene errores: corrígelos en el editor de Verilog y vuelve a evaluar.'));
    else results.replaceChildren(emptyState('error', 'La suite no se puede ejecutar', tooBig ? 'La petición es demasiado grande: acorta la suite o el diseño.' : 'Corrige el JSON de la suite y vuelve a intentarlo.'));
  }

  function showResults() {
    const { report: r } = last;
    const failed = r.constraints.filter((c) => !c.ok).length;
    const reasons = [
      r.failed > 0 && `${integer(r.failed)} ${r.failed === 1 ? 'caso falla' : 'casos fallan'}`,
      failed > 0 && `${integer(failed)} ${failed === 1 ? 'restricción incumplida' : 'restricciones incumplidas'}`,
    ].filter(Boolean);
    const share = r.max_score ? (r.score / r.max_score) * 100 : r.approved ? 100 : 0;
    const constraintsTitle = h('h3', { id: uid('grade') }, 'Restricciones');
    const casesTitle = h('h3', { id: uid('grade') }, 'Casos de prueba');
    results.replaceChildren(
      h(
        'section',
        { class: `score ${r.approved ? 'ok' : 'bad'}` },
        h('div', { class: 'score-line' }, h('b', { class: 'mono' }, `${integer(r.score)} / ${integer(r.max_score)} puntos`), h('span', { class: 'verdict' }, icon(r.approved ? 'check' : 'close'), r.approved ? 'Aprobado' : 'No superado')),
        h('div', { class: 'track', role: 'progressbar', 'aria-label': 'Nota', 'aria-valuemin': '0', 'aria-valuemax': String(r.max_score), 'aria-valuenow': String(r.score) }, h('div', { class: 'fill', style: { width: `${share}%` } })),
        h('p', { class: 'muted' }, `«${r.design}» en ${r.device}${r.fmax_mhz ? ` · Fmax ${decimal(r.fmax_mhz, 1)} MHz` : ''} · ${reasons.join(' y ') || 'todos los casos y restricciones se cumplen'}`),
      ),
      ...(r.constraints.length ? [constraintsTitle, h('ul', { class: 'constraints', 'aria-labelledby': constraintsTitle.id }, r.constraints.map(constraint))] : []),
      ...(r.tests.length ? [casesTitle, h('div', { class: 'cases', role: 'group', 'aria-labelledby': casesTitle.id }, r.tests.map(testCase))] : []),
    );
    results.scrollTop = 0;
  }

  const mark = (ok) => h('span', { class: `outcome ${ok ? 'ok' : 'bad'}` }, icon(ok ? 'check' : 'close'), h('span', { class: 'sr-only' }, ok ? 'Correcto: ' : 'Falla: '));

  function constraint({ kind, limit, actual, ok }) {
    const [name, relation, format] = CONSTRAINTS[kind] ?? [kind, '', String];
    return h('li', {}, mark(ok), h('span', {}, name), h('b', { class: 'mono' }, actual === null ? 'sin caminos' : format(actual)), h('span', { class: 'muted' }, `debe ser ${relation}${format(limit)}`));
  }

  /** Los casos que fallan se abren solos, con las comprobaciones fallidas marcadas. */
  function testCase(t) {
    return h(
      'details',
      { class: 'case', open: !t.ok },
      h('summary', {}, mark(t.ok), h('span', { class: 'name' }, t.name), h('span', { class: 'muted mono' }, `${integer(t.cycles)} ${t.cycles === 1 ? 'ciclo' : 'ciclos'}`), h('b', { class: 'mono' }, `${integer(t.earned)} / ${integer(t.points)}`)),
      t.error && h('p', { class: 'case-error' }, t.error),
      t.checks.length > 0 && h(
        'table',
        { class: t.checks.some((c) => c.cycle > 99_999) ? 'long' : '' },
        h('thead', {}, h('tr', {}, ['', 'Paso', 'Ciclo', 'Comprobación', 'Esperado', 'Obtenido'].map((x) => h('th', { scope: 'col' }, x)))),
        h('tbody', {}, t.checks.map((c) =>
          h(
            'tr',
            { class: c.ok ? '' : 'bad' },
            h('td', {}, mark(c.ok)), h('td', { class: 'mono' }, String(c.step)), h('td', { class: 'mono' }, integer(c.cycle)),
            h('td', {}, CHECKS[c.kind] ?? c.kind), h('td', { class: 'mono value' }, c.expected), h('td', { class: 'mono value' }, c.got),
          ))),
      ),
    );
  }

  on('source', showStale);
  on('busy', () => (runButton.disabled = busy || state.busy));
  showEmpty();

  return {
    panel,
    options: () => ({}),
    show: load,
  };
}
