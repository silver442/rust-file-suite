import { type ReactNode, useEffect, useRef } from "react";

interface Props {
  title: string;
  confirmLabel: string;
  busy?: boolean;
  /** Impide confirmar, pero no cancelar. */
  blocked?: boolean;
  onConfirm: () => void;
  onCancel: () => void;
  children: ReactNode;
}

/** Diálogo modal nativo (`<dialog>`): atrapa el foco y se cierra con Escape.
 *  El foco empieza en «Cancelar», para que Enter no confirme sin querer. */
export function ConfirmDialog({ title, confirmLabel, busy = false, blocked = false, onConfirm, onCancel, children }: Props) {
  const ref = useRef<HTMLDialogElement>(null);

  useEffect(() => {
    const dialog = ref.current;
    dialog?.showModal();
    return () => dialog?.close();
  }, []);

  return (
    <dialog
      ref={ref}
      aria-label={title}
      onCancel={(e) => {
        e.preventDefault(); // quien decide si se cierra es el estado de React
        if (!busy) onCancel();
      }}
      className="m-auto w-full max-w-lg rounded-xl border border-slate-700 bg-slate-900 p-6 text-slate-200 shadow-2xl shadow-black/60 backdrop:bg-slate-950/70"
    >
      <h3 className="text-base font-semibold text-slate-100">{title}</h3>
      <div className="mt-3 space-y-3 text-sm text-slate-300">{children}</div>
      <div className="mt-6 flex justify-end gap-2">
        <button
          autoFocus
          onClick={onCancel}
          disabled={busy}
          className="rounded-md border border-slate-700 px-4 py-2 text-sm hover:border-slate-500 disabled:opacity-40"
        >
          Cancelar
        </button>
        <button
          onClick={onConfirm}
          disabled={busy || blocked}
          className="rounded-md bg-sky-500 px-4 py-2 text-sm font-semibold text-slate-950 hover:bg-sky-400 disabled:opacity-50"
        >
          {confirmLabel}
        </button>
      </div>
    </dialog>
  );
}
