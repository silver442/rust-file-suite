import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { TauriEvent, listen } from "@tauri-apps/api/event";
import {
  type Added,
  type Item,
  type ItemId,
  type OnProgress,
  type Result,
  type Run,
  addDropped,
  cancelOperation,
  clearItems,
  errorText,
  openOutput,
  pickFiles,
  pickFolders,
  pickOutputFolder,
  removeItem,
  runBatch,
  startup,
} from "./api";
import { type Config, DEFAULTS, type DestKind, becomingWebp, problem, toDestination, toOptions, willSkip } from "./config";
import { plural } from "./format";
import { useMetadata } from "./useMetadata";
import { usePreview } from "./usePreview";
import { AddBar } from "./components/AddBar";
import { BrandTag, CONTAINER } from "./components/Brand";
import { ConfirmDialog } from "./components/ConfirmDialog";
import { FilesTable } from "./components/FilesTable";
import { EmptyInspector, Inspector, type View } from "./components/Inspector";
import { type Operation, type Progress, ProgressBar } from "./components/ProgressBar";
import { Results } from "./components/Results";
import { Ribbon } from "./components/Ribbon";
import { Notice } from "./components/ui";

const NO_PROGRESS: Progress = { done: 0, total: null, items: 0 };

/** Lo que conviene contar tras añadir; `null` si entró todo sin más. */
function summary(added: Added): string[] | null {
  const { duplicates: d, unsupported: u, linksSkipped: l, cloudOnly: c } = added;
  const lines = [
    added.items.length === 0 && d === 0 && "No se encontraron archivos JPG, PNG, WebP ni PDF.",
    d > 0 && `${plural(d, "archivo")} ya ${d === 1 ? "estaba" : "estaban"} en la lista.`,
    u > 0 && `${plural(u, "archivo")} de otros formatos sin añadir.`,
    l > 0 && `${plural(l, "enlace")} sin seguir.`,
    c > 0 && `${plural(c, "archivo")} solo en la nube: ${c === 1 ? "aparece" : "aparecen"} en la lista, pero no se ${c === 1 ? "lee" : "leen"} para no ${c === 1 ? "descargarlo" : "descargarlos"}.`,
  ].filter((line) => line !== false);
  return lines.length > 0 ? lines : null;
}

export default function App() {
  const [ready, setReady] = useState(false);
  const [items, setItems] = useState<Item[]>([]);
  const [selected, setSelected] = useState<ItemId | null>(null);
  const [view, setView] = useState<View>("metadata");
  const [subfolders, setSubfolders] = useState(false);
  const [config, setConfig] = useState<Config>(DEFAULTS);

  const [picking, setPicking] = useState(false);
  const [operation, setOperation] = useState<Operation | null>(null);
  const [progress, setProgress] = useState<Progress>(NO_PROGRESS);
  const [cancelling, setCancelling] = useState(false);

  const [added, setAdded] = useState<Added | null>(null);
  const [run, setRun] = useState<{ run: Run; dest: DestKind; results: ReadonlyMap<ItemId, Result> } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [confirming, setConfirming] = useState(false);
  const [extensionOk, setExtensionOk] = useState(false);
  const [hovering, setHovering] = useState(false);

  const busy = operation !== null || picking || !ready;
  const patch = useCallback((change: Partial<Config>) => setConfig((c) => ({ ...c, ...change })), []);
  const onProgress = useCallback<OnProgress>((e) => {
    if (e.event === "begin") setProgress({ ...NO_PROGRESS, total: e.data.total });
    else if (e.event === "update") setProgress(e.data);
  }, []);

  // --- Lista -------------------------------------------------------------------

  const addWith = useCallback(
    async (read: (onProgress: OnProgress) => Promise<Added | null>) => {
      setError(null);
      setAdded(null);
      setProgress(NO_PROGRESS);
      setCancelling(false);
      setPicking(true);
      try {
        // La barra aparece con el primer aviso: mientras tanto puede estar
        // abierto el diálogo del sistema.
        const next = await read((e) => {
          setOperation((o) => o ?? { kind: "add", files: null });
          onProgress(e);
        });
        if (next) {
          setItems((list) => [...list, ...next.items]);
          setAdded(next);
          // Sus metadatos aparecen sin tener que hacer clic en la fila.
          const [first] = next.items;
          if (first) setSelected(first.id);
        }
      } catch (e) {
        setError(errorText(e));
      } finally {
        setPicking(false);
        setOperation(null);
      }
    },
    [onProgress],
  );

  async function remove(id: ItemId) {
    try {
      await removeItem(id);
      const at = items.findIndex((i) => i.id === id);
      const neighbour = items[at + 1] ?? items[at - 1];
      setItems((list) => list.filter((i) => i.id !== id));
      setSelected((s) => (s === id ? (neighbour?.id ?? null) : s));
    } catch (e) {
      setError(errorText(e));
    }
  }

  async function clear() {
    try {
      await clearItems();
      setItems([]);
      setSelected(null);
      setAdded(null);
      setRun(null);
      setError(null);
    } catch (e) {
      setError(errorText(e));
    }
  }

  // --- Arranque y avisos de la ventana ---------------------------------------

  useEffect(() => {
    startup()
      .then(() => setReady(true))
      .catch((e) => setError(errorText(e)));
  }, []);

  // Al soltar se usa el interruptor tal como esté en ese momento.
  const drop = useRef(() => {});
  drop.current = () => {
    if (busy) setError("Espera a que termine la operación en curso para añadir más archivos.");
    else {
      setOperation({ kind: "add", files: null });
      void addWith((onProgress) => addDropped(subfolders, onProgress));
    }
  };
  useEffect(() => {
    // Las rutas de estos eventos no se usan: lo soltado lo guarda el backend.
    const listeners = [
      listen(TauriEvent.DRAG_ENTER, () => setHovering(true)),
      listen(TauriEvent.DRAG_LEAVE, () => setHovering(false)),
      listen(TauriEvent.DRAG_DROP, () => setHovering(false)),
      listen("files-dropped", () => drop.current()),
      listen("close-blocked", () => setError("Hay una operación en curso: espera a que termine o cancélala antes de cerrar.")),
    ];
    return () => listeners.forEach((l) => void l.then((stop) => stop()));
  }, []);

  // --- Configuración y vista previa ----------------------------------------------

  const options = useMemo(() => toOptions(config), [config]);
  // Con archivos en la lista siempre hay uno elegido.
  const item = items.find((i) => i.id === selected) ?? items[0] ?? null;
  const shown: View = config.mode === "soloMetadatos" ? "metadata" : view;
  const readableId = item && "Ok" in item.content ? item.id : null;
  const metadata = useMetadata(readableId, operation !== null);
  const preview = usePreview(shown === "preview" && !operation ? readableId : null, options);

  async function pickFolder() {
    setPicking(true);
    try {
      const folder = await pickOutputFolder();
      if (folder) patch({ customFolder: folder });
    } catch (e) {
      setError(errorText(e));
    } finally {
      setPicking(false);
    }
  }

  // --- Lote -------------------------------------------------------------------------

  const webp = becomingWebp(items, config).length;
  const skipped = items.filter((i) => willSkip(i, config)).length;
  const files = items.length - skipped;

  function start() {
    if (config.dest === "replace") {
      setExtensionOk(false);
      setConfirming(true);
    } else void execute(false);
  }

  async function execute(allowExtensionChange: boolean) {
    if (!options) return;
    const dest = config.dest;
    setConfirming(false);
    setError(null);
    setAdded(null);
    setRun(null);
    setProgress(NO_PROGRESS);
    setCancelling(false);
    setOperation({ kind: "run", files: items.length });
    try {
      const done = await runBatch(items.map((i) => i.id), options, toDestination(config, allowExtensionChange), onProgress);
      // Al reemplazar, los archivos nuevos ocupan el sitio de los originales en
      // la lista, con otro id.
      const replaced = new Map(done.replaced);
      const current = (id: ItemId) => replaced.get(id)?.id ?? id;
      setItems((list) => list.flatMap((i) => (replaced.has(i.id) ? (replaced.get(i.id) ?? []) : i)));
      setSelected((s) => s && current(s));
      setRun({ run: done, dest, results: new Map(done.results.map((r) => [current(r.id), r])) });
    } catch (e) {
      setError(errorText(e));
    } finally {
      setOperation(null);
    }
  }

  async function cancel() {
    setCancelling(true);
    try {
      await cancelOperation();
    } catch (e) {
      setError(errorText(e));
    }
  }

  // --- Pantalla ------------------------------------------------------------------------

  const lines = added && summary(added);
  const messages = (error || lines || (added && added.errors.length > 0)) && (
    <div className="space-y-2">
      {error && (
        <Notice tone="bad" onClose={() => setError(null)}>
          {error.charAt(0).toUpperCase() + error.slice(1)}
        </Notice>
      )}
      {added && (lines || added.errors.length > 0) && (
        <Notice tone={added.errors.length > 0 ? "warn" : "info"} onClose={() => setAdded(null)}>
          {lines && <p>{lines.join(" ")}</p>}
          {added.errors.length > 0 && (
            <ul className="max-h-32 space-y-1 overflow-auto text-xs">
              {added.errors.map((e, i) => (
                <li key={i} className="break-all">
                  <span className="font-mono">{e.path}</span> — {e.message}
                </li>
              ))}
            </ul>
          )}
        </Notice>
      )}
    </div>
  );
  const noTrash = items.filter((i) => !i.recyclable && !willSkip(i, config)).length;
  const signed = config.allowSigned ? items.filter((i) => i.badges.includes("signed")).length : 0;

  return (
    <div className="flex min-h-screen flex-col overflow-x-clip wide:h-screen wide:overflow-hidden">
      <header className={`${CONTAINER} flex shrink-0 flex-wrap items-baseline gap-x-3 pt-2.5 pb-2`}>
        <span className="text-base font-semibold text-slate-100">Optimizador</span>
        <BrandTag />
        <span className="ml-auto text-xs text-slate-500">Imágenes y PDF más ligeros · revisa y limpia sus metadatos</span>
      </header>

      <Ribbon
        config={config}
        items={items}
        disabled={busy}
        files={files}
        skipped={skipped}
        problem={problem(config)}
        onChange={patch}
        onPickFolder={pickFolder}
        onRun={start}
      />

      {(operation || run || messages) && (
        <div className={`${CONTAINER} relative z-20 shrink-0 space-y-2 pt-2.5`}>
          {operation && <ProgressBar operation={operation} progress={progress} cancelling={cancelling} onCancel={cancel} />}
          {messages}
          {run && (
            <Results
              run={run.run}
              dest={run.dest}
              onOpen={(index) => openOutput(index).catch((e) => setError(errorText(e)))}
              onClose={() => setRun(null)}
            />
          )}
        </div>
      )}

      <main className={`${CONTAINER} grid min-h-0 flex-1 gap-4 py-3 wide:grid-cols-[minmax(0,1.1fr)_minmax(0,1fr)] wide:grid-rows-[minmax(0,1fr)]`}>
        <section aria-label="Archivos" className="flex min-h-0 min-w-0 flex-col gap-2.5">
          <AddBar
            items={items}
            subfolders={subfolders}
            disabled={busy}
            onSubfolders={setSubfolders}
            onFiles={() => addWith(pickFiles)}
            onFolders={() => addWith((onProgress) => pickFolders(subfolders, onProgress))}
            onClear={clear}
          />
          {items.length > 0 && (
            <FilesTable
              items={items}
              results={run?.results ?? NO_RESULTS}
              selected={item?.id ?? null}
              disabled={busy}
              onSelect={setSelected}
              onRemove={remove}
            />
          )}
        </section>
        {item ? (
          <Inspector
            item={item}
            config={config}
            view={shown}
            metadata={metadata}
            preview={preview}
            result={run?.results.get(item.id)}
            blocked={!options}
            running={operation?.kind === "run"}
            onView={setView}
          />
        ) : (
          <EmptyInspector />
        )}
      </main>

      {hovering && (
        <div className="pointer-events-none fixed inset-3 z-50 flex items-center justify-center rounded-2xl border-2 border-dashed border-sky-400 bg-slate-950/85 text-lg font-medium text-sky-200">
          Suelta los archivos o carpetas para añadirlos
        </div>
      )}
      {confirming && (
        <ConfirmDialog
          title="¿Reemplazar los originales?"
          confirmLabel="Reemplazar"
          blocked={webp > 0 && !extensionOk}
          onConfirm={() => execute(webp > 0)}
          onCancel={() => setConfirming(false)}
        >
          <p>
            Cada original que se pueda mejorar <b>se moverá a la Papelera</b> y el archivo nuevo ocupará su sitio. Se procesarán{" "}
            {plural(files, "archivo")}.
          </p>
          {noTrash > 0 && (
            <Notice tone="warn">
              {plural(noTrash, "archivo")} en una unidad sin Papelera (USB o red): no se {noTrash === 1 ? "reemplazará" : "reemplazarán"}.
            </Notice>
          )}
          {signed > 0 && (
            <Notice tone="warn">
              {signed === 1 ? "1 PDF firmado perderá" : `${signed} PDF firmados perderán`} la validez de su firma digital.
            </Notice>
          )}
          {webp > 0 && (
            <label className="flex items-start gap-2 rounded-lg border border-amber-500/30 bg-amber-500/10 px-3 py-2 text-amber-100">
              <input type="checkbox" checked={extensionOk} onChange={(e) => setExtensionOk(e.target.checked)} className="mt-0.5 h-4 w-4 accent-sky-500" />
              <span>
                Entiendo que {webp === 1 ? "1 imagen cambiará" : `${webp} imágenes cambiarán`} su extensión a .webp: los documentos o páginas que
                usen el nombre anterior dejarán de encontrarlas.
              </span>
            </label>
          )}
        </ConfirmDialog>
      )}
    </div>
  );
}

const NO_RESULTS: ReadonlyMap<ItemId, Result> = new Map();
