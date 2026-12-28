import { formatSize, percent, plural } from "../format";

export interface Operation {
  kind: "add" | "run";
  /** Archivos del lote; `null` al añadir, que aún no se sabe. */
  files: number | null;
}

export interface Progress {
  /** Bytes de los originales ya procesados y totales. */
  done: number;
  total: number | null;
  items: number;
}

export function ProgressBar(p: { operation: Operation; progress: Progress; cancelling: boolean; onCancel: () => void }) {
  const { done, total, items } = p.progress;
  const pct = percent(done, total);
  const adding = p.operation.kind === "add";
  const title = p.cancelling ? "Cancelando…" : !adding ? "Optimizando…" : total === null ? "Buscando archivos…" : "Leyendo metadatos…";
  return (
    <div className="flex items-center gap-5">
      <div className="flex-1">
        <div className="flex items-baseline justify-between text-sm">
          <span className="font-medium text-slate-200">{title}</span>
          <span className="text-slate-400">
            {total !== null &&
              `${p.operation.files === null ? plural(items, "archivo") : `${items} de ${plural(p.operation.files, "archivo")}`} · ${formatSize(done)} de ${formatSize(total)}`}
          </span>
        </div>
        <div
          role="progressbar"
          aria-valuenow={Math.round(pct ?? 0)}
          aria-valuemin={0}
          aria-valuemax={100}
          className="mt-1 h-1.5 overflow-hidden rounded-full bg-slate-800"
        >
          <div className="h-full rounded-full bg-sky-400 transition-[width] duration-150" style={{ width: `${pct ?? 0}%` }} />
        </div>
      </div>
      <button
        onClick={p.onCancel}
        disabled={p.cancelling}
        className="rounded-md border border-rose-400/40 px-3 py-1.5 text-sm text-rose-300 hover:bg-rose-500/10 disabled:opacity-50"
      >
        Cancelar
      </button>
    </div>
  );
}
