import { useEffect, useRef, useState } from "react";
import { type Entry, type ItemId, errorText, itemMetadata } from "./api";

export interface MetadataState {
  entries: Entry[] | null;
  error: string | null;
}

/** Archivos cuya lista se recuerda, para volver a ellos sin esperar. */
const MAX_CACHED = 200;

/** Metadatos detallados del archivo `id`. Con `paused` no se piden nuevos (hay
 *  una operación en curso), pero se siguen viendo los que ya se tenían. */
export function useMetadata(id: ItemId | null, paused: boolean): MetadataState {
  // Los ids no se reutilizan: lo leído de uno vale mientras dure la sesión.
  const cache = useRef(new Map<ItemId, Entry[]>());
  const [, refresh] = useState(0);
  const [failed, setFailed] = useState<{ id: ItemId; error: string } | null>(null);

  useEffect(() => {
    if (id === null || paused || cache.current.has(id)) return;
    let current = true;
    setFailed(null);
    itemMetadata(id).then(
      (entries) => {
        const map = cache.current;
        if (map.size >= MAX_CACHED) map.delete(map.keys().next().value!);
        map.set(id, entries);
        refresh((n) => n + 1);
      },
      (e) => current && setFailed({ id, error: errorText(e) }),
    );
    return () => void (current = false);
  }, [id, paused]);

  return {
    entries: (id !== null && cache.current.get(id)) || null,
    error: failed && failed.id === id ? failed.error : null,
  };
}
