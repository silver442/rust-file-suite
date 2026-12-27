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

const DATE = new Intl.DateTimeFormat("es", { dateStyle: "medium", timeStyle: "short" });

export const formatDate = (ms: number | null) => (ms === null ? "—" : DATE.format(ms));

/** `84` -> "01:24"; `3723` -> "1:02:03". `null` si no se conoce. */
export function formatDuration(seconds: number): string | null {
  if (!Number.isFinite(seconds)) return null;
  const total = Math.round(seconds);
  const two = (n: number) => String(n).padStart(2, "0");
  const [h, m, s] = [Math.floor(total / 3600), Math.floor(total / 60) % 60, total % 60];
  return h > 0 ? `${h}:${two(m)}:${two(s)}` : `${two(m)}:${two(s)}`;
}

/** `plural(1, "archivo")` -> "1 archivo"; `plural(2, "archivo")` -> "2 archivos". */
export const plural = (n: number, word: string) => `${n} ${word}${n === 1 ? "" : "s"}`;

export const fileName = (path: string) => path.split(/[\\/]/).pop() ?? path;
