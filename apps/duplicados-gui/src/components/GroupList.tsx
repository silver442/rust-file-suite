import { useState } from "react";
import type { Group } from "../api";
import { fileName, formatSize } from "../format";

/** Grupos que se añaden con cada «Ver más». */
const PAGE = 100;

interface Props {
  groups: Group[];
  current: number | null;
  marked: ReadonlySet<number>;
  onSelect: (id: number) => void;
}

export function GroupList({ groups, current, marked, onSelect }: Props) {
  const [shown, setShown] = useState(PAGE);
  const rest = groups.length - shown;
  return (
    <div className="max-h-[34rem] overflow-auto rounded-xl border border-slate-800 bg-slate-900">
      <ul className="divide-y divide-slate-800/70">
        {groups.slice(0, shown).map((g) => {
          const count = g.files.filter((f) => marked.has(f.id)).length;
          const name = fileName(g.files[0]!.path);
          return (
            <li key={g.id}>
              <button
                onClick={() => onSelect(g.id)}
                aria-current={g.id === current}
                className={`block w-full border-l-2 px-3 py-2.5 text-left transition ${
                  g.id === current ? "border-sky-400 bg-sky-500/10" : "border-transparent hover:bg-slate-800/50"
                }`}
              >
                <div className="flex items-center gap-2">
                  <span
                    className={`rounded px-1.5 py-0.5 text-[10px] font-medium ${
                      g.kind === "exact" ? "bg-emerald-500/15 text-emerald-300" : "bg-violet-500/15 text-violet-300"
                    }`}
                  >
                    {g.kind === "exact" ? "Exacto" : "Similar"}
                  </span>
                  <span className="min-w-0 flex-1 truncate text-sm text-slate-200" title={name}>
                    {name}
                  </span>
                </div>
                <div className="mt-1 flex justify-between text-xs text-slate-500">
                  <span>
                    {g.files.length} archivos
                    {count > 0 && <span className="text-rose-300"> · {count} para quitar</span>}
                  </span>
                  <span className="font-mono">{formatSize(g.reclaimable)}</span>
                </div>
              </button>
            </li>
          );
        })}
      </ul>
      {rest > 0 && (
        <button
          onClick={() => setShown((n) => n + PAGE)}
          className="w-full border-t border-slate-800 px-3 py-2 text-xs text-slate-300 hover:bg-slate-800/50"
        >
          Ver más ({rest})
        </button>
      )}
    </div>
  );
}
