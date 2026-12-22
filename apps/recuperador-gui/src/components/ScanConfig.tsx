import type { ReactNode } from "react";
import type { Mode } from "../api";

export const MODES: { id: Mode; title: string; hint: string; needsNtfs: boolean }[] = [
  { id: "ntfs", title: "NTFS rápido", hint: "Lee la $MFT: nombres y rutas originales.", needsNtfs: true },
  { id: "carveFree", title: "Carving · espacio libre", hint: "Busca firmas solo en clústeres libres.", needsNtfs: true },
  { id: "carveFull", title: "Carving completo", hint: "Busca firmas en toda la unidad, cualquier sistema.", needsNtfs: false },
];

export const TYPES = ["jpg", "png", "pdf", "mp4"] as const;

const KB = 1024;
export const MIN_SIZES = [
  { label: "50 KB", bytes: 50 * KB },
  { label: "200 KB", bytes: 200 * KB },
  { label: "1 MB", bytes: 1024 * KB },
] as const;

export type DestStatus =
  | { state: "none" }
  | { state: "checking" }
  | { state: "ok" }
  | { state: "blocked"; reason: string };

interface Props {
  isNtfs: boolean;
  mode: Mode;
  types: Set<string>;
  minSize: number | "custom";
  customKb: string;
  dryRun: boolean;
  outDir: string | null;
  dest: DestStatus;
  disabled: boolean;
  onMode: (m: Mode) => void;
  onToggleType: (t: string) => void;
  onMinSize: (v: number | "custom") => void;
  onCustomKb: (v: string) => void;
  onDryRun: (v: boolean) => void;
  onPickDir: () => void;
}

function Label({ children }: { children: ReactNode }) {
  return <div className="mb-2 text-xs font-medium text-slate-400">{children}</div>;
}

export function ScanConfig(p: Props) {
  const chip = (active: boolean) =>
    `rounded-full border px-3 py-1 text-sm transition disabled:opacity-40 ${
      active
        ? "border-sky-400 bg-sky-500/15 text-sky-200"
        : "border-slate-700 text-slate-400 hover:border-slate-500"
    }`;

  return (
    <section className="space-y-5">
      <h2 className="text-sm font-semibold tracking-wide text-slate-400 uppercase">2 · Configuración</h2>

      <div>
        <Label>Modo</Label>
        <div className="grid gap-2 sm:grid-cols-3">
          {MODES.map((m) => {
            const unavailable = m.needsNtfs && !p.isNtfs;
            return (
              <button
                key={m.id}
                onClick={() => p.onMode(m.id)}
                disabled={p.disabled || unavailable}
                title={unavailable ? "Requiere un volumen NTFS" : undefined}
                className={`rounded-lg border p-3 text-left transition disabled:cursor-not-allowed disabled:opacity-40 ${
                  p.mode === m.id ? "border-sky-400 bg-sky-500/10" : "border-slate-800 bg-slate-900 hover:border-slate-600"
                }`}
              >
                <div className="text-sm font-medium text-slate-100">{m.title}</div>
                <div className="mt-0.5 text-xs text-slate-500">{m.hint}</div>
              </button>
            );
          })}
        </div>
      </div>

      <div className="flex flex-wrap gap-x-10 gap-y-5">
        <div>
          <Label>Tipos {p.types.size === 0 && <span className="text-slate-500">(todos)</span>}</Label>
          <div className="flex gap-2">
            {TYPES.map((t) => (
              <button key={t} onClick={() => p.onToggleType(t)} disabled={p.disabled} className={chip(p.types.has(t))}>
                {t.toUpperCase()}
              </button>
            ))}
          </div>
        </div>

        <div>
          <Label>Tamaño mínimo</Label>
          <div className="flex flex-wrap items-center gap-2">
            {MIN_SIZES.map((s) => (
              <button
                key={s.label}
                onClick={() => p.onMinSize(s.bytes)}
                disabled={p.disabled}
                className={chip(p.minSize === s.bytes)}
              >
                {s.label}
              </button>
            ))}
            <button onClick={() => p.onMinSize("custom")} disabled={p.disabled} className={chip(p.minSize === "custom")}>
              Personalizado
            </button>
            {p.minSize === "custom" && (
              <label className="flex items-center gap-1 text-sm text-slate-400">
                <input
                  type="number"
                  min={0}
                  value={p.customKb}
                  onChange={(e) => p.onCustomKb(e.target.value)}
                  disabled={p.disabled}
                  className="w-24 rounded-md border border-slate-700 bg-slate-900 px-2 py-1 text-slate-100 outline-none focus:border-sky-400"
                />
                KB
              </label>
            )}
          </div>
        </div>

        <div>
          <Label>Simulacro</Label>
          <button
            role="switch"
            aria-checked={p.dryRun}
            onClick={() => p.onDryRun(!p.dryRun)}
            disabled={p.disabled}
            className="flex items-center gap-2 text-sm text-slate-300 disabled:opacity-40"
          >
            <span className={`relative h-5 w-9 rounded-full transition ${p.dryRun ? "bg-sky-500" : "bg-slate-700"}`}>
              <span
                className={`absolute top-0.5 h-4 w-4 rounded-full bg-white transition-all ${p.dryRun ? "left-4.5" : "left-0.5"}`}
              />
            </span>
            Dry-run (no escribe nada)
          </button>
        </div>
      </div>

      <div>
        <Label>Carpeta destino (debe estar en otra unidad)</Label>
        <div className="flex items-center gap-3">
          <button
            onClick={p.onPickDir}
            disabled={p.disabled}
            className="rounded-md border border-slate-700 bg-slate-900 px-3 py-1.5 text-sm hover:border-slate-500 disabled:opacity-40"
          >
            Elegir carpeta…
          </button>
          <span className="truncate font-mono text-sm text-slate-300">{p.outDir ?? "—"}</span>
        </div>
        {p.dest.state === "checking" && <p className="mt-2 text-xs text-slate-500">Comprobando el destino…</p>}
        {p.dest.state === "ok" && <p className="mt-2 text-xs text-emerald-400">✓ Destino en otra unidad.</p>}
        {p.dest.state === "blocked" && <p className="mt-2 text-xs text-rose-400">✕ {p.dest.reason}</p>}
      </div>
    </section>
  );
}
