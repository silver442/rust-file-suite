import { useEffect, useRef, useState } from "react";
import { type Batch, batchDetail, errorText } from "../api";
import { plural } from "../format";
import { BUTTON } from "./ui";

const STATES: Record<Batch["state"], { title: string; tone: string }> = {
  completo: { title: "Aplicado", tone: "text-emerald-400" },
  deshecho: { title: "Deshecho", tone: "text-slate-500" },
  revertido: { title: "No se aplicó", tone: "text-slate-500" },
  en_curso: { title: "A medias", tone: "text-amber-300" },
  incompleto: { title: "A medias", tone: "text-amber-300" },
};

export function HistoryDialog(p: { batches: Batch[]; disabled: boolean; onUndo: (b: Batch) => void; onClose: () => void }) {
  const ref = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    const dialog = ref.current;
    dialog?.showModal();
    return () => dialog?.close();
  }, []);

  return (
    <dialog
      ref={ref}
      aria-label="Historial"
      onCancel={(e) => {
        e.preventDefault();
        p.onClose();
      }}
      className="m-auto flex max-h-[85vh] w-full max-w-2xl flex-col rounded-xl border border-slate-700 bg-slate-900 text-slate-200 shadow-2xl shadow-black/60 backdrop:bg-slate-950/70"
    >
      <div className="flex items-center justify-between border-b border-slate-800 px-6 py-4">
        <h3 className="text-base font-semibold text-slate-100">Historial</h3>
        <button autoFocus onClick={p.onClose} aria-label="Cerrar" className="text-slate-400 hover:text-slate-100">
          ✕
        </button>
      </div>
      {p.batches.length === 0 ? (
        <p className="p-10 text-center text-sm text-slate-500">Aquí aparecerán los renombrados que hagas.</p>
      ) : (
        <ul className="divide-y divide-slate-800 overflow-auto">
          {p.batches.map((b) => (
            <Entry key={b.id} batch={b} disabled={p.disabled} onUndo={() => p.onUndo(b)} />
          ))}
        </ul>
      )}
    </dialog>
  );
}

function Entry({ batch: b, disabled, onUndo }: { batch: Batch; disabled: boolean; onUndo: () => void }) {
  const [files, setFiles] = useState<[string, string][] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const state = STATES[b.state];

  async function load(open: boolean) {
    if (!open || files) return;
    try {
      setFiles(await batchDetail(b.id));
    } catch (e) {
      setError(errorText(e));
    }
  }

  return (
    <li className="flex items-start gap-4 px-6 py-3">
      <details className="min-w-0 flex-1" onToggle={(e) => load(e.currentTarget.open)}>
        <summary className="cursor-pointer text-sm">
          <span className="font-medium text-slate-100">
            {b.isUndo ? "Deshacer" : b.undoOf ? "Rehacer" : "Renombrar"} · {plural(b.files, "archivo")}
          </span>
          <span className={`ml-2 text-xs ${state.tone}`}>{state.title}</span>
          <div className="mt-0.5 truncate pl-4 text-xs text-slate-500" title={b.folder}>
            {b.date} · en <b className="font-medium text-slate-300">{b.folder.split("\\").pop() || b.folder}</b>
          </div>
        </summary>
        {error && <p className="mt-2 text-xs text-rose-300">{error}</p>}
        {files && (
          <ul className="mt-2 max-h-48 space-y-0.5 overflow-auto rounded-md bg-slate-950/60 p-3 font-mono text-xs">
            {files.map(([from, to]) => (
              <li key={from} className="break-all">
                <span className="text-slate-500">{from}</span> → <span className="text-slate-200">{to}</span>
              </li>
            ))}
          </ul>
        )}
      </details>
      {b.canUndo && (
        <button onClick={onUndo} disabled={disabled} className={BUTTON}>
          {b.interrupted ? "Revertir" : b.isUndo ? "Rehacer" : "Deshacer"}
        </button>
      )}
    </li>
  );
}
