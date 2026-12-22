import type { Group, GroupKind, KeepRule, Results as ResultsData } from "../api";
import { plural } from "../format";
import { GroupList } from "./GroupList";
import { GroupPreview } from "./GroupPreview";
import { HelpTooltip } from "./HelpTooltip";
import { chip } from "./ScanConfig";

export type Tab = "all" | GroupKind;

const RULES: { id: KeepRule; label: string }[] = [
  { id: "oldest", label: "Conservar más antiguo" },
  { id: "newest", label: "Conservar más reciente" },
  { id: "shortestPath", label: "Conservar ruta más corta" },
  { id: "highestResolution", label: "Conservar mayor resolución" },
];

const SMART_HELP =
  "Marca los archivos que sobran en todos los grupos de la pestaña y reemplaza la selección anterior. Siempre deja al menos uno por grupo.";

interface Props {
  results: ResultsData;
  visible: Group[];
  tab: Tab;
  current: Group | null;
  marked: ReadonlySet<number>;
  saved: ReadonlySet<number>;
  emptied: ReadonlySet<number>;
  /** "Mover a la Papelera (3 archivos · 12.00 MiB)" */
  removeLabel: string;
  disabled: boolean;
  onTab: (t: Tab) => void;
  onGroup: (id: number) => void;
  onToggle: (id: number) => void;
  onRule: (r: KeepRule) => void;
  onClear: () => void;
  onRemove: () => void;
}

export function Results(p: Props) {
  const { results: r } = p;
  const tabs: { id: Tab; label: string; count: number }[] = [
    { id: "all", label: "Todos", count: r.groups.length },
    { id: "exact", label: "Exactos", count: r.exactGroups },
    { id: "similar", label: "Similares", count: r.similarGroups },
  ];
  const ruleButton =
    "rounded-md border border-slate-700 px-3 py-1.5 text-xs text-slate-300 hover:border-slate-500 disabled:opacity-40";

  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center gap-x-8 gap-y-3 rounded-xl border border-slate-800 bg-slate-900 p-5">
        <div>
          <div className="text-sm text-slate-400">Grupos encontrados</div>
          <div className="text-2xl font-semibold text-slate-100">{r.groups.length}</div>
        </div>
        <div>
          <div className="text-sm text-slate-400">Espacio recuperable</div>
          <div className="text-2xl font-semibold text-sky-300">{r.reclaimableText}</div>
        </div>
        <button
          onClick={p.onRemove}
          disabled={p.disabled || p.marked.size === 0}
          className="ml-auto rounded-md bg-rose-500 px-5 py-2 text-sm font-semibold text-white hover:bg-rose-400 disabled:cursor-not-allowed disabled:bg-slate-700 disabled:text-slate-400"
        >
          {p.removeLabel}
        </button>
      </div>

      <div className="flex flex-wrap items-center gap-x-6 gap-y-3">
        <div className="flex gap-2">
          {tabs.map((t) => (
            <button key={t.id} aria-pressed={p.tab === t.id} onClick={() => p.onTab(t.id)} className={chip(p.tab === t.id)}>
              {t.label} ({t.count})
            </button>
          ))}
        </div>
        <div className="ml-auto flex flex-wrap items-center gap-2">
          <HelpTooltip text={SMART_HELP} label="Qué hace la selección inteligente" align="center" />
          {RULES.map((rule) => (
            <button
              key={rule.id}
              onClick={() => p.onRule(rule.id)}
              disabled={p.disabled || p.visible.length === 0}
              className={ruleButton}
            >
              {rule.label}
            </button>
          ))}
          <button onClick={p.onClear} disabled={p.disabled || p.marked.size === 0} className={ruleButton}>
            Limpiar selección
          </button>
        </div>
      </div>

      {p.visible.length === 0 ? (
        <p className="rounded-xl border border-slate-800 bg-slate-900 p-6 text-center text-sm text-slate-500">
          No hay grupos en esta pestaña.
        </p>
      ) : (
        <div className="grid grid-cols-[18rem_minmax(0,1fr)] items-start gap-4">
          <GroupList
            key={p.tab}
            groups={p.visible}
            current={p.current?.id ?? null}
            marked={p.marked}
            onSelect={p.onGroup}
          />
          {p.current && (
            <GroupPreview
              group={p.current}
              marked={p.marked}
              saved={p.saved}
              emptied={p.emptied.has(p.current.id)}
              disabled={p.disabled}
              onToggle={p.onToggle}
            />
          )}
        </div>
      )}
      <p className="text-xs text-slate-500">{plural(p.marked.size, "archivo")} en la selección, contando todas las pestañas.</p>
    </div>
  );
}
