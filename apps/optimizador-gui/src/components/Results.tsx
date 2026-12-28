import { useState } from "react";
import type { DestKind } from "../config";
import type { Result, Run, Status } from "../api";
import { change, formatSize, plural } from "../format";
import { Notice } from "./ui";

/** Avisos con una cifra distinta en cada archivo: al agruparlos va sin ella. */
const GENERIC: Record<string, string> = {
  trailingDataRemoved: "Se descartaron datos adjuntos a la imagen (vista previa, mapa HDR o vídeo).",
  motionVideoKept: "Se conserva el vídeo de la foto en movimiento.",
  pdfImagesRecompressed: "Se recomprimieron las imágenes del PDF.",
};

const SKIPPED: Partial<Record<Status, string>> = {
  omitidoFirmado: "PDF firmados: se omitieron para no invalidar su firma. Puedes permitirlos en «PDF firmados», en la cinta.",
  omitidoCifrado: "PDF cifrados: no se modifican nunca.",
  omitidoNube: "Solo están en la nube: descárgalos primero («Mantener siempre en este dispositivo»).",
};

const MAX_FOLDERS = 5;

/** Agrupa los nombres de archivo por el texto que les corresponde. */
function group(entries: [text: string, name: string][]) {
  const groups = new Map<string, string[]>();
  for (const [text, name] of entries) {
    const names = groups.get(text);
    if (names) names.push(name);
    else groups.set(text, [name]);
  }
  return [...groups];
}

function List({ groups }: { groups: [string, string[]][] }) {
  return (
    <ul className="max-h-40 space-y-2 overflow-auto">
      {groups.map(([text, names]) => (
        <li key={text}>
          {text}
          <div className="text-xs break-all opacity-75">
            {names.length > 1 && `${names.length}: `}
            {names.slice(0, 8).join(", ")}
            {names.length > 8 && ` y ${names.length - 8} más`}
          </div>
        </li>
      ))}
    </ul>
  );
}

/** Resumen del lote en una sola línea. Los detalles se abren por encima del
 *  contenido, sin empujarlo. */
export function Results(p: { run: Run; dest: DestKind; onOpen: (index: number) => void; onClose: () => void }) {
  const [open, setOpen] = useState(false);
  const { results, folders, cancelled } = p.run;
  const count = (...status: Status[]) => results.filter((r) => status.includes(r.status)).length;
  // Lo omitido y lo que falló no cuentan: no se intentó ahorrar en ellos.
  const handled = results.filter((r) => r.status === "optimizado" || r.status === "yaOptimizado");
  const sum = (size: (r: Result) => number) => handled.reduce((total, r) => total + size(r), 0);
  const [before, after] = [sum((r) => r.originalSize), sum((r) => r.finalSize)];
  const optimized = count("optimizado");
  const already = count("yaOptimizado");

  const skipped = group(results.flatMap((r) => (SKIPPED[r.status] ? [[SKIPPED[r.status]!, r.name]] : [])));
  const errors = group(results.flatMap((r) => (r.error ? [[r.error.charAt(0).toUpperCase() + r.error.slice(1), r.name]] : [])));
  const notices = group(results.flatMap((r) => r.notices.map((n): [string, string] => [GENERIC[n.tipo] ?? n.message, r.name])));

  const omitted = count("omitidoFirmado", "omitidoCifrado", "omitidoNube");
  const stats: [string, number, string][] = [
    [optimized === 1 ? "optimizado" : "optimizados", optimized, "text-emerald-300"],
    ["sin cambios", already, "text-slate-300"],
    [omitted === 1 ? "omitido" : "omitidos", omitted, "text-amber-300"],
    ["con error", count("error"), "text-rose-300"],
    [count("cancelado") === 1 ? "cancelado" : "cancelados", count("cancelado"), "text-slate-300"],
  ];
  const button = "shrink-0 rounded-md border border-slate-600 px-2.5 py-1 text-xs font-medium text-slate-200 hover:border-slate-400";
  return (
    <section aria-label="Resumen" className="relative rounded-lg border border-emerald-500/30 bg-emerald-950/40 text-sm">
      <div className="flex items-center gap-3 px-3 py-1.5">
        <p role="status" className="min-w-0 flex-1 truncate text-slate-400">
          <b className={`font-semibold ${cancelled ? "text-amber-300" : "text-emerald-300"}`}>{cancelled ? "Cancelado" : "✓ Terminado"}</b>
          {" · "}
          <span className="text-slate-100" title={`De ${formatSize(before)} a ${formatSize(after)}`}>
            {after < before
              ? `${formatSize(before - after)} menos (${change(before, after)})`
              : after > before
                ? `${formatSize(after - before)} más (${change(before, after)})`
                : "Sin cambios de peso"}
          </span>
          {stats.map(
            ([label, n, tone], i) =>
              (n > 0 || i === 0) && (
                <span key={label}>
                  {" · "}
                  <b className={`font-semibold ${tone}`}>{n}</b> {label}
                </span>
              ),
          )}
        </p>
        {folders.length > 0 && (
          <button onClick={() => p.onOpen(0)} title={folders[0]} className="shrink-0 rounded-md bg-sky-500 px-2.5 py-1 text-xs font-semibold text-slate-950 hover:bg-sky-400">
            Abrir carpeta
          </button>
        )}
        <button aria-expanded={open} onClick={() => setOpen(!open)} className={button}>
          Detalles {open ? "▴" : "▾"}
        </button>
        <button onClick={p.onClose} aria-label="Cerrar el resumen" className="shrink-0 px-1 text-slate-400 hover:text-slate-100">
          ×
        </button>
      </div>
      {open && (
        <div className="absolute inset-x-0 top-full z-20 mt-1 max-h-[55vh] space-y-3 overflow-y-auto rounded-lg border border-slate-700 bg-slate-900 p-4 text-slate-300 shadow-2xl shadow-black/60">
          <p>
            {before > 0 && `De ${formatSize(before)} a ${formatSize(after)}. `}
            {optimized > 0 &&
              (p.dest === "replace"
                ? "Los originales están en la Papelera: el espacio se libera al vaciarla."
                : "Los originales siguen intactos en su sitio.")}
            {already > 0 &&
              ` ${plural(already, "archivo")} no ${already === 1 ? "habría" : "habrían"} bajado de peso: no se escribió ninguna copia.`}
          </p>
          {folders.length > 1 && (
            <ul className="space-y-1.5">
              {folders.slice(0, MAX_FOLDERS).map((folder, i) => (
                <li key={folder} className="flex items-center gap-3">
                  <button onClick={() => p.onOpen(i)} className={button}>
                    Abrir
                  </button>
                  <span className="min-w-0 truncate font-mono text-xs text-slate-400" title={folder}>
                    {folder}
                  </span>
                </li>
              ))}
              {folders.length > MAX_FOLDERS && <li className="text-xs text-slate-500">y {plural(folders.length - MAX_FOLDERS, "carpeta")} más</li>}
            </ul>
          )}
          {errors.length > 0 && (
            <Notice tone="bad">
              <List groups={errors} />
            </Notice>
          )}
          {skipped.length > 0 && (
            <Notice tone="warn">
              <List groups={skipped} />
            </Notice>
          )}
          {notices.length > 0 && <List groups={notices} />}
        </div>
      )}
    </section>
  );
}
