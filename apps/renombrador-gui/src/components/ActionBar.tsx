import type { ReactNode } from "react";
import { percent, plural } from "../format";
import type { OperationKind } from "./Banners";
import { CONTAINER } from "./Brand";
import { PRIMARY } from "./ui";

export interface Operation {
  kind: OperationKind;
  /** Archivos del lote; `null` si no se sabe cuántos faltan por mover. */
  files: number | null;
}

export interface Progress {
  /** Pasos hechos y totales: los que evitan un choque cuentan dos. */
  done: number;
  total: number | null;
  /** Archivos terminados. */
  items: number;
}

const TITLES: Record<OperationKind, string> = {
  apply: "Renombrando…",
  undo: "Devolviendo los nombres anteriores…",
  resume: "Terminando el lote…",
};

export function ProgressBar(p: { operation: Operation; progress: Progress; cancelling: boolean; onCancel: () => void }) {
  const { items } = p.progress;
  const pct = percent(p.progress.done, p.progress.total) ?? 0;
  return (
    <div className="flex items-center gap-5">
      <div className="flex-1">
        <div className="flex items-baseline justify-between text-sm">
          <span className="font-medium text-slate-200">{p.cancelling ? "Cancelando y revirtiendo…" : TITLES[p.operation.kind]}</span>
          <span className="text-slate-400">
            {p.operation.files === null ? plural(items, "archivo") : `${items} de ${plural(p.operation.files, "archivo")}`}
          </span>
        </div>
        <div
          role="progressbar"
          aria-valuenow={Math.round(pct)}
          aria-valuemin={0}
          aria-valuemax={100}
          className="mt-2 h-2.5 overflow-hidden rounded-full bg-slate-800"
        >
          <div className="h-full rounded-full bg-sky-400 transition-[width] duration-150" style={{ width: `${pct}%` }} />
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

export interface Counts {
  total: number;
  checked: number;
  moves: number;
  conflicts: number;
  invalid: number;
}

/** Barra fija al pie: lo que va a pasar y el botón que lo hace. */
export function ActionBar(p: {
  /** Error o resultado de la última operación. */
  messages: ReactNode;
  counts: Counts;
  /** La vista previa corresponde a lo que se ve. */
  fresh: boolean;
  operation: Operation | null;
  progress: Progress;
  cancelling: boolean;
  onCancel: () => void;
  onApply: () => void;
  onReveal: () => void;
}) {
  const { counts: c } = p;
  const problems = c.conflicts + c.invalid;
  const parts = [c.conflicts > 0 && plural(c.conflicts, "conflicto"), c.invalid > 0 && `${c.invalid} no válido${c.invalid === 1 ? "" : "s"}`];
  return (
    <div className="sticky bottom-0 z-20 border-t border-slate-800 bg-slate-950/95 backdrop-blur">
      <div className={`${CONTAINER} py-3`}>
        {p.messages}
        {p.operation ? (
          <ProgressBar operation={p.operation} progress={p.progress} cancelling={p.cancelling} onCancel={p.onCancel} />
        ) : (
          <div className="flex flex-wrap items-center gap-x-5 gap-y-2">
            <span className="text-sm text-slate-400">
              {c.checked} de {plural(c.total, "archivo")} {c.checked === 1 ? "marcado" : "marcados"}
            </span>
            {problems > 0 && (
              <button onClick={p.onReveal} className="text-sm font-medium text-rose-300 underline-offset-4 hover:underline">
                {parts.filter(Boolean).join(" y ")}: ver el primero
              </button>
            )}
            <button onClick={p.onApply} disabled={!p.fresh || problems > 0 || c.moves === 0} className={`${PRIMARY} ml-auto`}>
              {c.moves > 0 ? `Aplicar renombrado (${plural(c.moves, "archivo")})` : "Aplicar renombrado"}
            </button>
          </div>
        )}
      </div>
    </div>
  );
}
