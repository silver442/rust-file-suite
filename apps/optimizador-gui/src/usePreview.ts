import { useEffect, useRef, useState } from "react";
import { type ItemId, type Options, type Preview, errorText, previewItem } from "./api";

/** Espera tras el último cambio (p. ej. al mover la calidad) antes de calcular. */
const DELAY_MS = 180;

export interface PreviewState {
  /** La última calculada para este archivo, aunque ya haya cambiado algo. */
  preview: Preview | null;
  error: string | null;
  /** Se está calculando la que corresponde a la configuración actual. */
  pending: boolean;
}

/** Vista previa del archivo `id` con `options`. Se calculan de una en una y solo
 *  interesa la última configuración: las intermedias se saltan. */
export function usePreview(id: ItemId | null, options: Options | null): PreviewState {
  // Se compara por contenido: cambiar el destino no obliga a recalcular.
  const key = id === null || !options ? null : JSON.stringify([id, options]);
  const [done, setDone] = useState<{ key: string; id: ItemId; preview: Preview | null; error: string | null } | null>(null);
  const latest = useRef(key);
  const queue = useRef(Promise.resolve());

  useEffect(() => {
    latest.current = key;
    if (key === null) return;
    const [id, options] = JSON.parse(key) as [ItemId, Options];
    const timer = setTimeout(() => {
      queue.current = queue.current.then(async () => {
        if (latest.current !== key) return; // ya hay un cambio posterior
        let next: { preview: Preview | null; error: string | null };
        try {
          next = { preview: await previewItem(id, options), error: null };
        } catch (e) {
          next = { preview: null, error: errorText(e) };
        }
        // El backend solo guarda la última imagen: esta ya es la buena para
        // mostrar, aunque la configuración haya vuelto a cambiar.
        setDone({ key, id, ...next });
      });
    }, DELAY_MS);
    return () => clearTimeout(timer);
  }, [key]);

  useEffect(() => () => void (latest.current = null), []);

  const mine = done && done.id === id ? done : null;
  return { preview: mine?.preview ?? null, error: mine?.error ?? null, pending: key !== null && mine?.key !== key };
}
