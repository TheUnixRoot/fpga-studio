// Analizadores léxicos por líneas para el resaltado de sintaxis.

const VERILOG_KEYWORDS = new Set(
  ('always always_comb always_ff always_latch and assign begin buf case casex casez default defparam else end endcase ' +
    'endfunction endgenerate endmodule endtask for forever function generate genvar if initial module nand negedge nor ' +
    'not or posedge repeat task while xnor xor').split(' '),
);
const VERILOG_TYPES = new Set('inout input integer localparam logic output parameter reg signed supply0 supply1 tri unsigned wire'.split(' '));

/** Más larga que esto, la línea se muestra sin colorear. */
const MAX_LINE = 4000;

/** Parte `line` con la expresión `re` (global); `classify(match)` devuelve la clase de cada trozo. */
function scan(line, re, classify, from = 0) {
  const out = [];
  let at = from;
  re.lastIndex = from;
  for (let m = re.exec(line); m; m = re.exec(line)) {
    if (m.index > at) out.push(['', line.slice(at, m.index)]);
    out.push([classify(m), m[0]]);
    at = re.lastIndex;
  }
  if (at < line.length) out.push(['', line.slice(at)]);
  return out;
}

const VERILOG =
  /(\/\/.*|\/\*.*?(?:\*\/|$))|("(?:[^"\\]|\\.)*"?)|(`\w+|\$\w+)|((?:\d[\d_]*\s*)?'[sS]?[bBoOdDhH]\s*[\da-fA-FxXzZ_?]+|\b\d[\d_]*(?:\.\d+)?\b)|([A-Za-z_][\w$]*)/g;

function verilog(line, inComment) {
  let from = 0;
  const head = [];
  if (inComment) {
    const end = line.indexOf('*/');
    if (end < 0) return [['comment', line]];
    from = end + 2;
    head.push(['comment', line.slice(0, from)]);
  }
  const classify = (m) => {
    if (m[1]) return 'comment';
    if (m[2]) return 'string';
    if (m[3]) return 'directive';
    if (m[4]) return 'number';
    return VERILOG_KEYWORDS.has(m[0]) ? 'keyword' : VERILOG_TYPES.has(m[0]) ? 'type' : '';
  };
  return head.concat(scan(line, VERILOG, classify, from));
}

/** ¿Queda abierto un comentario de bloque al terminar la línea? */
function opensComment(line, inComment) {
  let at = 0;
  for (;;) {
    if (inComment) {
      const end = line.indexOf('*/', at);
      if (end < 0) return true;
      at = end + 2;
      inComment = false;
    }
    const m = /\/\/|\/\*|"(?:[^"\\]|\\.)*"?/.exec(line.slice(at));
    if (!m || m[0] === '//') return false;
    at += m.index + m[0].length;
    inComment = m[0] === '/*';
  }
}

const PCF = /(#.*)|(\bset_io\b)|((?:^|\s)-[\w-]+)|(\b(?:CLK|RST|SW|LED|BTN[CUDLR]?|SEG_VAL|SEG|AN|VGA_(?:X|Y|RGB|WE)|UART_[RT]X)(?=[\s[\d]|$))|(\b\d+\b)/g;
const pcf = (line) =>
  scan(line, PCF, (m) => (m[1] ? 'comment' : m[2] ? 'keyword' : m[3] ? 'directive' : m[4] ? 'type' : 'number'));

const ASM_REST = (registers) =>
  `|(^\\s*[\\w.$]+:)|(\\.[a-z]+)|(#?[-+]?\\b0[xX][\\da-fA-F_]+|#?[-+]?\\b0[bB][01_]+|#?[-+]?\\b\\d+\\b)|(\\$\\w+|\\b(?:${registers})\\b)|([A-Za-z]\\w*)`;
const MIPS = new RegExp(`(#.*|//.*)${ASM_REST('r\\d+|sp|lr|pc')}`, 'g');
const ARM = new RegExp(`(;.*|@.*|//.*|^\\s*#.*)${ASM_REST('r\\d+|sp|lr|pc')}`, 'gi');
const RISCV = new RegExp(`(#.*|//.*)${ASM_REST('x\\d+|zero|ra|sp|gp|tp|fp|pc|t[0-6]|s\\d+|a[0-7]')}`, 'g');

function asm(re) {
  return (line) => {
    let mnemonic = true;
    return scan(line, re, (m) => {
      if (m[1]) return 'comment';
      if (m[2]) return 'type';
      if (m[3]) return 'directive';
      if (m[4]) return 'number';
      if (m[5]) return 'string';
      const first = mnemonic;
      mnemonic = false;
      return first ? 'keyword' : 'type';
    });
  };
}

const HEX = /([#;].*|\/\/.*)|(\.word\b)|(\b(?:0[xX])?[\da-fA-F_]+\b)/g;
const JSON_TOKENS = /("(?:[^"\\]|\\.)*")(?=\s*:)|("(?:[^"\\]|\\.)*"?)|(-?\b\d[\d.eE+-]*\b)|(\b(?:true|false|null)\b)/g;

const LANGUAGES = {
  verilog,
  pcf,
  mips: asm(MIPS),
  arm: asm(ARM),
  rv32i: asm(RISCV),
  hex: (line) => scan(line, HEX, (m) => (m[1] ? 'comment' : m[2] ? 'directive' : 'number')),
  json: (line) => scan(line, JSON_TOKENS, (m) => (m[1] ? 'type' : m[2] ? 'string' : m[3] ? 'number' : 'keyword')),
};

/** Trozos `[clase, texto]` de una línea. */
export const tokenize = (language, line, inComment) =>
  line.length > MAX_LINE ? [['', line]] : LANGUAGES[language](line, inComment);

/** Para cada línea, si empieza dentro de un comentario de bloque. */
export function commentStates(language, lines) {
  const states = new Uint8Array(lines.length);
  if (language !== 'verilog') return states;
  let inside = false;
  lines.forEach((line, i) => {
    states[i] = inside ? 1 : 0;
    if (inside || line.includes('/*')) inside = opensComment(line, inside);
  });
  return states;
}
