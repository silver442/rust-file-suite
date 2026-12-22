import { useState } from "react";
import type { DriveKind, VolumeInfo } from "../api";
import { formatSize } from "../format";

const KIND_LABEL: Record<DriveKind, string> = {
  removable: "USB",
  fixed: "Disco",
  network: "Red",
  cdRom: "CD/DVD",
  ramDisk: "RAM",
  unknown: "Otro",
};

/** Solo los volúmenes locales con un disco debajo se pueden abrir como `\\.\X:`. */
export const isReadable = (v: VolumeInfo) => !v.isVirtual && (v.kind === "fixed" || v.kind === "removable");

function unreadableReason(v: VolumeInfo): string | undefined {
  if (isReadable(v)) return undefined;
  return v.isVirtual
    ? "Unidad virtual (red, Google Drive, subst…): no hay sectores que leer"
    : "Solo se pueden leer unidades locales";
}

interface Props {
  volumes: VolumeInfo[] | null;
  selected: string | null;
  loading: boolean;
  disabled: boolean;
  onSelect: (letter: string) => void;
  onRefresh: () => void;
}

export function VolumePicker({ volumes, selected, loading, disabled, onSelect, onRefresh }: Props) {
  // Las virtuales se ocultan por defecto: no se pueden leer como volumen y
  // solo confunden al elegir el origen.
  const [showVirtual, setShowVirtual] = useState(false);
  const hidden = volumes?.filter((v) => v.isVirtual).length ?? 0;
  const shown = volumes?.filter((v) => showVirtual || !v.isVirtual) ?? null;

  return (
    <section>
      <header className="mb-3 flex items-center justify-between">
        <h2 className="text-sm font-semibold tracking-wide text-slate-400 uppercase">1 · Unidad de origen</h2>
        <div className="flex items-center gap-3">
          {hidden > 0 && (
            <label className="flex cursor-pointer items-center gap-1.5 text-xs text-slate-500 hover:text-slate-300">
              <input
                type="checkbox"
                checked={showVirtual}
                onChange={(e) => setShowVirtual(e.target.checked)}
                className="accent-sky-400"
              />
              Mostrar unidades virtuales ({hidden})
            </label>
          )}
          <button
            onClick={onRefresh}
            disabled={loading || disabled}
            className="rounded-md px-2 py-1 text-sm text-sky-300 hover:bg-sky-500/10 disabled:opacity-40"
          >
            {loading ? "Buscando…" : "↻ Refrescar"}
          </button>
        </div>
      </header>

      {volumes && volumes.length === 0 && <p className="text-sm text-slate-500">No se encontraron unidades.</p>}
      {shown && shown.length === 0 && hidden > 0 && (
        <p className="text-sm text-slate-500">Solo hay unidades virtuales, que no se pueden analizar.</p>
      )}

      <div className="grid grid-cols-[repeat(auto-fill,minmax(230px,1fr))] gap-3">
        {shown?.map((v) => {
          const readable = isReadable(v);
          const active = v.letter === selected;
          const used = v.totalBytes ? (v.totalBytes - v.freeBytes) / v.totalBytes : 0;
          return (
            <button
              key={v.letter}
              onClick={() => onSelect(v.letter)}
              disabled={!readable || disabled}
              title={unreadableReason(v)}
              className={`rounded-xl border p-4 text-left transition ${
                active
                  ? "border-sky-400 bg-sky-500/10 ring-1 ring-sky-400/40"
                  : "border-slate-800 bg-slate-900 hover:border-slate-600"
              } disabled:cursor-not-allowed disabled:opacity-40`}
            >
              <div className="flex items-baseline gap-2">
                <span className="font-mono text-2xl font-semibold text-slate-100">{v.letter}</span>
                <span className="truncate text-sm text-slate-300">{v.label || "Sin etiqueta"}</span>
                <span
                  className={`ml-auto rounded px-1.5 py-0.5 text-[11px] font-medium ${
                    v.kind === "removable" ? "bg-emerald-500/15 text-emerald-300" : "bg-slate-700/60 text-slate-300"
                  }`}
                >
                  {v.isVirtual ? "Virtual" : KIND_LABEL[v.kind]}
                </span>
              </div>
              <div className="mt-1 text-xs text-slate-500">{v.fileSystem || "?"}</div>
              <div className="mt-3 h-1.5 overflow-hidden rounded-full bg-slate-800">
                <div
                  className={`h-full rounded-full ${used > 0.9 ? "bg-rose-400" : "bg-sky-400"}`}
                  style={{ width: `${(used * 100).toFixed(1)}%` }}
                />
              </div>
              <div className="mt-1.5 flex justify-between text-xs text-slate-400">
                <span>{formatSize(v.freeBytes)} libres</span>
                <span>de {formatSize(v.totalBytes)}</span>
              </div>
            </button>
          );
        })}
      </div>
    </section>
  );
}
