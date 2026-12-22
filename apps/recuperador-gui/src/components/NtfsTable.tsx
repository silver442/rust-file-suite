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
  onFilter: (v: string) => void;
  onOnlyIntact: (v: boolean) => void;
}

const MAX_ROWS = 2000;

export function NtfsTable({ listing, filter, onlyIntact, onFilter, onOnlyIntact }: Props) {
  const rows = useMemo(() => filterEntries(listing.files, filter, onlyIntact), [listing, filter, onlyIntact]);
  const total = rows.reduce((acc, f) => acc + f.size, 0);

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

      <p className="mt-2 text-xs text-slate-500">
        «Iniciar recuperación» extrae las filas visibles que además cumplan los tipos y el tamaño mínimo elegidos.
      </p>

      <div className="mt-3 max-h-[26rem] overflow-auto rounded-lg border border-slate-800">
        <table className="w-full text-sm">
          <thead className="sticky top-0 bg-slate-900 text-left text-xs text-slate-500">
            <tr>
              <th className="px-3 py-2 font-medium">Estado</th>
              <th className="px-3 py-2 text-right font-medium">Tamaño</th>
              <th className="px-3 py-2 text-right font-medium">Registro</th>
              <th className="px-3 py-2 font-medium">Ruta original</th>
            </tr>
          </thead>
          <tbody className="divide-y divide-slate-800/70">
            {rows.slice(0, MAX_ROWS).map((f) => (
              <tr key={f.record}>
                <td className="px-3 py-1.5">
                  <span className={`rounded px-1.5 py-0.5 text-xs ${BADGE[f.integrity]}`}>{f.integrityLabel}</span>
                </td>
                <td className="px-3 py-1.5 text-right font-mono text-slate-400">{formatSize(f.size)}</td>
                <td className="px-3 py-1.5 text-right font-mono text-slate-500">{f.record}</td>
                <td className="max-w-0 truncate px-3 py-1.5 text-slate-300" title={f.path}>
                  {f.path}
                </td>
              </tr>
            ))}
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
