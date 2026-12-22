import { useState } from "react";
import { convertFileSrc } from "@tauri-apps/api/core";

/** Miniaturas que se añaden con cada «Ver más». La webview decodifica cada
 *  imagen completa, así que se cargan por tandas y con `loading="lazy"`. */
const PAGE = 24;

const fileName = (path: string) => path.split(/[\\/]/).pop() ?? path;

/** Galería de las imágenes recuperadas. Las rutas llegan del backend, que ya
 *  las autorizó una por una en el protocolo de assets (`asset:`): el CSP solo
 *  permite `img-src` desde ahí, y el scope no incluye nada más del disco. */
export function PreviewGallery({ paths, total }: { paths: string[]; total: number }) {
  const [shown, setShown] = useState(PAGE);
  const [broken, setBroken] = useState<Set<string>>(new Set());

  if (paths.length === 0) return null;
  const rest = paths.length - shown;

  return (
    <div className="mt-4">
      <div className="mb-2 flex items-baseline gap-2 text-xs text-slate-500">
        <span className="font-medium text-slate-400">Vista previa</span>
        <span>
          {Math.min(shown, paths.length)} de {total} imagen{total === 1 ? "" : "es"}
          {total > paths.length && ` (la galería llega hasta ${paths.length}; el resto está en la carpeta)`}
        </span>
      </div>
      <div className="grid max-h-80 grid-cols-[repeat(auto-fill,minmax(88px,1fr))] gap-2 overflow-auto rounded-lg border border-slate-800 p-2">
        {paths.slice(0, shown).map((p) => (
          <figure
            key={p}
            title={fileName(p)}
            className="aspect-square overflow-hidden rounded-md bg-slate-950 ring-1 ring-slate-800"
          >
            {broken.has(p) ? (
              // Un JPEG parcial o sobrescrito puede no decodificar: se indica
              // en lugar de dejar el ícono roto del navegador.
              <figcaption className="flex h-full items-center justify-center p-1 text-center text-[10px] text-slate-500">
                Sin vista previa
              </figcaption>
            ) : (
              <img
                src={convertFileSrc(p)}
                alt={fileName(p)}
                loading="lazy"
                decoding="async"
                onError={() => setBroken((prev) => new Set(prev).add(p))}
                className="h-full w-full object-cover"
              />
            )}
          </figure>
        ))}
      </div>
      {rest > 0 && (
        <button
          onClick={() => setShown((n) => n + PAGE)}
          className="mt-2 rounded-md border border-slate-700 px-3 py-1 text-xs text-slate-300 hover:border-slate-500"
        >
          Ver más ({rest})
        </button>
      )}
    </div>
  );
}
