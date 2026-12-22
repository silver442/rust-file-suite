// Formateo para la interfaz. Unidades binarias, igual que common_core::format_size.

const UNITS = ["KiB", "MiB", "GiB", "TiB"] as const;

export function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  let value = bytes / 1024;
  let unit = 0;
  while (value >= 1024 && unit < UNITS.length - 1) {
    value /= 1024;
    unit++;
  }
  return `${value.toFixed(value >= 100 ? 0 : value >= 10 ? 1 : 2)} ${UNITS[unit]}`;
}

export function percent(done: number, total: number | null): number | null {
  if (!total) return null;
  return Math.min(100, (done * 100) / total);
}

/** "D:\\Recuperados" -> "D:"; null si no es una ruta con letra de unidad. */
export function driveOf(path: string): string | null {
  const m = /^(?:\\\\\?\\)?([a-zA-Z]):/.exec(path);
  return m ? `${m[1]!.toUpperCase()}:` : null;
}
