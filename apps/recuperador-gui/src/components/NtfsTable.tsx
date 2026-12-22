import { useMemo } from "react";
import type { DeletedEntry, Integrity, NtfsListing } from "../api";
import { formatSize } from "../format";

const BADGE: Record<Integrity, string> = {
  intact: "bg-emerald-500/15 text-emerald-300",
  partial: "bg-amber-500/15 text-amber-300",
  overwritten: "bg-rose-500/15 text-rose-300",
};

/** Mismo criterio que `ntfs::Options::matches` para ruta e integridad. Al
 *  recuperar, el backend aplica además los tipos y el tamaño mínimo. */
export function filterEntries(files: DeletedEntry[], text: string, onlyIntact: boolean): DeletedEntry[] {
  const needle = text.trim().toLowerCase();
  return files.filter(
    (f) => (!onlyIntact || f.integrity === "intact") && (!needle || f.path.toLowerCase().includes(needle)),
  );
}

interface Props {
  listing: NtfsListing;
  filter: string;
  onlyIntact: boolean;
  /** Números de registro marcados. */
  selected: Set<number>;
  onFilter: (v: string) => void;
  onOnlyIntact: (v: boolean) => void;
  onSelected: (v: Set<number>) => void;
}

const MAX_ROWS = 2000;

export function NtfsTable({ listing, filter, onlyIntact, selected, onFilter, onOnlyIntact, onSelected }: Props) {
  const rows = useMemo(() => filterEntries(listing.files, filter, onlyIntact), [listing, filter, onlyIntact]);
  const visible = rows.slice(0, MAX_ROWS);
  const total = rows.reduce((acc, f) => acc + f.size, 0);

  // La selección sobrevive a los cambios de filtro: se resume sobre todo el
  // listado y se avisa de cuántas marcadas quedan ocultas.
  const picked = useMemo(() => {
    const visibleSet = new Set(rows.map((f) => f.record));
    let bytes = 0;
    let hidden = 0;
    for (const f of listing.files) {
      if (!selected.has(f.record)) continue;
      bytes += f.size;
      if (!visibleSet.has(f.record)) hidden++;
    }
    return { bytes, hidden };
  }, [listing, rows, selected]);

  const visibleChecked = visible.filter((f) => selected.has(f.record)).length;
  const allVisible = visible.length > 0 && visibleChecked === visible.length;

  function toggle(record: number) {
    const next = new Set(selected);
    if (next.has(record)) next.delete(record);
    else next.add(record);
    onSelected(next);
  }

  function toggleVisible() {
    const next = new Set(selected);
    for (const f of visible) {
      if (allVisible) next.delete(f.record);
      else next.add(f.record);
    }
    onSelected(next);
  }

  return (
    <div className="rounded-xl border border-slate-800 bg-slate-900 p-5">
      <div className="flex flex-wrap items-center gap-3">
        <div className="text-sm text-slate-300">
          <b className="text-slate-100">{rows.length}</b> de {listing.files.length} borrados · {formatSize(total)}
          <span className="ml-2 text-xs text-slate-500">
            ({listing.recordCount} registros $MFT · no extraíbles: {listing.unsupported} · corruptos: {listing.corrupt})
          </span>
        </div>
        <input
          value={filter}
          onChange={(e) => onFilter(e.target.value)}
          placeholder="Filtrar por ruta…"
          className="ml-auto w-64 rounded-md border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm outline-none focus:border-sky-400"
        />
        <label className="flex items-center gap-2 text-sm text-slate-300">
          <input
            type="checkbox"
            checked={onlyIntact}
            onChange={(e) => onOnlyIntact(e.target.checked)}
            className="accent-sky-400"
          />
          Solo intactos
        </label>
      </div>

      {selected.size > 0 ? (
        <div className="mt-3 flex flex-wrap items-center gap-3 rounded-lg border border-sky-500/30 bg-sky-500/10 px-3 py-2 text-sm text-sky-100">
          <span>
            <b>{selected.size}</b> seleccionado{selected.size === 1 ? "" : "s"} · {formatSize(picked.bytes)}
            {picked.hidden > 0 && <span className="text-sky-300/70"> ({picked.hidden} ocultos por el filtro)</span>}
          </span>
          <span className="text-xs text-sky-300/70">
            «Iniciar recuperación» extraerá exactamente estos (sin aplicar tipos ni tamaño mínimo).
          </span>
          <button onClick={() => onSelected(new Set())} className="ml-auto text-xs text-sky-300 hover:text-sky-100">
            Limpiar selección
          </button>
        </div>
      ) : (
        <p className="mt-2 text-xs text-slate-500">
          Marca filas para recuperar solo esas. Sin marcar, «Iniciar recuperación» extrae las filas visibles que además
          cumplan los tipos y el tamaño mínimo elegidos.
        </p>
      )}

      <div className="mt-3 max-h-[26rem] overflow-auto rounded-lg border border-slate-800">
        <table className="w-full text-sm">
          <thead className="sticky top-0 bg-slate-900 text-left text-xs text-slate-500">
            <tr>
              <th className="w-8 px-3 py-2">
                <input
                  type="checkbox"
                  aria-label={allVisible ? "Desmarcar las filas visibles" : "Marcar las filas visibles"}
                  checked={allVisible}
                  // `indeterminate` no es un atributo HTML: se fija por ref.
                  ref={(el) => {
                    if (el) el.indeterminate = visibleChecked > 0 && !allVisible;
                  }}
                  onChange={toggleVisible}
                  disabled={visible.length === 0}
                  className="accent-sky-400"
                />
              </th>
              <th className="px-3 py-2 font-medium">Estado</th>
              <th className="px-3 py-2 text-right font-medium">Tamaño</th>
              <th className="px-3 py-2 text-right font-medium">Registro</th>
              <th className="px-3 py-2 font-medium">Ruta original</th>
            </tr>
          </thead>
          <tbody className="divide-y divide-slate-800/70">
            {visible.map((f) => {
              const checked = selected.has(f.record);
              return (
                <tr
                  key={f.record}
                  onClick={() => toggle(f.record)}
                  className={`cursor-pointer ${checked ? "bg-sky-500/10" : "hover:bg-slate-800/40"}`}
                >
                  <td className="px-3 py-1.5">
                    <input
                      type="checkbox"
                      aria-label={`Seleccionar ${f.name}`}
                      checked={checked}
                      onChange={() => toggle(f.record)}
                      // La fila también alterna: sin esto el clic contaría dos veces.
                      onClick={(e) => e.stopPropagation()}
                      className="accent-sky-400"
                    />
                  </td>
                  <td className="px-3 py-1.5">
                    <span className={`rounded px-1.5 py-0.5 text-xs ${BADGE[f.integrity]}`}>{f.integrityLabel}</span>
                  </td>
                  <td className="px-3 py-1.5 text-right font-mono text-slate-400">{formatSize(f.size)}</td>
                  <td className="px-3 py-1.5 text-right font-mono text-slate-500">{f.record}</td>
                  <td className="max-w-0 truncate px-3 py-1.5 text-slate-300" title={f.path}>
                    {f.path}
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
        {rows.length > MAX_ROWS && (
          <p className="p-3 text-center text-xs text-slate-500">
            Mostrando {MAX_ROWS} de {rows.length}; afina el filtro para ver el resto.
          </p>
        )}
        {rows.length === 0 && <p className="p-6 text-center text-sm text-slate-500">Ningún archivo coincide.</p>}
      </div>
    </div>
  );
}
