import { useEffect, useState } from "react";
import { convertFileSrc } from "@tauri-apps/api/core";
import { type DupFile, type Group, authorizePreviews } from "../api";
import { fileName, formatDate, formatDuration, formatSize } from "../format";
import { type MediaInfo, MediaPlayer } from "./MediaPlayer";

interface Props {
  group: Group;
  marked: ReadonlySet<number>;
  /** Marcados de los que se conserva una copia exacta en otro grupo. */
  saved: ReadonlySet<number>;
  /** El usuario confirmó que este grupo se quede sin archivos. */
  emptied: boolean;
  /** Se están moviendo archivos: además, se cierran los reproductores. */
  disabled: boolean;
  onToggle: (id: number) => void;
}

/** Los archivos de un grupo, lado a lado. */
export function GroupPreview({ group, marked, saved, emptied, disabled, onToggle }: Props) {
  const [allowed, setAllowed] = useState<ReadonlySet<number>>(new Set());
  const [broken, setBroken] = useState<ReadonlySet<number>>(new Set());
  const [media, setMedia] = useState<ReadonlyMap<number, MediaInfo>>(new Map());
  const onInfo = (id: number, info: MediaInfo) => setMedia((prev) => new Map(prev).set(id, info));
  const key = group.files.map((f) => f.id).join();

  // El scope de `asset:` arranca vacío: el backend autoriza, una por una, las
  // imágenes de este grupo antes de que la ventana las pida.
  useEffect(() => {
    let stale = false;
    setAllowed(new Set());
    setBroken(new Set());
    authorizePreviews(group.id)
      .then((ids) => !stale && setAllowed(new Set(ids)))
      .catch(() => {}); // sin vista previa, la ficha sigue siendo útil
    return () => {
      stale = true;
    };
  }, [group.id, key]);

  return (
    <div className="min-w-0 rounded-xl border border-slate-800 bg-slate-900 p-4">
      <div className="mb-3 flex flex-wrap items-baseline gap-x-3 gap-y-1">
        <span className="text-sm font-medium text-slate-200">
          {group.kind === "exact" ? "Contenido idéntico" : "Imágenes similares"}
        </span>
        <span className="text-xs text-slate-500">
          {group.kind === "exact"
            ? `BLAKE3 ${group.hash?.slice(0, 16)}…`
            : "La similitud se mide contra la imagen de mayor resolución."}
        </span>
      </div>
      {emptied && (
        <p className="mb-3 rounded-md border border-rose-500/30 bg-rose-500/10 px-3 py-2 text-xs text-rose-200">
          Confirmaste quitar todos los archivos de este grupo: no quedará ninguna copia.
        </p>
      )}
      <div className="grid max-h-[30rem] grid-cols-[repeat(auto-fill,minmax(220px,1fr))] gap-3 overflow-auto">
        {group.files.map((f) => {
          const isMarked = marked.has(f.id);
          return (
            <article
              key={f.id}
              className={`overflow-hidden rounded-lg border bg-slate-950 transition ${
                isMarked ? "border-rose-400/60" : "border-slate-800"
              }`}
            >
              <div className="flex h-44 items-center justify-center bg-slate-900/60">
                {(f.kind === "mp4" || f.kind === "mp3") && !disabled ? (
                  <MediaPlayer file={f} onInfo={onInfo} className={isMarked ? "opacity-40" : ""} />
                ) : allowed.has(f.id) && !broken.has(f.id) ? (
                  <img
                    src={convertFileSrc(f.path)}
                    alt={fileName(f.path)}
                    loading="lazy"
                    decoding="async"
                    onError={() => setBroken((prev) => new Set(prev).add(f.id))}
                    className={`h-full w-full object-contain ${isMarked ? "opacity-40" : ""}`}
                  />
                ) : (
                  <span className="text-center text-xs text-slate-500">
                    <span className="block text-2xl font-semibold text-slate-600">{f.kind.toUpperCase()}</span>
                    {broken.has(f.id) && "Sin vista previa"}
                  </span>
                )}
              </div>
              <label
                className={`flex cursor-pointer items-center gap-2 border-y border-slate-800 px-3 py-2 text-sm ${
                  isMarked ? "text-rose-300" : "text-emerald-300"
                }`}
              >
                <input
                  type="checkbox"
                  checked={isMarked}
                  disabled={disabled}
                  onChange={() => onToggle(f.id)}
                  aria-label={`Quitar ${f.path}`}
                  className="h-4 w-4 accent-rose-500"
                />
                {!isMarked ? "Se conserva" : f.quarantineRoot ? `A cuarentena en ${f.quarantineRoot}` : "A la Papelera"}
              </label>
              <Details file={f} media={media.get(f.id)} />
              {group.kind === "similar" && saved.has(f.id) && (
                <p className="px-3 pb-3 text-xs text-slate-500">Se conserva una copia exacta en otro lugar.</p>
              )}
            </article>
          );
        })}
      </div>
    </div>
  );
}

function Details({ file: f, media }: { file: DupFile; media?: MediaInfo }) {
  const [width, height] = [f.width ?? media?.width, f.height ?? media?.height];
  const duration = media ? formatDuration(media.duration) : null;
  const rows: [string, string][] = [
    ["Formato", f.kind.toUpperCase()],
    ...(width && height ? ([["Resolución", `${width} × ${height}`]] as [string, string][]) : []),
    ...(duration ? ([["Duración", duration]] as [string, string][]) : []),
    ["Peso", formatSize(f.size)],
    ["Modificado", formatDate(f.modifiedMs)],
    ["Creado", formatDate(f.createdMs)],
    ...(f.distance !== null
      ? ([["Similitud", f.distance === 0 ? "100 %" : `${Math.round(100 - (f.distance * 100) / 64)} %`]] as [string, string][])
      : []),
  ];
  return (
    <dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 p-3 text-xs">
      {rows.map(([k, v]) => (
        <div key={k} className="contents">
          <dt className="text-slate-500">{k}</dt>
          <dd className="text-right text-slate-300">{v}</dd>
        </div>
      ))}
      <dt className="col-span-2 mt-1 text-slate-500">Ruta</dt>
      <dd className="col-span-2 font-mono text-[11px] break-all text-slate-400 select-text">{f.path}</dd>
    </dl>
  );
}
