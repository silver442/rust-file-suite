import type { Item } from "../api";
import { formatSize, plural } from "../format";
import { BUTTON, PRIMARY, Switch } from "./ui";

interface Props {
  items: Item[];
  subfolders: boolean;
  disabled: boolean;
  onSubfolders: (on: boolean) => void;
  onFiles: () => void;
  onFolders: () => void;
  onClear: () => void;
}

export function AddBar(p: Props) {
  const total = p.items.reduce((sum, i) => sum + i.size, 0);
  const subfolders = (
    <Switch on={p.subfolders} onChange={p.onSubfolders} disabled={p.disabled}>
      Incluir subcarpetas
    </Switch>
  );
  if (p.items.length === 0) {
    return (
      <div className="flex flex-1 flex-col items-center justify-center gap-4 rounded-xl border-2 border-dashed border-slate-700 bg-slate-900/40 px-6 py-10 text-center">
        <p className="text-slate-300">Arrastra aquí imágenes JPG, PNG o WebP, documentos PDF o carpetas enteras</p>
        <div className="flex flex-wrap justify-center gap-3">
          <button onClick={p.onFiles} disabled={p.disabled} className={PRIMARY}>
            Agregar archivos…
          </button>
          <button onClick={p.onFolders} disabled={p.disabled} className={`${BUTTON} px-5 py-2`}>
            Agregar carpeta…
          </button>
        </div>
        {subfolders}
        <p className="max-w-md text-xs text-slate-500">
          Al añadir un archivo solo se lee para mostrar sus metadatos. En el disco no cambia nada hasta que pulses el botón de la cinta.
        </p>
      </div>
    );
  }
  return (
    <div className="flex flex-wrap items-center gap-x-3 gap-y-1.5">
      <button onClick={p.onFiles} disabled={p.disabled} className={BUTTON}>
        + Archivos…
      </button>
      <button onClick={p.onFolders} disabled={p.disabled} className={BUTTON}>
        + Carpeta…
      </button>
      {subfolders}
      <span className="ml-auto text-xs text-slate-400">
        {plural(p.items.length, "archivo")} · {formatSize(total)}
      </span>
      <button onClick={p.onClear} disabled={p.disabled} className={BUTTON} title="Vacía la lista. No toca ningún archivo.">
        Limpiar todo
      </button>
    </div>
  );
}
