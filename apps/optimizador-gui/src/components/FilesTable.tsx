import { type KeyboardEvent, useEffect, useLayoutEffect, useRef, useState } from "react";
import type { Item, ItemId, Result } from "../api";
import { change, formatSize } from "../format";
import { KIND, KIND_TONE, STATUS, badges, dimensions } from "../labels";

/** Alto fijo: permite montar solo las filas que se ven, aunque haya miles. */
const ROW = 56;
const OVERSCAN = 4;
/** Con los paneles apilados; en dos columnas la tabla llena la suya. */
const MAX_HEIGHT = 400;
/** Caben en dos líneas. */
const MAX_BADGES = 4;
const GRID = "grid grid-cols-[2.75rem_minmax(0,1fr)_7.5rem_minmax(0,10.5rem)_1.5rem] items-center gap-x-2.5 px-3 @max-xl:grid-cols-[2.75rem_minmax(0,1fr)_7.5rem_minmax(0,6rem)_1.5rem]";

interface Props {
  items: Item[];
  results: ReadonlyMap<ItemId, Result>;
  selected: ItemId | null;
  disabled: boolean;
  onSelect: (id: ItemId) => void;
  onRemove: (id: ItemId) => void;
}

export function FilesTable(p: Props) {
  const scroller = useRef<HTMLDivElement>(null);
  const [view, setView] = useState({ top: 0, height: MAX_HEIGHT });

  useLayoutEffect(() => {
    const box = scroller.current;
    if (!box) return;
    const observer = new ResizeObserver(() => setView({ top: box.scrollTop, height: box.clientHeight }));
    observer.observe(box);
    return () => observer.disconnect();
  }, []);

  // Lo recién añadido va al final de la lista: se lleva a la vista.
  const index = p.items.findIndex((i) => i.id === p.selected);
  useEffect(() => {
    const box = scroller.current;
    if (!box || index < 0) return;
    const top = index * ROW;
    if (top < box.scrollTop) box.scrollTop = top;
    else if (top + ROW > box.scrollTop + box.clientHeight) box.scrollTop = top + ROW - box.clientHeight;
  }, [index]);

  function onKeyDown(e: KeyboardEvent) {
    const step = e.key === "ArrowDown" ? 1 : e.key === "ArrowUp" ? -1 : 0;
    const next = p.items[index + step];
    if (!step || index < 0 || !next) return;
    e.preventDefault();
    p.onSelect(next.id);
    scroller.current?.focus({ preventScroll: true });
  }

  const first = Math.max(0, Math.floor(view.top / ROW) - OVERSCAN);
  const last = Math.min(p.items.length, Math.ceil((view.top + view.height) / ROW) + OVERSCAN);

  return (
    <div className="@container flex min-h-0 flex-col overflow-hidden rounded-xl border border-slate-800 bg-slate-900" role="table" aria-rowcount={p.items.length}>
      <div role="row" className={`${GRID} shrink-0 border-b border-slate-800 py-1.5 pr-6 text-xs font-medium text-slate-400`}>
        <span>Tipo</span>
        <span>Nombre</span>
        <span>Peso</span>
        <span>Alertas</span>
        <span />
      </div>
      <div
        ref={scroller}
        tabIndex={-1}
        onKeyDown={onKeyDown}
        onScroll={(e) => setView({ top: e.currentTarget.scrollTop, height: e.currentTarget.clientHeight })}
        style={{ height: p.items.length * ROW }}
        className="max-h-[400px] min-h-0 overflow-y-scroll outline-none [scrollbar-width:thin] wide:max-h-none"
      >
        <div className="relative" style={{ height: p.items.length * ROW }}>
          {p.items.slice(first, last).map((item, offset) => (
            <Row
              key={item.id}
              item={item}
              top={(first + offset) * ROW}
              result={p.results.get(item.id)}
              selected={p.selected === item.id}
              disabled={p.disabled}
              onSelect={() => p.onSelect(item.id)}
              onRemove={() => p.onRemove(item.id)}
            />
          ))}
        </div>
      </div>
    </div>
  );
}

function Row(p: {
  item: Item;
  top: number;
  result: Result | undefined;
  selected: boolean;
  disabled: boolean;
  onSelect: () => void;
  onRemove: () => void;
}) {
  const { item } = p;
  const all = badges(item);
  const shown = all.length > MAX_BADGES ? all.slice(0, MAX_BADGES - 1) : all;
  const rest = all.slice(shown.length);
  return (
    <div
      role="row"
      aria-selected={p.selected}
      onClick={p.onSelect}
      style={{ transform: `translateY(${p.top}px)`, height: ROW }}
      className={`${GRID} absolute inset-x-0 cursor-pointer border-b border-slate-800/60 text-sm ${
        p.selected ? "bg-sky-500/10 ring-1 ring-sky-400/60 ring-inset" : "hover:bg-slate-800/40"
      }`}
    >
      <span className={`justify-self-start rounded px-1.5 py-0.5 text-[11px] font-semibold ${KIND_TONE[item.kind]}`}>{KIND[item.kind]}</span>
      <div className="min-w-0">
        {/* El clic lo recoge la fila; el botón da el acceso con teclado. */}
        <button className="block max-w-full truncate text-left text-slate-200 focus-visible:outline-2 focus-visible:outline-sky-400" title={item.name}>
          {item.name}
        </button>
        <div className="truncate text-xs text-slate-500" title={item.folder}>
          {dimensions(item)} · {item.folder.split("\\").filter(Boolean).pop()}
        </div>
      </div>
      <Weight item={item} result={p.result} />
      <div className="flex max-h-12 flex-wrap gap-1 overflow-hidden">
        {shown.map((b) => (
          <span key={b.text} title={b.help} className={`rounded border px-1.5 text-[11px] leading-[18px] whitespace-nowrap ${b.tone}`}>
            {b.text}
          </span>
        ))}
        {rest.length > 0 && (
          <span title={rest.map((b) => b.text).join(", ")} className="rounded px-1 text-[11px] leading-5 text-slate-500">
            +{rest.length}
          </span>
        )}
      </div>
      <button
        onClick={(e) => {
          e.stopPropagation();
          p.onRemove();
        }}
        disabled={p.disabled}
        aria-label={`Quitar ${item.name} de la lista`}
        title="Quitar de la lista (no borra el archivo)"
        className="rounded py-1 text-slate-500 hover:bg-slate-800 hover:text-slate-100 disabled:opacity-40"
      >
        ×
      </button>
    </div>
  );
}

function Weight({ item, result }: { item: Item; result: Result | undefined }) {
  if (result?.status === "optimizado") {
    const smaller = result.finalSize < result.originalSize;
    return (
      <div className="min-w-0 text-xs" title={result.output ? `Guardado como ${result.output}` : undefined}>
        <div className="truncate text-slate-500">{formatSize(result.originalSize)} →</div>
        <div className={`truncate font-medium ${smaller ? "text-emerald-400" : "text-slate-300"}`}>
          {formatSize(result.finalSize)} ({change(result.originalSize, result.finalSize)})
        </div>
      </div>
    );
  }
  const tone = result?.status === "error" ? "text-rose-400" : result?.status === "yaOptimizado" ? "text-slate-500" : "text-amber-300";
  return (
    <div className="min-w-0">
      <div className="text-slate-300">{formatSize(item.size)}</div>
      {result && (
        <div className={`truncate text-xs ${tone}`} title={result.error ?? undefined}>
          {STATUS[result.status]}
        </div>
      )}
    </div>
  );
}
