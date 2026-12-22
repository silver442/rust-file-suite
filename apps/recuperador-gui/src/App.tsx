import { useCallback, useEffect, useMemo, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import {
  type Mode,
  type NtfsListing,
  type RecoverySummary,
  type SystemInfo,
  cancelRecovery,
  checkDestination,
  errorText,
  getVolumes,
  listNtfsDeleted,
  openOutputFolder,
  startRecovery,
} from "./api";
import { driveOf } from "./format";
import { AdminBanner } from "./components/AdminBanner";
import { AppFooter, BrandTag, CONTAINER } from "./components/Brand";
import { MODES, ScanConfig, type DestStatus } from "./components/ScanConfig";
import { NtfsTable } from "./components/NtfsTable";
import { type Progress, ProgressCard, SummaryCard } from "./components/RunPanel";
import { VolumePicker } from "./components/VolumePicker";

type Phase = "idle" | "listing" | "running";

export default function App() {
  const [sys, setSys] = useState<SystemInfo | null>(null);
  const [loadingVolumes, setLoadingVolumes] = useState(false);
  const [source, setSource] = useState<string | null>(null);

  const [mode, setMode] = useState<Mode>("ntfs");
  const [types, setTypes] = useState<Set<string>>(new Set(["jpg", "png", "mp4"]));
  const [minSize, setMinSize] = useState<number | "custom">(50 * 1024);
  const [customKb, setCustomKb] = useState("100");
  const [dryRun, setDryRun] = useState(false);
  const [outDir, setOutDir] = useState<string | null>(null);
  const [dest, setDest] = useState<DestStatus>({ state: "none" });

  const [phase, setPhase] = useState<Phase>("idle");
  const [progress, setProgress] = useState<Progress>({ done: 0, total: null, items: 0 });
  const [cancelling, setCancelling] = useState(false);
  const [summary, setSummary] = useState<RecoverySummary | null>(null);
  const [listing, setListing] = useState<NtfsListing | null>(null);
  const [filter, setFilter] = useState("");
  const [onlyIntact, setOnlyIntact] = useState(false);
  const [selected, setSelected] = useState<Set<number>>(new Set());
  const [error, setError] = useState<string | null>(null);

  const busy = phase !== "idle";
  const volume = sys?.volumes.find((v) => v.letter === source) ?? null;
  const isNtfs = volume?.fileSystem.toUpperCase() === "NTFS";

  const refresh = useCallback(async () => {
    setLoadingVolumes(true);
    try {
      setSys(await getVolumes());
    } catch (e) {
      setError(errorText(e));
    } finally {
      setLoadingVolumes(false);
    }
  }, []);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  // Al cambiar de unidad, los resultados anteriores ya no aplican, y los
  // modos que dependen de NTFS se desactivan si la unidad no lo es.
  function selectSource(letter: string) {
    setSource(letter);
    setListing(null);
    setSelected(new Set());
    setSummary(null);
    const fs = sys?.volumes.find((v) => v.letter === letter)?.fileSystem.toUpperCase();
    if (fs !== "NTFS" && MODES.find((m) => m.id === mode)?.needsNtfs) setMode("carveFull");
  }

  // Regla 2 en la UI: comparación inmediata por letra y, después, la misma
  // validación del motor (letra + disco físico). El backend la repite al iniciar.
  useEffect(() => {
    if (!source || !outDir) {
      setDest({ state: "none" });
      return;
    }
    if (driveOf(outDir) === source) {
      setDest({ state: "blocked", reason: `El destino está en la misma unidad (${source}) que el origen.` });
      return;
    }
    let stale = false;
    setDest({ state: "checking" });
    checkDestination(source, outDir)
      .then(() => !stale && setDest({ state: "ok" }))
      .catch((e) => !stale && setDest({ state: "blocked", reason: errorText(e) }));
    return () => {
      stale = true;
    };
  }, [source, outDir]);

  const minBytes = useMemo(() => {
    if (minSize !== "custom") return minSize;
    const kb = Number.parseInt(customKb, 10);
    return Number.isFinite(kb) && kb > 0 ? kb * 1024 : 0;
  }, [minSize, customKb]);

  async function pickDir() {
    const dir = await open({ directory: true, multiple: false, title: "Carpeta para los archivos recuperados" });
    if (typeof dir === "string") setOutDir(dir);
  }

  function toggleType(t: string) {
    setTypes((prev) => {
      const next = new Set(prev);
      if (next.has(t)) next.delete(t);
      else next.add(t);
      return next;
    });
  }

  async function listDeleted() {
    if (!source) return;
    setError(null);
    setSummary(null);
    setPhase("listing");
    try {
      setListing(await listNtfsDeleted(source));
      setSelected(new Set());
    } catch (e) {
      setError(errorText(e));
    } finally {
      setPhase("idle");
    }
  }

  async function start() {
    if (!source || !outDir || dest.state !== "ok") return;
    setError(null);
    setSummary(null);
    setCancelling(false);
    setProgress({ done: 0, total: null, items: 0 });
    setPhase("running");
    try {
      const result = await startRecovery(
        {
          source,
          outDir,
          mode,
          types: [...types],
          minSize: minBytes,
          dryRun,
          // En NTFS: con filas marcadas se extraen exactamente esas; si no,
          // los filtros de la tabla (más tipos y tamaño mínimo).
          ...(ntfsSelection
            ? { selectedRecords: [...selected] }
            : mode === "ntfs" && listing
              ? { pathFilter: filter, onlyIntact }
              : {}),
        },
        (e) => {
          if (e.event === "begin") setProgress({ done: 0, total: e.data.total, items: 0 });
          else if (e.event === "update") setProgress(e.data);
        },
      );
      setSummary(result);
    } catch (e) {
      setError(errorText(e));
    } finally {
      setPhase("idle");
    }
  }

  async function cancel() {
    setCancelling(true);
    try {
      await cancelRecovery();
    } catch (e) {
      setError(errorText(e));
    }
  }

  async function openFolder() {
    try {
      await openOutputFolder();
    } catch (e) {
      setError(errorText(e));
    }
  }

  const ntfsSelection = mode === "ntfs" && !!listing && selected.size > 0;
  const adminNeeded = !!sys && !sys.elevated && volume?.kind === "fixed";
  const canStart = !!source && !!outDir && dest.state === "ok" && !busy;
  const startHint = !source
    ? "Elige una unidad de origen."
    : !outDir
      ? "Elige una carpeta destino."
      : dest.state === "blocked"
        ? "El destino no puede estar en la unidad de origen."
        : dest.state === "checking"
          ? "Comprobando el destino…"
          : null;

  return (
    <div className="flex min-h-screen flex-col">
      {sys && !sys.elevated && <AdminBanner needed={adminNeeded} />}

      <header className="border-b border-slate-800">
        <div className={`${CONTAINER} flex items-center gap-3 py-4`}>
          <div className="flex items-baseline gap-2">
            <span className="text-lg font-semibold text-slate-100">Recuperador</span>
            <BrandTag />
          </div>
          <div className="text-sm text-slate-500">Archivos borrados · solo lectura en el origen</div>
          {sys?.elevated && (
            <span className="ml-auto rounded bg-emerald-500/15 px-2 py-0.5 text-xs text-emerald-300">Administrador</span>
          )}
        </div>
      </header>

      <main className={`${CONTAINER} flex-1 space-y-8 py-6`}>
        <VolumePicker
          volumes={sys?.volumes ?? null}
          selected={source}
          loading={loadingVolumes}
          disabled={busy}
          onSelect={selectSource}
          onRefresh={refresh}
        />

        <ScanConfig
          isNtfs={isNtfs}
          mode={mode}
          types={types}
          minSize={minSize}
          customKb={customKb}
          dryRun={dryRun}
          outDir={outDir}
          dest={dest}
          disabled={busy}
          onMode={setMode}
          onToggleType={toggleType}
          onMinSize={setMinSize}
          onCustomKb={setCustomKb}
          onDryRun={setDryRun}
          onPickDir={pickDir}
        />

        <section className="space-y-4">
          <h2 className="text-sm font-semibold tracking-wide text-slate-400 uppercase">3 · Ejecución</h2>
          <div className="flex flex-wrap items-center gap-3">
            {mode === "ntfs" && (
              <button
                onClick={listDeleted}
                disabled={!source || !isNtfs || busy}
                className="rounded-md border border-slate-700 px-4 py-2 text-sm font-medium hover:border-slate-500 disabled:opacity-40"
              >
                {phase === "listing" ? "Leyendo la $MFT…" : "Listar borrados"}
              </button>
            )}
            <button
              onClick={start}
              disabled={!canStart}
              className="rounded-md bg-sky-500 px-5 py-2 text-sm font-semibold text-slate-950 hover:bg-sky-400 disabled:cursor-not-allowed disabled:bg-slate-700 disabled:text-slate-400"
            >
              {dryRun ? "Iniciar simulacro" : "Iniciar recuperación"}
              {ntfsSelection && ` (${selected.size})`}
            </button>
            {startHint && !busy && <span className="text-sm text-slate-500">{startHint}</span>}
          </div>

          {error && (
            <div className="flex items-start gap-3 rounded-lg border border-rose-500/30 bg-rose-500/10 px-4 py-3 text-sm text-rose-200">
              <span className="flex-1">{error}</span>
              <button onClick={() => setError(null)} className="text-rose-300 hover:text-rose-100" aria-label="Cerrar">
                ✕
              </button>
            </div>
          )}

          {phase === "running" && <ProgressCard progress={progress} cancelling={cancelling} onCancel={cancel} />}
          {summary && phase !== "running" && (
            <SummaryCard summary={summary} onOpenFolder={openFolder} onClose={() => setSummary(null)} />
          )}
          {mode === "ntfs" && listing && (
            <NtfsTable
              listing={listing}
              filter={filter}
              onlyIntact={onlyIntact}
              selected={selected}
              onFilter={setFilter}
              onOnlyIntact={setOnlyIntact}
              onSelected={setSelected}
            />
          )}
        </section>
      </main>

      <AppFooter />
    </div>
  );
}
