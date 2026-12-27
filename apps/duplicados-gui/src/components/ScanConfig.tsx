import type { ReactNode } from "react";
import { type FileKind, type Similarity, includesImages } from "../api";
import { HelpTooltip, type TooltipAlign } from "./HelpTooltip";

const KINDS: FileKind[] = ["jpg", "png", "webp", "pdf", "mp4", "mp3"];

const KB = 1024;
const MIN_SIZES = [
  { label: "Sin mínimo", bytes: 0 },
  { label: "50 KB", bytes: 50 * KB },
  { label: "1 MB", bytes: 1024 * KB },
] as const;

const LEVELS: { id: Similarity; title: string; help: string; align: TooltipAlign }[] = [
  {
    id: "strict",
    title: "Estricta",
    help: "Solo copias casi idénticas: la misma foto recomprimida o con otro tamaño.",
    align: "center",
  },
  {
    id: "balanced",
    title: "Balanceada",
    help: "Admite además retoques leves de color o brillo. Recomendada para empezar.",
    align: "center",
  },
  {
    id: "wide",
    title: "Amplia",
    help: "Encuentra más parecidos, como fotos de una misma ráfaga, pero también puede juntar fotos distintas. Revisa cada grupo.",
    align: "right",
  },
];

const SIMILAR_HELP =
  "Compara el aspecto de las fotos JPG, PNG y WebP con una huella perceptual (pHash), aunque cambien el tamaño, el formato o la compresión. Tarda más porque abre cada imagen.";
const MIN_HELP = "Los archivos más pequeños se ignoran. Un mínimo evita revisar miniaturas e íconos.";

export type MinSize = number | "custom";

interface Props {
  kinds: Set<FileKind>;
  minSize: MinSize;
  customKb: string;
  similar: boolean;
  level: Similarity;
  disabled: boolean;
  onToggleKind: (k: FileKind) => void;
  onMinSize: (v: MinSize) => void;
  onCustomKb: (v: string) => void;
  onSimilar: (v: boolean) => void;
  onLevel: (v: Similarity) => void;
}

function Label({ children }: { children: ReactNode }) {
  return <div className="mb-2 flex items-center gap-1.5 text-xs font-medium text-slate-400">{children}</div>;
}

export const chip = (active: boolean) =>
  `rounded-full border px-3 py-1 text-sm transition disabled:opacity-40 ${
    active ? "border-sky-400 bg-sky-500/15 text-sky-200" : "border-slate-700 text-slate-400 hover:border-slate-500"
  }`;

export function ScanConfig(p: Props) {
  // Sin formatos de imagen elegidos, no hay imágenes que comparar.
  const noImages = !includesImages(p.kinds);
  const similarOn = p.similar && !noImages;

  return (
    <section className="space-y-5">
      <h2 className="text-sm font-semibold tracking-wide text-slate-400 uppercase">2 · Configuración</h2>
      <div className="flex flex-wrap gap-x-10 gap-y-5">
        <div>
          <Label>Formatos {p.kinds.size === 0 && <span className="text-slate-500">(todos)</span>}</Label>
          <div className="flex gap-2">
            {KINDS.map((k) => (
              <button
                key={k}
                aria-pressed={p.kinds.has(k)}
                onClick={() => p.onToggleKind(k)}
                disabled={p.disabled}
                className={chip(p.kinds.has(k))}
              >
                {k.toUpperCase()}
              </button>
            ))}
          </div>
        </div>

        <div>
          <Label>
            Tamaño mínimo
            <HelpTooltip text={MIN_HELP} label="Para qué sirve el tamaño mínimo" align="center" />
          </Label>
          <div className="flex flex-wrap items-center gap-2">
            {MIN_SIZES.map((s) => (
              <button
                key={s.label}
                aria-pressed={p.minSize === s.bytes}
                onClick={() => p.onMinSize(s.bytes)}
                disabled={p.disabled}
                className={chip(p.minSize === s.bytes)}
              >
                {s.label}
              </button>
            ))}
            <button
              aria-pressed={p.minSize === "custom"}
              onClick={() => p.onMinSize("custom")}
              disabled={p.disabled}
              className={chip(p.minSize === "custom")}
            >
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
      </div>

      <div className="flex flex-wrap items-end gap-x-10 gap-y-5">
        <div>
          <Label>
            Imágenes similares
            <HelpTooltip text={SIMILAR_HELP} label="Qué son las imágenes similares" align="left" />
          </Label>
          <button
            role="switch"
            aria-checked={similarOn}
            onClick={() => p.onSimilar(!p.similar)}
            disabled={p.disabled || noImages}
            title={noImages ? "Requiere el formato JPG, PNG o WebP" : undefined}
            className="flex items-center gap-2 py-1 text-sm text-slate-300 disabled:opacity-40"
          >
            <span className={`relative h-5 w-9 rounded-full transition ${similarOn ? "bg-sky-500" : "bg-slate-700"}`}>
              <span
                className={`absolute top-0.5 h-4 w-4 rounded-full bg-white transition-all ${similarOn ? "left-4.5" : "left-0.5"}`}
              />
            </span>
            Buscar fotos parecidas (pHash)
          </button>
        </div>

        {similarOn && (
          <div>
            <Label>Similitud</Label>
            <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
              {LEVELS.map((l) => (
                <span key={l.id} className="flex items-center gap-1.5">
                  <button
                    aria-pressed={p.level === l.id}
                    onClick={() => p.onLevel(l.id)}
                    disabled={p.disabled}
                    className={chip(p.level === l.id)}
                  >
                    {l.title}
                  </button>
                  <HelpTooltip text={l.help} label={`Qué hace la similitud ${l.title.toLowerCase()}`} align={l.align} />
                </span>
              ))}
            </div>
          </div>
        )}
      </div>
    </section>
  );
}
