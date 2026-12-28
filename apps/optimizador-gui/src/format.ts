// Formateo para la interfaz.

const UNITS = ["KiB", "MiB", "GiB", "TiB"] as const;

/** Igual que common_core::format_size: unidades binarias y dos decimales. */
export function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  let value = bytes / 1024;
  let unit = 0;
  while (value >= 1024 && unit < UNITS.length - 1) {
    value /= 1024;
    unit++;
  }
  return `${value.toFixed(2)} ${UNITS[unit]}`;
}

export function percent(done: number, total: number | null): number | null {
  if (!total) return null;
  return Math.min(100, (done * 100) / total);
}

/** Cambio de peso: `change(100, 25)` -> "−75 %"; si aumenta, "+10 %". */
export function change(before: number, after: number): string {
  if (before === 0 || before === after) return "0 %";
  const value = Math.abs(((after - before) * 100) / before);
  // Sin redondear a 0 ni a 100 lo que no lo es.
  const text = value < 0.1 ? "<0.1" : value >= 99.95 && value < 100 ? ">99.9" : value.toFixed(1);
  return `${after < before ? "−" : "+"}${text} %`;
}

/** `plural(1, "archivo")` -> "1 archivo"; `plural(2, "archivo")` -> "2 archivos". */
export const plural = (n: number, word: string) => `${n} ${word}${n === 1 ? "" : "s"}`;
