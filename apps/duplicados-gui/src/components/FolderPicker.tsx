import { HelpTooltip } from "./HelpTooltip";

interface Props {
  folders: string[];
  disabled: boolean;
  onAdd: () => void;
  onRemove: (folder: string) => void;
  onClear: () => void;
}

const HELP =
  "Se analizan también las subcarpetas. No se siguen enlaces simbólicos ni junctions, y se omiten la Papelera, las cuarentenas anteriores y los archivos que solo están en la nube.";

export function FolderPicker({ folders, disabled, onAdd, onRemove, onClear }: Props) {
  return (
    <section className="space-y-4">
      <div className="flex items-center justify-between gap-3">
        <h2 className="flex items-center gap-2 text-sm font-semibold tracking-wide text-slate-400 uppercase">
          1 · Carpetas a analizar
          <HelpTooltip text={HELP} label="Qué se analiza" align="left" />
        </h2>
        {folders.length >= 2 && (
          <button
            onClick={onClear}
            disabled={disabled}
            title="Quita todas las carpetas y los resultados. No toca ningún archivo."
            className="text-xs text-slate-500 hover:text-slate-200 disabled:opacity-40"
          >
            Limpiar todo
          </button>
        )}
      </div>
      {folders.length > 0 && (
        <ul className="divide-y divide-slate-800 rounded-lg border border-slate-800 bg-slate-900">
          {folders.map((f) => (
            <li key={f} className="flex items-center gap-3 px-4 py-2">
              <span className="min-w-0 flex-1 truncate font-mono text-sm text-slate-300" title={f}>
                {f}
              </span>
              <button
                onClick={() => onRemove(f)}
                disabled={disabled}
                aria-label={`Quitar ${f}`}
                className="text-slate-500 hover:text-rose-300 disabled:opacity-40"
              >
                ✕
              </button>
            </li>
          ))}
        </ul>
      )}
      <button
        onClick={onAdd}
        disabled={disabled}
        className="rounded-md border border-slate-700 bg-slate-900 px-3 py-1.5 text-sm hover:border-slate-500 disabled:opacity-40"
      >
        {folders.length === 0 ? "Elegir carpetas…" : "Agregar carpetas…"}
      </button>
    </section>
  );
}
