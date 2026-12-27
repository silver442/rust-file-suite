import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { flushSync } from "react-dom";
import { TauriEvent, listen } from "@tauri-apps/api/event";
import {
  type Batch,
  type Folder,
  type Item,
  type ItemId,
  type Meta,
  type OnProgress,
  type Outcome,
  type Plan,
  type PresetId,
  type Recipe,
  applyPlan,
  cancelOperation,
  closeFolder,
  errorText,
  loadMetadata,
  openDropped,
  pickFolder,
  previewNames,
  reloadFolder,
  resumeBatch,
  startup,
  undoBatch,
} from "./api";
import { plural } from "./format";
import { type Config, fromRecipe, needsMetadata, toRecipe } from "./recipe";
import { NO_ROWS, type Rows, type SortKey, freshRows, remapRows, sortItems, sortNeedsMetadata, splitName } from "./rows";
import { ActionBar, type Counts, type Operation, type Progress, ProgressBar } from "./components/ActionBar";
import { InterruptedBanner, type OperationKind, PatternBanner, type Result, ResultCard } from "./components/Banners";
import { AppFooter, BrandTag, CONTAINER } from "./components/Brand";
import { ConfirmDialog } from "./components/ConfirmDialog";
import { FolderBar } from "./components/FolderBar";
import { HistoryDialog } from "./components/HistoryDialog";
import { NameConfig } from "./components/NameConfig";
import { NamesTable, type Sorted, type TableHandle } from "./components/NamesTable";
import { BUTTON, HEADING, Notice } from "./components/ui";

const NO_PROGRESS: Progress = { done: 0, total: null, items: 0 };
/** Espera tras el último cambio antes de recalcular los nombres. */
const PREVIEW_DELAY_MS = 120;

/** Todo lo que determina los nombres. Se compara por identidad. */
interface Inputs {
  folder: Folder;
  rows: Rows;
  config: Config;
}

type Planned = { inputs: Inputs; plan: Plan } | { inputs: Inputs; error: string };

export default function App() {
  const [presets, setPresets] = useState<Record<PresetId, Recipe> | null>(null);
  const [history, setHistory] = useState<Batch[]>([]);
  const [folder, setFolder] = useState<Folder | null>(null);
  const [rows, setRows] = useState<Rows>(NO_ROWS);
  const [config, setConfig] = useState<Config | null>(null);
  const [sorted, setSorted] = useState<Sorted | null>(null);
  const [meta, setMeta] = useState<ReadonlyMap<ItemId, Meta> | null>(null);
  const [reading, setReading] = useState<Progress | null>(null);
  const [planned, setPlanned] = useState<Planned | null>(null);
  const [ignored, setIgnored] = useState(false);

  const [opening, setOpening] = useState(false);
  const [operation, setOperation] = useState<Operation | null>(null);
  const [progress, setProgress] = useState<Progress>(NO_PROGRESS);
  const [cancelling, setCancelling] = useState(false);

  const [error, setError] = useState<string | null>(null);
  const [result, setResult] = useState<Result | null>(null);
  const [postponed, setPostponed] = useState<ReadonlySet<string>>(new Set());
  const [showHistory, setShowHistory] = useState(false);
  const [confirmUndo, setConfirmUndo] = useState<Batch | null>(null);
  const [hovering, setHovering] = useState(false);
  const table = useRef<TableHandle>(null);

  const running = operation !== null;
  const busy = running || opening;

  // --- Carpeta -------------------------------------------------------------

  /** Muestra una lectura nueva de la carpeta: sus ids no son los de antes. */
  const show = useCallback((next: Folder | null, nextRows: Rows) => {
    setFolder(next);
    setRows(nextRows);
    setMeta(null);
    setPlanned(null);
  }, []);

  const showFresh = useCallback(
    (next: Folder) => {
      show(next, freshRows(next, true));
      setSorted({ key: "name", desc: false });
      setIgnored(false);
    },
    [show],
  );

  const openWith = useCallback(
    async (read: () => Promise<Folder | null>, onOpen: (f: Folder) => void) => {
      setOpening(true);
      setError(null);
      try {
        const next = await read();
        if (next) {
          setResult(null);
          onOpen(next);
        }
      } catch (e) {
        setError(errorText(e));
      } finally {
        setOpening(false);
      }
    },
    [],
  );

  async function clear() {
    try {
      await closeFolder();
      show(null, NO_ROWS);
      setResult(null);
      setError(null);
    } catch (e) {
      setError(errorText(e));
    }
  }

  // --- Arranque y avisos de la ventana ---------------------------------------

  useEffect(() => {
    startup()
      .then((s) => {
        setPresets(s.presets);
        setConfig(fromRecipe(s.presets.carpetaContador));
        setHistory(s.history);
      })
      .catch((e) => setError(errorText(e)));
  }, []);

  useEffect(() => {
    // Las rutas de estos eventos no se usan: la carpeta soltada la guarda y la
    // abre el backend.
    const listeners = [
      listen(TauriEvent.DRAG_ENTER, () => setHovering(true)),
      listen(TauriEvent.DRAG_LEAVE, () => setHovering(false)),
      listen(TauriEvent.DRAG_DROP, () => setHovering(false)),
      listen("folder-dropped", () => openWith(openDropped, showFresh)),
      listen("close-blocked", () => setError("Hay una operación en curso: espera a que termine o cancélala antes de cerrar.")),
    ];
    return () => listeners.forEach((l) => void l.then((stop) => stop()));
  }, [openWith, showFresh]);

  // --- Vista previa -----------------------------------------------------------

  const reads = useRef<{ folder: Folder; data: Promise<ReadonlyMap<ItemId, Meta>> } | null>(null);

  /** Abre las imágenes una sola vez por lectura de la carpeta. */
  const ensureMeta = useCallback((of: Folder) => {
    if (reads.current?.folder === of) return reads.current.data;
    const data = loadMetadata((e) => {
      if (e.event === "begin") setReading({ ...NO_PROGRESS, total: e.data.total });
      else if (e.event === "update") setReading(e.data);
    })
      .then((list) => {
        const map = new Map(list.map((m) => [m.id, m]));
        if (reads.current?.folder === of) setMeta(map);
        return map;
      })
      .catch((e) => {
        reads.current = null; // para poder reintentarlo
        throw e;
      })
      .finally(() => setReading(null));
    reads.current = { folder: of, data };
    return data;
  }, []);

  const inputs = useMemo<Inputs | null>(
    () => (folder && config ? { folder, rows, config } : null),
    [folder, rows, config],
  );
  const latest = useRef(inputs);
  /** Los cálculos van de uno en uno: el backend solo recuerda el último plan, y
   *  tiene que ser el que se muestra. */
  const queue = useRef(Promise.resolve());

  useEffect(() => {
    latest.current = running ? null : inputs;
    if (!inputs || running) return;
    const timer = setTimeout(() => {
      queue.current = queue.current.then(async () => {
        if (latest.current !== inputs) return; // ya hay un cambio posterior
        const { rows, config, folder } = inputs;
        const selection = rows.order
          .filter((id) => rows.checked.has(id))
          .map((id) => ({ id, overrideStem: rows.overrides.get(id) ?? null }));
        let next: Planned;
        try {
          if (needsMetadata(config)) await ensureMeta(folder);
          next = { inputs, plan: await previewNames(selection, toRecipe(config), config) };
        } catch (e) {
          next = { inputs, error: errorText(e) };
        }
        if (latest.current === inputs) setPlanned(next);
      });
    }, PREVIEW_DELAY_MS);
    return () => clearTimeout(timer);
  }, [inputs, running, ensureMeta]);

  const fresh = planned !== null && planned.inputs === inputs;
  const plan = planned && "plan" in planned ? planned.plan : null;
  const planError = planned && "error" in planned ? planned.error : null;
  const items = useMemo(() => new Map<ItemId, Item>(folder?.items.map((i) => [i.id, i])), [folder]);
  const plannedItems = useMemo(() => new Map(plan?.items.map((i) => [i.id, i])), [plan]);
  const problems = useMemo(
    () => plan?.items.filter((i) => i.status.kind === "conflict" || i.status.kind === "invalid") ?? [],
    [plan],
  );
  const counts: Counts = {
    total: rows.order.length,
    checked: rows.checked.size,
    moves: plan?.moves ?? 0,
    conflicts: problems.filter((i) => i.status.kind === "conflict").length,
    invalid: problems.filter((i) => i.status.kind === "invalid").length,
  };
  const first = plan?.items.find((i) => !rows.overrides.has(i.id));

  // --- Tabla y plantilla -------------------------------------------------------

  async function sort(key: SortKey) {
    if (!folder) return;
    const desc = sorted?.key === key && !sorted.desc;
    try {
      const data = sortNeedsMetadata(key) ? await ensureMeta(folder) : null;
      const order = sortItems(folder.items, key, data);
      if (desc) order.reverse();
      setRows((r) => ({ ...r, order }));
      setSorted({ key, desc });
    } catch (e) {
      setError(errorText(e));
    }
  }

  function check(ids: ItemId[], on: boolean) {
    setRows((r) => {
      const checked = new Set(r.checked);
      ids.forEach((id) => (on ? checked.add(id) : checked.delete(id)));
      return { ...r, checked };
    });
  }

  function override(id: ItemId, stem: string | null) {
    setRows((r) => {
      const overrides = new Map(r.overrides);
      if (stem === null) overrides.delete(id);
      else overrides.set(id, stem);
      // Escribir un nombre es querer usarlo.
      return { ...r, overrides, checked: stem === null ? r.checked : new Set(r.checked).add(id) };
    });
  }

  function continuePattern() {
    const s = folder?.suggestion;
    if (!s || !config) return;
    setConfig(fromRecipe(s.recipe, config));
    setRows((r) => ({ ...r, checked: new Set(s.pending) }));
    setIgnored(true);
  }

  // --- Operaciones ----------------------------------------------------------------

  async function run(
    kind: OperationKind,
    files: number | null,
    path: string,
    action: (onProgress: OnProgress) => Promise<Outcome>,
  ) {
    const opened = folder;
    // Síncrono: desmonta los reproductores, que quitan su `src` y sueltan el
    // archivo, antes de renombrar nada. Si no, Windows daría el error 32.
    flushSync(() => {
      setOperation({ kind, files });
      setProgress(NO_PROGRESS);
      setCancelling(false);
      setError(null);
      setResult(null);
      setShowHistory(false);
      setConfirmUndo(null);
    });
    try {
      const outcome = await action((e) => {
        if (e.event === "begin") setProgress({ ...NO_PROGRESS, total: e.data.total });
        else if (e.event === "update") setProgress(e.data);
      });
      setResult({ kind, outcome });
      setHistory(outcome.history);
      if (outcome.folder.kind === "closed") show(null, NO_ROWS);
      else if (outcome.folder.kind === "updated" && opened) {
        const view = outcome.folder.view;
        if (outcome.kind !== "done" || path !== opened.path) {
          show(view, remapRows(rows, opened, view));
        } else if (kind === "undo") {
          showFresh(view);
        } else {
          // Todo hecho: sin nada marcado, un segundo clic no renombra otra vez.
          show(view, freshRows(view, false));
          setSorted({ key: "name", desc: false });
          setIgnored(false);
          setConfig((c) => c && { ...c, start: 1, starts: {} });
        }
      }
    } catch (e) {
      setError(errorText(e));
    } finally {
      setOperation(null);
    }
  }

  function apply() {
    if (!plan || !fresh || !folder) return;
    void run("apply", plan.moves, folder.path, (onProgress) => applyPlan(plan.planId, onProgress));
  }

  const undo = (b: Batch) =>
    run("undo", b.interrupted ? null : b.files, b.folder, (onProgress) => undoBatch(b.id, onProgress));
  const resume = (b: Batch) => run("resume", null, b.folder, (onProgress) => resumeBatch(b.id, onProgress));

  async function cancel() {
    setCancelling(true);
    try {
      await cancelOperation();
    } catch (e) {
      setError(errorText(e));
    }
  }

  const lastBatch = history.find((b) => b.canUndo && !b.isUndo && !b.interrupted) ?? null;
  const interrupted = history.filter((b) => b.interrupted && !postponed.has(b.id));

  function undoLast() {
    if (!lastBatch) return;
    // Si no es la carpeta que se está viendo, se pregunta antes.
    if (lastBatch.folder === folder?.path) void undo(lastBatch);
    else setConfirmUndo(lastBatch);
  }

  // En la barra fija del pie: se ven sin importar dónde esté el desplazamiento.
  const messages = (error || result) && (
    <div className="mb-3 space-y-3">
      {error && (
        <Notice tone="bad" onClose={() => setError(null)}>
          {error}
        </Notice>
      )}
      {result && (
        <ResultCard
          result={result}
          onUndo={result.kind !== "undo" && result.outcome.kind === "done" && lastBatch ? () => undo(lastBatch) : null}
          onClose={() => setResult(null)}
        />
      )}
    </div>
  );

  return (
    <div className="flex min-h-screen flex-col">
      <header className="border-b border-slate-800">
        <div className={`${CONTAINER} flex flex-wrap items-center gap-3 py-4`}>
          <div className="flex items-baseline gap-2">
            <span className="text-lg font-semibold text-slate-100">Renombrador</span>
            <BrandTag />
          </div>
          <div className="text-sm text-slate-500">Nombres ordenados en bloque · nunca sobrescribe y siempre se puede deshacer</div>
          <div className="ml-auto flex gap-2">
            <button
              onClick={undoLast}
              disabled={busy || !lastBatch}
              title={lastBatch ? `${plural(lastBatch.files, "archivo")} en ${lastBatch.folder} (${lastBatch.date})` : undefined}
              className={BUTTON}
            >
              ↶ Deshacer último lote
            </button>
            <button onClick={() => setShowHistory(true)} disabled={busy} className={BUTTON}>
              Historial
            </button>
          </div>
        </div>
      </header>

      <main className={`${CONTAINER} flex-1 space-y-8 py-6`}>
        {interrupted.length > 0 && (
          <div className="space-y-3">
            {interrupted.map((b) => (
              <InterruptedBanner
                key={b.id}
                batch={b}
                disabled={busy}
                onResume={() => resume(b)}
                onRevert={() => undo(b)}
                onLater={() => setPostponed((prev) => new Set(prev).add(b.id))}
              />
            ))}
          </div>
        )}

        <FolderBar
          folder={folder}
          disabled={busy || !config}
          onPick={() => openWith(pickFolder, showFresh)}
          onReload={() => openWith(reloadFolder, (next) => (folder ? show(next, remapRows(rows, folder, next)) : showFresh(next)))}
          onClear={clear}
        />

        {folder && config && (
          <>
            {folder.suggestion && !ignored && (
              <PatternBanner
                suggestion={folder.suggestion}
                disabled={busy}
                onContinue={continuePattern}
                onIgnore={() => setIgnored(true)}
              />
            )}
            <NameConfig
              config={config}
              example={first ? splitName(first.to)[0] : null}
              error={planError}
              disabled={busy}
              onChange={(patch) => setConfig((c) => c && { ...c, ...patch })}
              onPreset={(id) => presets && setConfig(fromRecipe(presets[id], config))}
            />

            <section className="space-y-4">
              <h2 className={HEADING}>3 · Antes → Después</h2>
              {folder.errors.length > 0 && (
                <Notice tone="warn">
                  {folder.errors.map((e, i) => (
                    <p key={i} className="break-all">
                      <span className="font-mono">{e.name}</span> — {e.message}
                    </p>
                  ))}
                </Notice>
              )}
              {reading && (
                <p role="status" className="text-sm text-sky-300">
                  Leyendo fechas y orientación… {reading.items} de {reading.total ?? "…"}
                </p>
              )}
              <NamesTable
                ref={table}
                items={items}
                rows={rows}
                planned={plannedItems}
                meta={meta}
                sorted={sorted}
                stale={!fresh}
                disabled={busy}
                onSort={sort}
                onOrder={(order) => {
                  setRows((r) => ({ ...r, order }));
                  setSorted(null);
                }}
                onCheck={check}
                onOverride={override}
              />
            </section>
          </>
        )}
      </main>

      {folder && config ? (
        <ActionBar
          messages={messages}
          counts={counts}
          fresh={fresh && !opening}
          operation={operation}
          progress={progress}
          cancelling={cancelling}
          onCancel={cancel}
          onApply={apply}
          onReveal={() => problems[0] && table.current?.reveal(problems[0].id)}
        />
      ) : (
        (operation || messages) && (
          <div className="sticky bottom-0 border-t border-slate-800 bg-slate-950/95">
            <div className={`${CONTAINER} py-3`}>
              {messages}
              {operation && (
                <ProgressBar operation={operation} progress={progress} cancelling={cancelling} onCancel={cancel} />
              )}
            </div>
          </div>
        )
      )}
      <AppFooter />

      {hovering && (
        <div className="pointer-events-none fixed inset-3 z-50 flex items-center justify-center rounded-2xl border-2 border-dashed border-sky-400 bg-slate-950/85 text-lg font-medium text-sky-200">
          Suelta la carpeta para abrirla
        </div>
      )}
      {showHistory && (
        <HistoryDialog batches={history} disabled={busy} onUndo={undo} onClose={() => setShowHistory(false)} />
      )}
      {confirmUndo && (
        <ConfirmDialog title="¿Deshacer el último lote?" confirmLabel="Deshacer" onConfirm={() => undo(confirmUndo)} onCancel={() => setConfirmUndo(null)}>
          <p>
            {plural(confirmUndo.files, "archivo")} {confirmUndo.files === 1 ? "volverá" : "volverán"} al nombre que{" "}
            {confirmUndo.files === 1 ? "tenía" : "tenían"} antes del {confirmUndo.date}, en esta carpeta:
          </p>
          <p className="font-mono text-xs break-all text-slate-400">{confirmUndo.folder}</p>
        </ConfirmDialog>
      )}
    </div>
  );
}
