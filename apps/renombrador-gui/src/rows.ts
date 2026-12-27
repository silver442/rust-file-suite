// Estado de la tabla: orden, casillas y nombres escritos a mano.

import type { Folder, Item, ItemId, Meta } from "./api";

export interface Rows {
  /** Todos los archivos, en el orden en que se numeran. */
  order: ItemId[];
  checked: ReadonlySet<ItemId>;
  /** Nombres a mano, sin extensión. */
  overrides: ReadonlyMap<ItemId, string>;
}

export const NO_ROWS: Rows = { order: [], checked: new Set(), overrides: new Map() };

export function freshRows(folder: Folder, checkAll: boolean): Rows {
  const order = folder.items.map((i) => i.id);
  return { order, checked: new Set(checkAll ? order : []), overrides: new Map() };
}

/** Pasa el trabajo hecho a los ids nuevos de la misma carpeta, por nombre. Lo
 *  que no estaba va al final, marcado como al abrirla. */
export function remapRows(rows: Rows, before: Folder, after: Folder): Rows {
  const names = new Map(before.items.map((i) => [i.id, i.name]));
  const ids = new Map(after.items.map((i) => [i.name, i.id]));
  const known = new Set(names.values());
  const move = (id: ItemId) => ids.get(names.get(id) ?? "");
  const added = after.items.filter((i) => !known.has(i.name)).map((i) => i.id);
  const present = (id: ItemId | undefined): id is ItemId => id !== undefined;
  return {
    order: [...rows.order.map(move).filter(present), ...added],
    checked: new Set([...[...rows.checked].map(move).filter(present), ...added]),
    overrides: new Map(
      [...rows.overrides].flatMap(([id, stem]) => {
        const now = move(id);
        return now === undefined ? [] : [[now, stem] as const];
      }),
    ),
  };
}

export type SortKey = "name" | "date" | "size" | "orientation";
/** Las que obligan a abrir las imágenes. */
export const sortNeedsMetadata = (key: SortKey) => key === "date" || key === "orientation";

const ORIENTATIONS = { horizontal: 0, vertical: 1, square: 2 };

/** `items` viene en orden natural, que es también el que desempata. */
export function sortItems(items: Item[], key: SortKey, meta: ReadonlyMap<ItemId, Meta> | null): ItemId[] {
  const day = (i: Item) => meta?.get(i.id)?.day ?? "";
  const orientation = (i: Item) => {
    const o = meta?.get(i.id)?.orientation;
    return o ? ORIENTATIONS[o] : 3;
  };
  const compare: Record<SortKey, (a: Item, b: Item) => number> = {
    name: () => 0,
    size: (a, b) => a.size - b.size,
    orientation: (a, b) => orientation(a) - orientation(b),
    // EXIF solo da el día; dentro de él decide la hora de modificación.
    date: (a, b) => day(a).localeCompare(day(b)) || (a.modifiedMs ?? 0) - (b.modifiedMs ?? 0),
  };
  return [...items].sort(compare[key]).map((i) => i.id);
}

export function moveTo<T>(list: readonly T[], from: number, to: number): T[] {
  const next = [...list];
  next.splice(to, 0, ...next.splice(from, 1));
  return next;
}

/** `foto.a.jpg` -> `["foto.a", ".jpg"]`, como `split_name` en el motor. */
export function splitName(name: string): [string, string] {
  const dot = name.lastIndexOf(".");
  return dot > 0 ? [name.slice(0, dot), name.slice(dot)] : [name, ""];
}
