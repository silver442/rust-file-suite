import type { RecoverySummary } from "../api";
import { formatSize, percent } from "../format";
import { PreviewGallery } from "./PreviewGallery";

export interface Progress {
  done: number;
  total: number | null;
  items: number;
}

export function ProgressCard({
  progress,
  cancelling,
  onCancel,
}: {
  progress: Progress;
  cancelling: boolean;
  onCancel: () => void;
}) {
  const pct = percent(progress.done, progress.total);
  return (
    <div className="rounded-xl border border-slate-800 bg-slate-900 p-5">
      <div className="flex items-baseline justify-between">
        <span className="text-sm font-medium text-slate-200">{cancelling ? "Cancelando…" : "Recuperando…"}</span>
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
          Encontrados: <b className="text-slate-100">{progress.items}</b>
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

export function SummaryCard({
  summary,
  onOpenFolder,
  onClose,
}: {
  summary: RecoverySummary;
  onOpenFolder: () => void;
  onClose: () => void;
}) {
  const s = summary;
  const verb = s.dryRun ? "Se recuperarían" : "Recuperados";
  const stats: [string, number][] = [
    ["Duplicados", s.duplicates],
    ...(s.mode === "ntfs"
      ? []
      : ([
          ["Descartados", s.discarded],
          ["Headers rechazados", s.rejected],
          ["Bajo el mínimo", s.tooSmall],
        ] as [string, number][])),
  ];
  return (
    <div className="rounded-xl border border-slate-800 bg-slate-900 p-5">
      <div className="flex flex-wrap items-start gap-4">
        <div>
          <div className="text-sm text-slate-400">
            {s.cancelled ? "Cancelado · resultado parcial" : s.dryRun ? "Simulacro terminado" : "Recuperación terminada"}
          </div>
          <div className="mt-1 text-2xl font-semibold text-slate-100">
            {verb}: {s.items.length} <span className="text-base font-normal text-slate-400">({formatSize(s.recoveredBytes)})</span>
          </div>
          <div className="mt-1 text-xs text-slate-500">
            {formatSize(s.bytesProcessed)} procesados ·{" "}
            {stats.map(([k, v]) => `${k}: ${v}`).join(" · ")}
          </div>
        </div>
        <div className="ml-auto flex gap-2">
          {!s.dryRun && s.items.length > 0 && (
            <button onClick={onOpenFolder} className="rounded-md bg-sky-500 px-3 py-1.5 text-sm font-medium text-slate-950 hover:bg-sky-400">
              Abrir carpeta en el Explorador
            </button>
          )}
          <button onClick={onClose} className="rounded-md border border-slate-700 px-3 py-1.5 text-sm hover:border-slate-500">
            Cerrar
          </button>
        </div>
      </div>

      {s.items.length > 0 && (
        <div className="mt-4 max-h-64 overflow-auto rounded-lg border border-slate-800">
          <table className="w-full text-sm">
            <thead className="sticky top-0 bg-slate-900 text-left text-xs text-slate-500">
              <tr>
                <th className="px-3 py-2 font-medium">Tipo</th>
                <th className="px-3 py-2 text-right font-medium">Tamaño</th>
                <th className="px-3 py-2 font-medium">{s.mode === "ntfs" ? "Ruta original" : "Posición"}</th>
                <th className="px-3 py-2 font-medium">Archivo</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-slate-800/70">
              {s.items.map((it) => (
                <tr key={it.path}>
                  <td className="px-3 py-1.5 text-slate-300">{it.kind}</td>
                  <td className="px-3 py-1.5 text-right font-mono text-slate-400">{formatSize(it.size)}</td>
                  <td className="max-w-72 truncate px-3 py-1.5 text-slate-400" title={it.detail}>{it.detail}</td>
                  <td className="max-w-72 truncate px-3 py-1.5 font-mono text-xs text-slate-500" title={it.path}>
                    {it.path.split(/[\\/]/).pop()}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}

      <PreviewGallery paths={s.previews} total={s.previewTotal} />
    </div>
  );
}
