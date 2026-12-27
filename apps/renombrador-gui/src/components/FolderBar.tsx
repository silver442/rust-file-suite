import type { Folder } from "../api";
import { plural } from "../format";
import { HelpTooltip } from "./HelpTooltip";
import { BUTTON, HEADING, PRIMARY } from "./ui";

const HELP =
  "Se trabaja con una sola carpeta y no se entra en sus subcarpetas. Los nombres no cambian hasta que pulses «Aplicar renombrado», y siempre se puede deshacer.";

interface Props {
  folder: Folder | null;
  disabled: boolean;
  onPick: () => void;
  onReload: () => void;
  onClear: () => void;
}

export function FolderBar({ folder, disabled, onPick, onReload, onClear }: Props) {
  return (
    <section className="space-y-3">
      <h2 className={HEADING}>
        1 · Carpeta
        <HelpTooltip text={HELP} label="Cómo se trabaja con la carpeta" align="left" />
      </h2>
      {folder ? (
        <div className="flex flex-wrap items-center gap-3 rounded-lg border border-slate-800 bg-slate-900 px-4 py-3">
          <div className="min-w-0 flex-1 basis-72">
            <div className="truncate font-medium text-slate-100">{folder.name}</div>
            <div className="truncate font-mono text-xs text-slate-500" title={folder.path}>
              {folder.path}
            </div>
          </div>
          <span className="text-sm text-slate-400">
            {plural(folder.items.length, "archivo")}
            {folder.others > 0 && (
              <span className="text-slate-500" title="Subcarpetas, enlaces y archivos del sistema">
                {" "}
                · {folder.others} sin mostrar
              </span>
            )}
          </span>
          <div className="flex gap-2">
            <button onClick={onReload} disabled={disabled} className={BUTTON} title="Volver a leer la carpeta">
              Actualizar
            </button>
            <button onClick={onPick} disabled={disabled} className={BUTTON}>
              Cambiar…
            </button>
            <button onClick={onClear} disabled={disabled} className={BUTTON} title="Cierra la carpeta. No toca ningún archivo.">
              Limpiar
            </button>
          </div>
        </div>
      ) : (
        <div className="flex flex-col items-center gap-4 rounded-xl border-2 border-dashed border-slate-700 bg-slate-900/40 px-6 py-14 text-center">
          <p className="text-slate-300">Arrastra aquí la carpeta con los archivos que quieres renombrar</p>
          <button onClick={onPick} disabled={disabled} className={PRIMARY}>
            Elegir carpeta…
          </button>
        </div>
      )}
    </section>
  );
}
