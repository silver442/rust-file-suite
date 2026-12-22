import { useEffect, useId, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { type QuarantineChoice, checkQuarantine, errorText } from "../api";
import { type Destination, describe } from "../selection";

/** `undefined`: comprobando; `null`: se puede usar; texto: por qué no. */
export type Problem = string | null | undefined;

interface Props {
  dest: Destination;
  choice: QuarantineChoice;
  problem: Problem;
  disabled: boolean;
  onChange: (choice: QuarantineChoice) => void;
  onChecked: (root: string, problem: Problem) => void;
}

/** Nombre y ubicación de la cuarentena de una unidad sin Papelera. Quien
 *  decide si son válidos es el backend, que los repite al mover. */
export function QuarantineForm({ dest, choice, problem, disabled, onChange, onChecked }: Props) {
  const nameId = useId();
  const [pickError, setPickError] = useState<string | null>(null);
  const { root, parent, name } = choice;

  // Espera a que se deje de teclear: comprobar los permisos escribe en la unidad.
  useEffect(() => {
    let stale = false;
    onChecked(root, undefined);
    const timer = setTimeout(async () => {
      let result: Problem = null;
      try {
        await checkQuarantine({ root, parent, name });
      } catch (e) {
        result = errorText(e);
      }
      if (!stale) onChecked(root, result);
    }, 300);
    return () => {
      stale = true;
      clearTimeout(timer);
    };
  }, [root, parent, name, onChecked]);

  async function pickParent() {
    setPickError(null);
    try {
      const picked = await open({ directory: true, defaultPath: parent, title: `Carpeta de ${root} donde crear la cuarentena` });
      if (picked) onChange({ ...choice, parent: picked });
    } catch (e) {
      setPickError(errorText(e));
    }
  }

  const message = pickError ?? problem;
  const target = `${parent.replace(/\\+$/, "")}\\${name.trim()}`;
  return (
    <div className="space-y-3 rounded-md border border-amber-500/30 bg-amber-500/10 px-3 py-3 text-amber-100">
      <p>
        Windows no tiene Papelera en memorias USB ni en unidades de red, y {root} es una de ellas. <b>{describe(dest)}</b>{" "}
        a una carpeta de cuarentena.
      </p>
      <div>
        <label htmlFor={nameId} className="text-xs text-amber-200/80">
          Nombre de la carpeta
        </label>
        <input
          id={nameId}
          value={name}
          maxLength={100}
          spellCheck={false}
          disabled={disabled}
          aria-invalid={!!problem}
          onChange={(e) => onChange({ ...choice, name: e.target.value })}
          className="mt-1 w-full rounded-md border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm text-slate-100 focus:border-sky-400 focus:outline-none disabled:opacity-50"
        />
      </div>
      <div>
        <div className="text-xs text-amber-200/80">Se creará dentro de</div>
        <div className="mt-1 flex items-center gap-2">
          <span className="min-w-0 flex-1 font-mono text-xs break-all">{parent}</span>
          <button
            type="button"
            onClick={pickParent}
            disabled={disabled}
            className="shrink-0 rounded-md border border-slate-600 px-3 py-1.5 text-xs text-slate-200 hover:border-slate-400 disabled:opacity-50"
          >
            Elegir carpeta…
          </button>
        </div>
      </div>
      <p aria-live="polite" className={`text-xs break-all ${message ? "text-rose-300" : "text-amber-200/80"}`}>
        {message ?? (problem === undefined ? "Comprobando la carpeta…" : `Destino: ${target}`)}
      </p>
      <p className="text-xs text-amber-200/80">
        Quedarán juntos en una carpeta con la fecha, sin sus subcarpetas; la ruta original de cada uno se guarda en{" "}
        <span className="font-mono">.cuarentena-duplicados.json</span>. No se borra nada: podrás revisarlos y eliminarlos tú después. Hasta entonces ocupan el mismo espacio.
      </p>
    </div>
  );
}
