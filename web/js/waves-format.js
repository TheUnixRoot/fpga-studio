// Valores del analizador: búsqueda por muestra y formato.

export const FORMATS = { hex: 'Hex', bin: 'Bin', dec: 'Dec', sdec: 'Dec ±' };

/** Posición del último cambio en la muestra `sample` o antes. */
export function changeAt(changes, sample) {
  let [lo, hi] = [0, changes.length - 1];
  while (lo < hi) {
    const mid = (lo + hi + 1) >> 1;
    if (changes[mid][0] <= sample) lo = mid;
    else hi = mid - 1;
  }
  return lo;
}

export function format(hex, width, kind) {
  if (width === 1) return hex;
  if (kind === 'hex') return hex.toUpperCase();
  const value = BigInt(`0x${hex}`);
  if (kind === 'bin') return value.toString(2).padStart(width, '0');
  return String(kind === 'sdec' ? BigInt.asIntN(width, value) : value);
}

/** Paso «redondo» (1, 2, 5, 10…) que separa las marcas al menos `min` píxeles. */
export function niceStep(pxPerCycle, min) {
  for (let base = 1; ; base *= 10) {
    for (const m of [1, 2, 5]) if (base * m * pxPerCycle >= min) return base * m;
  }
}
