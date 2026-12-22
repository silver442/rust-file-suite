import { useState } from "react";
import { errorText, relaunchAsAdmin } from "../api";

/** Aviso discreto cuando la app no corre elevada. Los USB se leen sin
 *  Administrador; los discos fijos y PhysicalDrive no. */
export function AdminBanner({ needed }: { needed: boolean }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function relaunch() {
    setBusy(true);
    setError(null);
    try {
      await relaunchAsAdmin(); // si funciona, esta ventana se cierra
    } catch (e) {
      setError(errorText(e));
      setBusy(false);
    }
  }

  return (
    <div
      className={`flex flex-wrap items-center gap-x-4 gap-y-1 border-b px-6 py-2 text-sm ${
        needed
          ? "border-amber-500/30 bg-amber-500/10 text-amber-200"
          : "border-slate-800 bg-slate-900/60 text-slate-400"
      }`}
    >
      <span className="flex-1">
        {needed
          ? "La unidad elegida requiere permisos de Administrador para leerse en crudo."
          : "Sin permisos de Administrador: los USB se pueden leer, los discos fijos no."}
        {error && <span className="ml-2 text-rose-300">({error})</span>}
      </span>
      <button
        onClick={relaunch}
        disabled={busy}
        className="rounded-md border border-current/30 px-3 py-1 font-medium hover:bg-white/5 disabled:opacity-50"
      >
        {busy ? "Esperando UAC…" : "Reiniciar como Administrador"}
      </button>
    </div>
  );
}
