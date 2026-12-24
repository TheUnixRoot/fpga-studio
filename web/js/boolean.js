// Tabla de verdad de una LUT → expresión booleana corta con la sintaxis de Verilog.

const cache = new Map();

/** `tt`: 16 bits; `k`: entradas usadas (0..4); `names`: nombre de cada una. */
export function expression(tt, names) {
  const k = names.length;
  const key = tt * 8 + k;
  if (!cache.has(key)) cache.set(key, minimize(tt & mask(k), k));
  return cache.get(key).replace(/\{(\d)\}/g, (_, i) => names[i]);
}

const mask = (k) => (k === 4 ? 0xffff : (1 << (1 << k)) - 1);
const bit = (tt, i) => (tt >> i) & 1;

function minimize(tt, k) {
  if (tt === 0) return '0';
  if (tt === mask(k)) return '1';
  const special = parity(tt, k) ?? multiplexer(tt, k);
  if (special) return special;
  const direct = sumOfProducts(tt, k);
  const inverse = sumOfProducts(~tt & mask(k), k);
  if (inverse.literals + 2 >= direct.literals) return direct.text;
  return `~(${inverse.text})`;
}

function parity(tt, k) {
  if (k < 2) return null;
  let odd = 0;
  for (let i = 0; i < 1 << k; i++) if (ones(i) % 2) odd |= 1 << i;
  const text = Array.from({ length: k }, (_, i) => `{${i}}`).join(' ^ ');
  if (tt === odd) return text;
  return tt === (~odd & mask(k)) ? `~(${text})` : null;
}

/** `s ? a : b` con tres entradas. */
function multiplexer(tt, k) {
  if (k !== 3) return null;
  for (let s = 0; s < 3; s++) {
    const [a, b] = [0, 1, 2].filter((i) => i !== s);
    for (const [one, zero] of [[a, b], [b, a]]) {
      const same = Array.from({ length: 8 }, (_, i) => bit(tt, i) === bit(i, bit(i, s) ? one : zero)).every(Boolean);
      if (same) return `{${s}} ? {${one}} : {${zero}}`;
    }
  }
  return null;
}

function ones(n) {
  let c = 0;
  for (; n; n &= n - 1) c++;
  return c;
}

/** Cobertura mínima exacta: con 4 variables hay como mucho 13 implicantes primos. */
function sumOfProducts(tt, k) {
  const cubes = [];
  for (let care = 0; care < 1 << k; care++) {
    for (let value = 0; value < 1 << k; value++) {
      if (value & ~care) continue;
      let cover = 0;
      for (let i = 0; i < 1 << k; i++) if ((i & care) === value) cover |= 1 << i;
      if ((cover & ~tt) === 0) cubes.push({ care, value, cover, cost: ones(care) });
    }
  }
  const primes = cubes.filter((c) => !cubes.some((d) => d !== c && (c.cover & ~d.cover) === 0 && d.cover !== c.cover));
  let best = null;
  for (let set = 1; set < 1 << primes.length; set++) {
    const chosen = primes.filter((_, i) => bit(set, i));
    if (chosen.reduce((c, p) => c | p.cover, 0) !== tt) continue;
    const literals = chosen.reduce((n, p) => n + p.cost, 0);
    if (!best || chosen.length < best.chosen.length || (chosen.length === best.chosen.length && literals < best.literals)) best = { chosen, literals };
  }
  const term = (p) => {
    const parts = [];
    for (let i = 0; i < k; i++) if (bit(p.care, i)) parts.push(`${bit(p.value, i) ? '' : '~'}{${i}}`);
    return parts.join(' & ');
  };
  const wrap = best.chosen.length > 1;
  const text = best.chosen.map((p) => (wrap && p.cost > 1 ? `(${term(p)})` : term(p))).join(' | ');
  return { text, literals: best.literals };
}
