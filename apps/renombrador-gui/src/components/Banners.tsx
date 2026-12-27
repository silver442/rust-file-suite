import type { Batch, Outcome, Suggestion } from "../api";
import { plural } from "../format";
import { NOTICE_BUTTON, Notice } from "./ui";

/** Lotes que se quedaron a medias: se cerró el programa, se fue la luz... */
export function InterruptedBanner(p: {
  batch: Batch;
  disabled: boolean;
  onResume: () => void;
  onRevert: () => void;
  onLater: () => void;
}) {
  const { batch: b } = p;
  return (
    <Notice
      tone="warn"
      onClose={p.onLater}
      actions={
        <>
          {b.canResume && (
            <button onClick={p.onResume} disabled={p.disabled} className={NOTICE_BUTTON}>
              {b.isUndo ? "Terminar de deshacer" : "Terminar de renombrar"}
            </button>
          )}
          <button onClick={p.onRevert} disabled={p.disabled} className={NOTICE_BUTTON}>
            Revertir
          </button>
        </>
      }
    >
      <p>
        <b>{b.isUndo ? "Una operación de deshacer" : "Un renombrado"} se quedó a medias.</b>{" "}
        {plural(b.files, "archivo")}, el {b.date}. No se perdió nada:{" "}
        {b.canResume
          ? "puedes terminarlo o devolver a cada archivo el nombre que tenía antes de empezar."
          : "devuelve a cada archivo el nombre que tenía antes de empezar."}
      </p>
      <p className="font-mono text-xs break-all opacity-80">{b.folder}</p>
    </Notice>
  );
}

export function PatternBanner(p: {
  suggestion: Suggestion;
  disabled: boolean;
  onContinue: () => void;
  onIgnore: () => void;
}) {
  const { suggestion: s } = p;
  const pending = s.pending.length;
  return (
    <Notice
      tone="info"
      actions={
        <>
          <button
            onClick={p.onContinue}
            disabled={p.disabled}
            className="rounded-md bg-sky-500 px-3 py-1.5 font-semibold text-slate-950 hover:bg-sky-400 disabled:opacity-40"
          >
            Continuar desde {s.next}
          </button>
          <button onClick={p.onIgnore} disabled={p.disabled} className={NOTICE_BUTTON}>
            Ignorar
          </button>
        </>
      }
    >
      Se detectó la nomenclatura{" "}
      <b>
        {s.first}–{s.last}
      </b>{" "}
      ({plural(s.matching.length, "archivo")}). {pending === 1 ? "Hay 1 archivo" : `Hay ${pending} archivos`} sin ese formato.
    </Notice>
  );
}

export type OperationKind = "apply" | "undo" | "resume";
export interface Result {
  kind: OperationKind;
  outcome: Outcome;
}

function doneText({ kind, outcome }: Result) {
  const n = outcome.renamed;
  if (kind !== "undo") return n === 1 ? "Se renombró 1 archivo." : `Se renombraron ${n} archivos.`;
  if (n === 0) return "Los archivos ya tenían su nombre: no hizo falta mover ninguno.";
  return n === 1 ? "1 archivo recuperó su nombre anterior." : `${n} archivos recuperaron su nombre anterior.`;
}

export function ResultCard(p: { result: Result; onUndo: (() => void) | null; onClose: () => void }) {
  const { outcome } = p.result;
  const tone = { done: "good", cancelled: "warn", failed: "bad" } as const;
  return (
    <Notice
      tone={tone[outcome.kind]}
      onClose={p.onClose}
      actions={
        p.onUndo && (
          <button onClick={p.onUndo} className={NOTICE_BUTTON}>
            Deshacer
          </button>
        )
      }
    >
      <p>{outcome.kind === "done" ? <b>{doneText(p.result)}</b> : outcome.message}</p>
      {outcome.problems.length > 0 && (
        <ul className="max-h-32 space-y-1 overflow-auto text-xs">
          {outcome.problems.map((e, i) => (
            <li key={i} className="break-all">
              <span className="font-mono">{e.name}</span> — {e.message}
            </li>
          ))}
        </ul>
      )}
      {outcome.modified.length > 0 && (
        <p className="text-xs">
          {plural(outcome.modified.length, "archivo")} se editó o editaron después de renombrarse; conservan el contenido nuevo.
        </p>
      )}
    </Notice>
  );
}
