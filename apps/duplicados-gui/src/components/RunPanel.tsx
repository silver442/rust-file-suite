import type { PathError, Phase, RemovalSummary, ScanSummary } from "../api";
import { formatSize, percent, plural } from "../format";

export interface Progress {
  phase: Phase;
  done: number;
  total: number | null;
  items: number;
}

const PHASES: { id: Phase; title: string }[] = [
  { id: "walk", title: "Buscando archivos" },
  { id: "partial", title: "Comparando inicio y final" },
  { id: "full", title: "Verificando contenido completo" },
  { id: "images", title: "Comparando imágenes" },
];

export function ProgressCard({
  progress,
  similar,
  cancelling,
  onCancel,
}: {
  progress: Progress;
  similar: boolean;
  cancelling: boolean;
  onCancel: () => void;
}) {
  const pct = percent(progress.done, progress.total);
  const step = PHASES.findIndex((p) => p.id === progress.phase);
  return (
    <div className="rounded-xl border border-slate-800 bg-slate-900 p-5">
      <div className="flex items-baseline justify-between">
        <span className="text-sm font-medium text-slate-200">
          {cancelling ? "Cancelando…" : `${PHASES[step]?.title}…`}
          <span className="ml-2 text-xs font-normal text-slate-500">
            Fase {step + 1} de {similar ? 4 : 3}
          </span>
        </span>
        <span className="font-mono text-2xl font-semibold text-sky-300">{pct === null ? "—" : `${pct.toFixed(1)}%`}</span>
      </div>
      <div className="mt-3 h-2.5 overflow-hidden rounded-full bg-slate-800">
        <div
          className={`h-full rounded-full bg-sky-400 transition-[width] duration-150 ${pct === null ? "w-1/3 animate-pulse" : ""}`}
          style={pct === null ? undefined : { width: `${pct}%` }}
        />
      </div>
      <div className="mt-3 flex flex-wrap items-center gap-x-6 gap-y-2 text-sm text-slate-400">
        <span>
          {formatSize(progress.done)}
          {progress.total !== null && ` de ${formatSize(progress.total)}`}
        </span>
        <span>
          Archivos: <b className="text-slate-100">{progress.items}</b>
        </span>
        <button
          onClick={onCancel}
          disabled={cancelling}
          className="ml-auto rounded-md border border-rose-400/40 px-3 py-1.5 text-rose-300 hover:bg-rose-500/10 disabled:opacity-50"
        >
          Cancelar
        </button>
      </div>
    </div>
  );
}

/** Detalles del análisis: qué se leyó y qué se dejó fuera. */
export function ScanNotes({ summary: s }: { summary: ScanSummary }) {
  const notes = [
    `${plural(s.files, "archivo")} (${formatSize(s.bytes)})`,
    s.hardLinks > 0 && `${plural(s.hardLinks, "hard link")} sin contar (no ocupan espacio)`,
    s.linksSkipped > 0 && `${plural(s.linksSkipped, "enlace")} sin seguir`,
    s.cloudSkipped > 0 && `${plural(s.cloudSkipped, "archivo")} solo en la nube, sin analizar`,
    s.quarantinesSkipped > 0 && `${plural(s.quarantinesSkipped, "cuarentena")} sin analizar`,
  ].filter(Boolean);
  return <div className="text-xs text-slate-500">Analizados: {notes.join(" · ")}</div>;
}

/** Qué se movió y adónde; las cuarentenas se pueden abrir en el Explorador. */
export function RemovalCard({
  summary: s,
  onOpen,
  onClose,
}: {
  summary: RemovalSummary;
  onOpen: (index: number) => void;
  onClose: () => void;
}) {
  const nothing = s.trashed === 0 && s.quarantines.length === 0;
  return (
    <div
      className={`flex items-start gap-3 rounded-lg border px-4 py-3 text-sm ${
        nothing
          ? "border-amber-500/30 bg-amber-500/10 text-amber-200"
          : "border-emerald-500/30 bg-emerald-500/10 text-emerald-200"
      }`}
    >
      <div className="min-w-0 flex-1 space-y-3">
        {nothing && <p>No se movió ningún archivo.</p>}
        {s.trashed > 0 && (
          <p>
            <b>
              {plural(s.trashed, "archivo")} en la Papelera · {s.trashedText}
            </b>{" "}
            El disco recupera ese espacio cuando vacíes la Papelera; hasta entonces puedes restaurarlos.
          </p>
        )}
        {s.quarantines.map((q, i) => (
          <div key={q.folder} className="flex flex-wrap items-center gap-x-4 gap-y-2">
            <div className="min-w-0 flex-1">
              <b>
                {plural(q.moved, "archivo")} en cuarentena en {q.root} · {q.movedText}
              </b>{" "}
              La unidad recupera ese espacio cuando elimines la carpeta.
              <div className="mt-1 font-mono text-xs break-all text-emerald-300/80">{q.folder}</div>
            </div>
            <button
              onClick={() => onOpen(i)}
              className="rounded-md border border-current/30 px-3 py-1.5 font-medium hover:bg-white/5"
            >
              Abrir cuarentena
            </button>
          </div>
        ))}
      </div>
      <button onClick={onClose} className="hover:text-slate-100" aria-label="Cerrar">
        ✕
      </button>
    </div>
  );
}

export function ErrorList({ title, errors, total }: { title: string; errors: PathError[]; total: number }) {
  if (total === 0) return null;
  return (
    <details className="rounded-lg border border-amber-500/30 bg-amber-500/10 px-4 py-2 text-sm text-amber-200">
      <summary className="cursor-pointer">
        {title}: {total}
      </summary>
      <ul className="mt-2 max-h-40 space-y-1 overflow-auto text-xs">
        {errors.map((e, i) => (
          <li key={i} className="break-all">
            <span className="font-mono">{e.path}</span> — {e.message}
          </li>
        ))}
        {total > errors.length && <li>… y {total - errors.length} más</li>}
      </ul>
    </details>
  );
}
