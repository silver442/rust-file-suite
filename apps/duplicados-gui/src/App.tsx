import { useCallback, useMemo, useState } from "react";
import { flushSync } from "react-dom";
import { open } from "@tauri-apps/plugin-dialog";
import {
  type FileKind,
  type KeepRule,
  type QuarantineChoice,
  type RemovalSummary,
  type Results as ResultsData,
  type ScanSummary,
  type Similarity,
  autoSelect,
  cancelScan,
  clearResults,
  errorText,
  includesImages,
  openQuarantine,
  removeFiles,
  startScan,
  suggestQuarantines,
} from "./api";
import { plural } from "./format";
import { actionLabel, describe, destinations, fullyMarked, keptByCopy } from "./selection";
import { AppFooter, BrandTag, CONTAINER } from "./components/Brand";
import { ConfirmDialog } from "./components/ConfirmDialog";
import { FolderPicker } from "./components/FolderPicker";
import { type Problem, QuarantineForm } from "./components/QuarantineForm";
import { Results, type Tab } from "./components/Results";
import { ErrorList, type Progress, ProgressCard, RemovalCard, ScanNotes } from "./components/RunPanel";
import { type MinSize, ScanConfig } from "./components/ScanConfig";

type Activity = "idle" | "scanning" | "removing";

const NO_PROGRESS: Progress = { phase: "walk", done: 0, total: null, items: 0 };

export default function App() {
  const [folders, setFolders] = useState<string[]>([]);
  const [kinds, setKinds] = useState<Set<FileKind>>(new Set());
  const [minSize, setMinSize] = useState<MinSize>(0);
  const [customKb, setCustomKb] = useState("100");
  const [similar, setSimilar] = useState(false);
  const [level, setLevel] = useState<Similarity>("balanced");

  const [activity, setActivity] = useState<Activity>("idle");
  const [progress, setProgress] = useState<Progress>(NO_PROGRESS);
  const [cancelling, setCancelling] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const [summary, setSummary] = useState<ScanSummary | null>(null);
  const [results, setResults] = useState<ResultsData | null>(null);
  const [removed, setRemoved] = useState<RemovalSummary | null>(null);
  const [tab, setTab] = useState<Tab>("all");
  const [currentId, setCurrentId] = useState<number | null>(null);

  const [marked, setMarked] = useState<ReadonlySet<number>>(new Set());
  /** Grupos que el usuario confirmó dejar sin ningún archivo. */
  const [emptied, setEmptied] = useState<ReadonlySet<number>>(new Set());
  /** Selección que vaciaría grupos, a la espera de confirmación. */
  const [pending, setPending] = useState<{ marked: Set<number>; groups: Set<number> } | null>(null);
  const [confirmRemoval, setConfirmRemoval] = useState(false);
  const [removalError, setRemovalError] = useState<string | null>(null);
  /** Cuarentena elegida para cada unidad sin Papelera de la selección. */
  const [choices, setChoices] = useState<QuarantineChoice[]>([]);
  const [problems, setProblems] = useState<Record<string, Problem>>({});
  const setProblem = useCallback(
    (root: string, problem: Problem) => setProblems((prev) => ({ ...prev, [root]: problem })),
    [],
  );

  const busy = activity !== "idle";
  const groups = useMemo(() => results?.groups ?? [], [results]);
  const visible = useMemo(() => (tab === "all" ? groups : groups.filter((g) => g.kind === tab)), [groups, tab]);
  const current = visible.find((g) => g.id === currentId) ?? visible[0] ?? null;
  const saved = useMemo(() => keptByCopy(groups, marked), [groups, marked]);

  const dests = useMemo(() => destinations(groups, marked), [groups, marked]);

  const minBytes = useMemo(() => {
    if (minSize !== "custom") return minSize;
    const kb = Number.parseInt(customKb, 10);
    return Number.isFinite(kb) && kb > 0 ? kb * 1024 : 0;
  }, [minSize, customKb]);

  const wantsImages = includesImages(kinds);
  const scanSimilar = similar && wantsImages;

  async function addFolders() {
    try {
      const picked = await open({ directory: true, multiple: true, title: "Carpetas a analizar" });
      if (picked) setFolders((prev) => [...new Set([...prev, ...picked])]);
    } catch (e) {
      setError(errorText(e));
    }
  }

  function toggleKind(k: FileKind) {
    setKinds((prev) => {
      const next = new Set(prev);
      if (!next.delete(k)) next.add(k);
      return next;
    });
  }

  function showResults(next: ResultsData | null) {
    setResults(next);
    setMarked(new Set());
    setEmptied(new Set());
  }

  /** Quita de la ventana todo lo del último análisis. */
  function resetResults() {
    setError(null);
    setSummary(null);
    setRemoved(null);
    showResults(null);
    setCurrentId(null);
    setTab("all");
  }

  /** «Limpiar todo»: como al abrir la app, salvo la configuración. */
  async function clearAll() {
    try {
      await clearResults();
      setFolders([]);
      setChoices([]);
      resetResults();
    } catch (e) {
      setError(errorText(e));
    }
  }

  async function scan() {
    resetResults();
    setCancelling(false);
    setProgress(NO_PROGRESS);
    setActivity("scanning");
    try {
      const result = await startScan(
        { roots: folders, kinds: [...kinds], minSize: minBytes, similarity: scanSimilar ? level : null },
        (e) => {
          if (e.event === "phase") setProgress({ ...NO_PROGRESS, phase: e.data.name });
          else if (e.event === "begin") setProgress((p) => ({ ...p, total: e.data.total }));
          else if (e.event === "update") setProgress((p) => ({ ...p, ...e.data }));
        },
      );
      setSummary(result);
      showResults(result.results);
    } catch (e) {
      setError(errorText(e));
    } finally {
      setActivity("idle");
    }
  }

  async function cancel() {
    setCancelling(true);
    try {
      await cancelScan();
    } catch (e) {
      setError(errorText(e));
    }
  }

  // Bloqueo de seguridad: marcar el último archivo que quedaba de un grupo no
  // se aplica hasta que se confirma.
  function toggle(id: number) {
    const next = new Set(marked);
    if (!next.delete(id)) next.add(id);
    const full = fullyMarked(groups, next);
    const unconfirmed = [...full].filter((g) => !emptied.has(g));
    if (unconfirmed.length > 0) {
      setPending({ marked: next, groups: full });
    } else {
      setMarked(next);
      setEmptied(full); // si un grupo deja de estar vacío, su permiso caduca
    }
  }

  function acceptPending() {
    if (!pending) return;
    setMarked(pending.marked);
    setEmptied(pending.groups);
    setPending(null);
  }

  async function applyRule(rule: KeepRule) {
    try {
      setMarked(new Set(await autoSelect(rule, tab === "all" ? null : tab)));
      setEmptied(new Set());
    } catch (e) {
      setError(errorText(e));
    }
  }

  function clearSelection() {
    setMarked(new Set());
    setEmptied(new Set());
  }

  async function askRemoval() {
    setError(null);
    setRemovalError(null);
    setProblems({});
    try {
      const needed = dests.some((d) => d.root !== null);
      const suggested = needed ? await suggestQuarantines([...marked]) : [];
      // Lo que el usuario ya eligió para una unidad se mantiene.
      setChoices((prev) => suggested.map((s) => prev.find((c) => c.root === s.root) ?? s));
      setConfirmRemoval(true);
    } catch (e) {
      setError(errorText(e));
    }
  }

  async function remove() {
    setRemovalError(null);
    setRemoved(null);
    // Síncrono: desmonta los reproductores, que sueltan sus archivos, antes de
    // moverlos. Si no, WebView2 podría estar leyendo alguno.
    flushSync(() => setActivity("removing"));
    try {
      const result = await removeFiles([...marked], [...emptied], choices);
      setRemoved(result);
      showResults(result.results);
      setConfirmRemoval(false);
    } catch (e) {
      setRemovalError(errorText(e)); // el diálogo sigue abierto para corregirlo
    } finally {
      setActivity("idle");
    }
  }

  async function openFolder(index: number) {
    try {
      await openQuarantine(index);
    } catch (e) {
      setError(errorText(e));
    }
  }

  const total = { count: marked.size, bytes: dests.reduce((sum, d) => sum + d.bytes, 0) };

  return (
    <div className="flex min-h-screen flex-col">
      <header className="border-b border-slate-800">
        <div className={`${CONTAINER} flex items-center gap-3 py-4`}>
          <div className="flex items-baseline gap-2">
            <span className="text-lg font-semibold text-slate-100">Duplicados</span>
            <BrandTag />
          </div>
          <div className="text-sm text-slate-500">Archivos repetidos y fotos similares · nada se borra de forma permanente</div>
        </div>
      </header>

      <main className={`${CONTAINER} flex-1 space-y-8 py-6`}>
        <FolderPicker
          folders={folders}
          disabled={busy}
          onAdd={addFolders}
          onRemove={(f) => setFolders((prev) => prev.filter((x) => x !== f))}
          onClear={clearAll}
        />

        <ScanConfig
          kinds={kinds}
          minSize={minSize}
          customKb={customKb}
          similar={similar}
          level={level}
          disabled={busy}
          onToggleKind={toggleKind}
          onMinSize={setMinSize}
          onCustomKb={setCustomKb}
          onSimilar={setSimilar}
          onLevel={setLevel}
        />

        <section className="space-y-4">
          <h2 className="text-sm font-semibold tracking-wide text-slate-400 uppercase">3 · Análisis y resultados</h2>
          <div className="flex flex-wrap items-center gap-3">
            <button
              onClick={scan}
              disabled={folders.length === 0 || busy}
              className="rounded-md bg-sky-500 px-5 py-2 text-sm font-semibold text-slate-950 hover:bg-sky-400 disabled:cursor-not-allowed disabled:bg-slate-700 disabled:text-slate-400"
            >
              {summary ? "Analizar de nuevo" : "Analizar"}
            </button>
            {folders.length === 0 && <span className="text-sm text-slate-500">Elige al menos una carpeta.</span>}
          </div>

          {error && (
            <div className="flex items-start gap-3 rounded-lg border border-rose-500/30 bg-rose-500/10 px-4 py-3 text-sm text-rose-200">
              <span className="flex-1">{error}</span>
              <button onClick={() => setError(null)} className="text-rose-300 hover:text-rose-100" aria-label="Cerrar">
                ✕
              </button>
            </div>
          )}

          {activity === "scanning" && (
            <ProgressCard progress={progress} similar={scanSimilar} cancelling={cancelling} onCancel={cancel} />
          )}

          {removed && (
            <RemovalCard summary={removed} onOpen={openFolder} onClose={() => setRemoved(null)} />
          )}
          {removed && <ErrorList title="No se pudieron mover" errors={removed.errors} total={removed.errorTotal} />}

          {summary && (
            <>
              {summary.cancelled && (
                <p className="text-sm text-amber-300">
                  Análisis cancelado: solo se muestran los grupos que se alcanzaron a verificar.
                </p>
              )}
              <ScanNotes summary={summary} />
              <ErrorList title="No se pudieron analizar" errors={summary.errors} total={summary.errorTotal} />
            </>
          )}

          {results && results.groups.length === 0 && !summary?.cancelled && (
            <p className="rounded-xl border border-slate-800 bg-slate-900 p-6 text-center text-sm text-slate-400">
              {removed ? "No quedan grupos por revisar." : "No se encontraron duplicados."}
            </p>
          )}
          {results && results.groups.length > 0 && (
            <Results
              results={results}
              visible={visible}
              tab={tab}
              current={current}
              marked={marked}
              saved={saved}
              emptied={emptied}
              removeLabel={`${actionLabel(dests)} (${describe(total)})`}
              disabled={busy}
              onTab={setTab}
              onGroup={setCurrentId}
              onToggle={toggle}
              onRule={applyRule}
              onClear={clearSelection}
              onRemove={askRemoval}
            />
          )}
        </section>
      </main>

      <AppFooter />

      {pending && (
        <ConfirmDialog
          title="¿Quitar todos los archivos del grupo?"
          confirmLabel="Marcar todos"
          onConfirm={acceptPending}
          onCancel={() => setPending(null)}
        >
          <p>Es el último archivo del grupo que quedaba sin marcar. Si lo marcas, no se conservará ninguna copia.</p>
        </ConfirmDialog>
      )}
      {confirmRemoval && (
        <ConfirmDialog
          title={actionLabel(dests)}
          confirmLabel={activity === "removing" ? "Moviendo…" : `Mover ${plural(marked.size, "archivo")}`}
          busy={activity === "removing"}
          blocked={choices.some((c) => problems[c.root] !== null)}
          onConfirm={remove}
          onCancel={() => setConfirmRemoval(false)}
        >
          {dests.map((d) => {
            if (d.root === null) {
              return (
                <p key="papelera">
                  <b>{describe(d)}</b> a la Papelera de reciclaje. Podrás restaurarlos desde ahí.
                </p>
              );
            }
            const choice = choices.find((c) => c.root === d.root);
            return (
              choice && (
                <QuarantineForm
                  key={d.root}
                  dest={d}
                  choice={choice}
                  problem={problems[choice.root]}
                  disabled={activity === "removing"}
                  onChange={(next) => setChoices((prev) => prev.map((c) => (c.root === next.root ? next : c)))}
                  onChecked={setProblem}
                />
              )
            );
          })}
          {emptied.size > 0 && (
            <p className="text-rose-300">Atención: {plural(emptied.size, "grupo")} sin ninguna copia conservada.</p>
          )}
          {removalError && (
            <p role="alert" className="text-rose-300">
              {removalError}
            </p>
          )}
        </ConfirmDialog>
      )}
    </div>
  );
}
