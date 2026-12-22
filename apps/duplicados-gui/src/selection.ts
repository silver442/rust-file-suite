import type { DupFile, Group } from "./api";
import { formatSize, plural } from "./format";

export interface Destination {
  /** Raíz de la unidad ("F:\\"), o `null` para la Papelera. */
  root: string | null;
  count: number;
  bytes: number;
}

/** Adónde irá la selección: primero la Papelera y luego cada cuarentena. */
export function destinations(groups: Group[], marked: ReadonlySet<number>): Destination[] {
  // Un archivo puede estar en un grupo exacto y en uno similar: cuenta una vez.
  const files = new Map<number, DupFile>(groups.flatMap((g) => g.files.map((f) => [f.id, f] as const)));
  const byRoot = new Map<string | null, Destination>();
  for (const id of marked) {
    const file = files.get(id);
    if (!file) continue;
    const root = file.quarantineRoot;
    const dest = byRoot.get(root) ?? { root, count: 0, bytes: 0 };
    byRoot.set(root, { root, count: dest.count + 1, bytes: dest.bytes + file.size });
  }
  return [...byRoot.values()].sort((a, b) => (a.root ?? "").localeCompare(b.root ?? ""));
}

export const describe = (d: Pick<Destination, "count" | "bytes">) =>
  `${plural(d.count, "archivo")} · ${formatSize(d.bytes)}`;

/** Acción del botón según los destinos: "Mover a cuarentena en F:\\"... */
export function actionLabel(dests: Destination[]): string {
  const roots = dests.flatMap((d) => d.root ?? []);
  if (roots.length === 0) return "Mover a la Papelera";
  const quarantine = `cuarentena en ${roots.join(", ")}`;
  return roots.length === dests.length ? `Mover a ${quarantine}` : `Mover a la Papelera y a ${quarantine}`;
}

/** Grupos de los que no quedaría nada al quitar `marked`. Una imagen marcada
 *  cuenta como conservada si sobrevive alguna de sus copias exactas.
 *
 *  Es la misma regla que `groups::fully_marked` en duplicados-core: aquí sirve
 *  para preguntar en el momento; el backend la vuelve a comprobar al mover. */
export function fullyMarked(groups: Group[], marked: ReadonlySet<number>): Set<number> {
  const saved = keptByCopy(groups, marked);
  return new Set(
    groups.filter((g) => g.files.every((f) => marked.has(f.id) && !saved.has(f.id))).map((g) => g.id),
  );
}

/** Archivos marcados de los que se conserva una copia exacta. */
export function keptByCopy(groups: Group[], marked: ReadonlySet<number>): Set<number> {
  const saved = new Set<number>();
  for (const g of groups) {
    if (g.kind !== "exact" || g.files.every((f) => marked.has(f.id))) continue;
    for (const f of g.files) if (marked.has(f.id)) saved.add(f.id);
  }
  return saved;
}
