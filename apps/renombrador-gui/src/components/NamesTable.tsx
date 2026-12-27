import { type KeyboardEvent, useEffect, useImperativeHandle, useLayoutEffect, useRef, useState, type Ref } from "react";
import type { Item, ItemId, Meta, PlannedItem } from "../api";
import { formatSize } from "../format";
import { type Rows, type SortKey, moveTo, splitName } from "../rows";
import { useDrag } from "../useDrag";
import { RowPreview } from "./RowPreview";
import { chip } from "./ui";

/** Alto fijo: permite montar solo las filas que se ven, aunque haya miles. */
const ROW = 58;
const OVERSCAN = 4;
/** Franja de los bordes que desplaza la tabla al arrastrar una fila. */
const EDGE = 48;
const GRID = "grid grid-cols-[2.25rem_1.75rem_5rem_minmax(0,1fr)_minmax(0,1.15fr)_minmax(9rem,0.6fr)] items-center gap-x-3 px-3";

const SORTS: { id: SortKey; title: string }[] = [
  { id: "name", title: "Nombre natural" },
  { id: "date", title: "Fecha" },
  { id: "size", title: "Tamaño" },
  { id: "orientation", title: "Orientación" },
];

export interface Sorted {
  key: SortKey;
  desc: boolean;
}

export interface TableHandle {
  reveal: (id: ItemId) => void;
}

interface Props {
  ref: Ref<TableHandle>;
  items: ReadonlyMap<ItemId, Item>;
  rows: Rows;
  planned: ReadonlyMap<ItemId, PlannedItem>;
  meta: ReadonlyMap<ItemId, Meta> | null;
  sorted: Sorted | null;
  /** La vista previa mostrada es de antes del último cambio. */
  stale: boolean;
  disabled: boolean;
  onSort: (key: SortKey) => void;
  onOrder: (order: ItemId[]) => void;
  onCheck: (ids: ItemId[], on: boolean) => void;
  /** `null` vuelve a la regla automática. */
  onOverride: (id: ItemId, stem: string | null) => void;
}

export function NamesTable(p: Props) {
  const { order, checked, overrides } = p.rows;
  const scroller = useRef<HTMLDivElement>(null);
  const [view, setView] = useState({ top: 0, height: 600 });
  const [editing, setEditing] = useState<ItemId | null>(null);
  const before = useRef(order);

  useLayoutEffect(() => {
    const box = scroller.current;
    if (!box) return;
    const measure = () => setView({ top: box.scrollTop, height: box.clientHeight });
    const observer = new ResizeObserver(measure);
    observer.observe(box);
    return () => observer.disconnect();
  }, []);

  useImperativeHandle(p.ref, () => ({
    reveal: (id) => {
      const box = scroller.current;
      if (box) box.scrollTop = Math.max(0, order.indexOf(id) * ROW - box.clientHeight / 2 + ROW / 2);
      box?.scrollIntoView({ block: "nearest" });
    },
  }));

  const { dragging, start } = useDrag<ItemId>({
    onMove: (id, _x, y) => {
      const box = scroller.current;
      if (!box) return;
      const rect = box.getBoundingClientRect();
      if (y < rect.top + EDGE) box.scrollTop -= 10;
      else if (y > rect.bottom - EDGE) box.scrollTop += 10;
      const inside = Math.min(Math.max(y, rect.top), rect.bottom - 1) - rect.top;
      const to = Math.min(Math.floor((inside + box.scrollTop) / ROW), order.length - 1);
      const from = order.indexOf(id);
      // Se mueve ya, no al soltar: así el contador cambia mientras se arrastra.
      if (from >= 0 && to !== from) p.onOrder(moveTo(order, from, to));
    },
    onCancel: () => p.onOrder(before.current),
  });

  function nudge(e: KeyboardEvent, index: number) {
    const to = e.key === "ArrowUp" ? index - 1 : e.key === "ArrowDown" ? index + 1 : -1;
    if (to < 0 || to >= order.length) return;
    e.preventDefault();
    p.onOrder(moveTo(order, index, to));
  }

  const first = Math.max(0, Math.floor(view.top / ROW) - OVERSCAN);
  const last = Math.min(order.length, Math.ceil((view.top + view.height) / ROW) + OVERSCAN);
  const all = order.length > 0 && checked.size === order.length;

  return (
    <div>
      <div className="mb-3 flex flex-wrap items-center gap-2">
        <span className="text-xs text-slate-500">Ordenar por:</span>
        {SORTS.map((s) => {
          const active = p.sorted?.key === s.id;
          return (
            <button
              key={s.id}
              onClick={() => p.onSort(s.id)}
              disabled={p.disabled}
              aria-pressed={active}
              title={active ? "Pulsa otra vez para invertir el orden" : undefined}
              className={chip(active)}
            >
              {s.title}
              {active && (p.sorted?.desc ? " ↓" : " ↑")}
            </button>
          );
        })}
        <span className="text-xs text-slate-500">o arrastra las filas por ⠿</span>
      </div>

      <div className="overflow-hidden rounded-xl border border-slate-800 bg-slate-900" role="table" aria-rowcount={order.length}>
        <div role="row" className={`${GRID} border-b border-slate-800 py-2 pr-6 text-xs font-medium text-slate-400`}>
          <input
            type="checkbox"
            checked={all}
            ref={(box) => {
              if (box) box.indeterminate = !all && checked.size > 0;
            }}
            onChange={() => p.onCheck(order, !all)}
            disabled={p.disabled}
            aria-label="Marcar o desmarcar todos"
            className="h-4 w-4 justify-self-center accent-sky-500"
          />
          <span />
          <span>Vista previa</span>
          <span>Nombre actual</span>
          <span>Nuevo nombre</span>
          <span>Estado</span>
        </div>
        <div
          ref={scroller}
          onScroll={(e) => setView({ top: e.currentTarget.scrollTop, height: e.currentTarget.clientHeight })}
          className="h-[min(60vh,36rem)] overflow-y-scroll"
        >
          <div className="relative" style={{ height: order.length * ROW }}>
            {order.slice(first, last).map((id, offset) => {
              const index = first + offset;
              const item = p.items.get(id);
              if (!item) return null;
              const on = checked.has(id);
              return (
                <div
                  key={id}
                  role="row"
                  style={{ transform: `translateY(${index * ROW}px)`, height: ROW }}
                  className={`${GRID} absolute inset-x-0 border-b border-slate-800/60 text-sm ${
                    dragging === id ? "z-10 bg-slate-800 ring-1 ring-sky-400" : "hover:bg-slate-800/40"
                  }`}
                >
                  <input
                    type="checkbox"
                    checked={on}
                    onChange={() => p.onCheck([id], !on)}
                    disabled={p.disabled}
                    aria-label={`Renombrar ${item.name}`}
                    className="h-4 w-4 justify-self-center accent-sky-500"
                  />
                  <button
                    disabled={p.disabled}
                    onPointerDown={(e) => {
                      before.current = order;
                      start(e, id);
                    }}
                    onKeyDown={(e) => nudge(e, index)}
                    aria-label={`Mover ${item.name}: arrastra o usa las flechas`}
                    className="cursor-grab touch-none py-3 text-slate-600 hover:text-slate-300 active:cursor-grabbing disabled:opacity-40"
                  >
                    ⠿
                  </button>
                  <RowPreview item={item} suspended={p.disabled} />
                  <div className="min-w-0">
                    <div className="truncate text-slate-300" title={item.name}>
                      {item.name}
                    </div>
                    <div className="truncate text-xs text-slate-500">
                      {formatSize(item.size)}
                      {describeMeta(p.meta?.get(id))}
                    </div>
                  </div>
                  <NewName
                    item={item}
                    planned={on ? p.planned.get(id) : undefined}
                    override={overrides.get(id)}
                    stale={p.stale}
                    disabled={p.disabled}
                    editing={editing === id}
                    onEdit={(open) => setEditing(open ? id : null)}
                    onOverride={(stem) => p.onOverride(id, stem)}
                  />
                  <StatusBadge planned={on ? p.planned.get(id) : undefined} on={on} manual={overrides.has(id)} />
                </div>
              );
            })}
          </div>
          {order.length === 0 && <p className="p-10 text-center text-sm text-slate-500">La carpeta no tiene archivos para renombrar.</p>}
        </div>
      </div>
    </div>
  );
}

const ORIENTATION = { horizontal: "horizontal", vertical: "vertical", square: "cuadrada" };

function describeMeta(meta: Meta | undefined) {
  if (!meta) return "";
  const size = meta.dimensions && ` · ${meta.dimensions[0]}×${meta.dimensions[1]}`;
  const orientation = meta.orientation && ` ${ORIENTATION[meta.orientation]}`;
  return `${size ?? ""}${orientation ?? ""}${meta.day ? ` · ${meta.day}` : ""}`;
}

function NewName(p: {
  item: Item;
  planned: PlannedItem | undefined;
  override: string | undefined;
  stale: boolean;
  disabled: boolean;
  editing: boolean;
  onEdit: (open: boolean) => void;
  onOverride: (stem: string | null) => void;
}) {
  const name = p.planned?.to ?? p.item.name;
  const [stem, ext] = splitName(name);
  const current = p.override ?? stem;

  if (p.editing && !p.disabled) {
    return (
      <NameEditor
        initial={current}
        ext={ext}
        onCancel={() => p.onEdit(false)}
        onCommit={(text) => {
          p.onEdit(false);
          // Vacío es «automático»; sin cambios, no hay nada que fijar.
          if (text === "") p.onOverride(null);
          else if (text !== current) p.onOverride(text);
        }}
      />
    );
  }
  return (
    <div className="flex min-w-0 items-center gap-1">
      <button
        onClick={() => p.onEdit(true)}
        disabled={p.disabled}
        title={`${name}\nPulsa para escribir otro nombre`}
        className={`min-w-0 truncate rounded px-1.5 py-1 text-left hover:bg-slate-800 hover:ring-1 hover:ring-slate-600 ${
          p.planned ? "font-medium text-slate-100" : "text-slate-600"
        } ${p.stale ? "opacity-60" : ""}`}
      >
        {p.planned ? name : "—"}
      </button>
      {p.override !== undefined && (
        <button
          onClick={() => p.onOverride(null)}
          disabled={p.disabled}
          title="Volver al nombre automático"
          aria-label={`Volver al nombre automático de ${p.item.name}`}
          className="shrink-0 rounded px-1.5 py-1 text-slate-400 hover:bg-slate-800 hover:text-sky-300"
        >
          ↺
        </button>
      )}
    </div>
  );
}

/** Enter o salir del campo guarda; Escape descarta. */
function NameEditor(p: { initial: string; ext: string; onCommit: (text: string) => void; onCancel: () => void }) {
  const [text, setText] = useState(p.initial);
  const input = useRef<HTMLInputElement>(null);
  const finished = useRef(false);
  useEffect(() => input.current?.select(), []);

  function finish(commit: boolean) {
    if (finished.current) return; // al cerrarse también pierde el foco
    finished.current = true;
    if (commit) p.onCommit(text.trim());
    else p.onCancel();
  }

  return (
    <div className="flex min-w-0 items-center gap-1">
      <input
        ref={input}
        autoFocus
        value={text}
        spellCheck={false}
        aria-label="Nuevo nombre, sin extensión"
        onChange={(e) => setText(e.target.value)}
        onBlur={() => finish(true)}
        onKeyDown={(e) => {
          if (e.key === "Enter") finish(true);
          else if (e.key === "Escape") finish(false);
        }}
        className="min-w-0 flex-1 rounded-md border border-sky-400 bg-slate-950 px-1.5 py-1 text-slate-100 outline-none"
      />
      <span className="shrink-0 text-slate-500">{p.ext}</span>
    </div>
  );
}

function StatusBadge({ planned, on, manual }: { planned: PlannedItem | undefined; on: boolean; manual: boolean }) {
  const show = (tone: string, title: string, detail?: string) => (
    <div className="min-w-0 text-xs" title={detail}>
      <span className={`font-medium ${tone}`}>{title}</span>
      {detail && <div className="truncate text-slate-500">{detail}</div>}
    </div>
  );
  if (!on) return show("text-slate-600", "Sin marcar");
  if (!planned) return show("text-slate-600", "…");
  const { status, warning } = planned;
  switch (status.kind) {
    case "conflict":
      return show("text-rose-400", "● Conflicto", `${status.selected ? "Repetido con" : "Ya existe"} «${status.with}»`);
    case "invalid":
      return show("text-orange-400", "● No válido", status.reason);
    case "unchanged":
      return show("text-slate-500", "Sin cambios");
    case "ready":
      if (warning) return show("text-amber-300", manual ? "Editado, con aviso" : "Listo, con aviso", warning);
      return manual ? show("text-violet-300", "Editado a mano") : show("text-emerald-400", "Listo");
  }
}
