import type { Item, Result } from "../api";
import type { Config } from "../config";
import { change, formatSize } from "../format";
import { KIND, KIND_TONE, META, dimensions } from "../labels";
import type { MetadataState } from "../useMetadata";
import type { PreviewState } from "../usePreview";
import { Compare } from "./Compare";
import { Metadata } from "./Metadata";
import { Notice, Segmented } from "./ui";

export type View = "preview" | "metadata";

interface Props {
  item: Item;
  config: Config;
  view: View;
  metadata: MetadataState;
  preview: PreviewState;
  result: Result | undefined;
  /** La configuración tiene algo que corregir. */
  blocked: boolean;
  running: boolean;
  onView: (view: View) => void;
}

const PANEL = "flex min-h-0 min-w-0 flex-col rounded-xl border border-slate-800 bg-slate-900 wide:overflow-hidden";

/** Panel derecho, siempre visible. En la pestaña Metadatos no hay nada que
 *  elegir: solo se ven los metadatos. */
export function Inspector(p: Props) {
  const { item } = p;
  const views = [
    { id: "preview", title: item.kind === "pdf" ? "Peso estimado" : "Vista previa" },
    { id: "metadata", title: "Metadatos" },
  ] as const;
  return (
    <aside aria-label={`Detalles de ${item.name}`} className={PANEL}>
      <div className="flex flex-wrap items-center gap-x-3 gap-y-2 border-b border-slate-800 px-4 py-2.5">
        <div className="min-w-0 flex-1 basis-48">
          <div className="truncate font-medium text-slate-100" title={item.name}>
            {item.name}
          </div>
          <div className="mt-0.5 flex items-center gap-2 text-xs text-slate-400">
            <span className={`rounded px-1.5 py-0.5 text-[11px] font-semibold ${KIND_TONE[item.kind]}`}>{KIND[item.kind]}</span>
            {formatSize(item.size)} · {dimensions(item)}
          </div>
        </div>
        {p.config.mode !== "soloMetadatos" && <Segmented label="Qué se muestra" value={p.view} options={views} onChange={p.onView} />}
      </div>
      <div key={item.id} className="min-h-0 flex-1 p-4 [scrollbar-width:thin] wide:overflow-y-auto">
        {p.view === "metadata" ? <Metadata item={item} config={p.config} state={p.metadata} result={p.result} /> : <PreviewTab {...p} />}
      </div>
    </aside>
  );
}

/** Lo que ocupa el panel mientras no hay archivos. */
export function EmptyInspector() {
  const groups = [
    ["Privacidad", "text-amber-300", "Ubicación GPS, cámara, número de serie, autor y programas."],
    ["Útiles", "text-emerald-300", "Fechas, exposición, perfil de color, título, páginas…"],
    ["Bloques / Peso de metadatos", "text-sky-300", "EXIF, XMP, ICC, textos y bloques de PNG, miniaturas: cada uno con lo que ocupa."],
  ];
  return (
    <aside aria-label="Metadatos" className={`${PANEL} justify-center gap-5 p-8`}>
      <p className="text-slate-300">Al añadir un archivo, aquí verás todos sus metadatos y cuáles se quitarían:</p>
      {groups.map(([title, tone, text]) => (
        <div key={title}>
          <h3 className={`text-xs font-semibold tracking-wide uppercase ${tone}`}>{title}</h3>
          <p className="mt-1 text-sm text-slate-500">{text}</p>
        </div>
      ))}
    </aside>
  );
}

const capital = (text: string) => text.charAt(0).toUpperCase() + text.slice(1);

// --- Vista previa -----------------------------------------------------------

function PreviewTab({ item, preview: state, blocked, running }: Props) {
  if ("Err" in item.content) return <Notice tone="info">{capital(item.content.Err)}.</Notice>;
  if (running) return <p className="text-sm text-slate-400">La vista previa vuelve al terminar.</p>;
  if (blocked) return <Notice tone="warn">Corrige la configuración para ver el resultado.</Notice>;
  const { preview, error, pending } = state;
  if (error && !pending) return <Notice tone="bad">{capital(error)}.</Notice>;
  if (!preview) return <p role="status" className="py-10 text-center text-sm text-slate-400">Calculando…</p>;

  const content = item.content.Ok;
  const smaller = preview.size < preview.originalSize;
  const skipped = preview.status === "omitidoFirmado" || preview.status === "omitidoCifrado";
  const cell = "rounded-lg bg-slate-950/60 px-2 py-2";
  return (
    <div className="space-y-3" aria-busy={pending}>
      <div className={`grid grid-cols-3 gap-2 text-center transition-opacity ${pending ? "opacity-50" : ""}`}>
        <div className={cell}>
          <div className="text-xs text-slate-500">Original</div>
          <div className="text-sm text-slate-200">{formatSize(preview.originalSize)}</div>
        </div>
        <div className={cell}>
          <div className="text-xs text-slate-500">Estimado</div>
          <div className="text-sm text-slate-200">{formatSize(preview.size)}</div>
        </div>
        <div className={cell}>
          <div className="text-xs text-slate-500">{smaller || preview.size === preview.originalSize ? "Ahorro" : "Aumento"}</div>
          <div className={`text-sm font-semibold ${smaller ? "text-emerald-400" : "text-slate-300"}`}>{change(preview.originalSize, preview.size)}</div>
        </div>
      </div>
      <p role="status" className="text-xs text-slate-500">
        {pending
          ? "Calculando con la configuración actual…"
          : "Calculado en memoria con la configuración actual. No se escribe nada en el disco."}
      </p>
      {preview.status === "yaOptimizado" && <Notice tone="info">No bajaría de peso: el archivo se dejaría como está.</Notice>}
      {skipped && (
        <Notice tone="warn">
          {preview.status === "omitidoFirmado"
            ? "Se omitiría para no invalidar su firma digital. Puedes permitirlo en «PDF firmados», en la cinta."
            : "Se omitiría: los PDF cifrados no se modifican."}
        </Notice>
      )}
      {"image" in content && <Compare item={item} preview={preview} size={content.image} />}
      {preview.removed.length > 0 && (
        <p className="text-xs text-slate-400">
          <b className="font-medium text-slate-300">Se quitaría:</b> {preview.removed.map((k) => META[k]).join(", ")}.
        </p>
      )}
      {preview.notices.length > 0 && (
        <ul className="list-disc space-y-1 pl-4 text-xs text-slate-400">
          {preview.notices.map((n, i) => (
            <li key={i}>{n.message}</li>
          ))}
        </ul>
      )}
    </div>
  );
}
