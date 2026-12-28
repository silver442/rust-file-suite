import type { ReactNode } from "react";
import type { Item, Mode, Profile } from "../api";
import { type Config, type DestKind, type Dpi, type MaxSide, SIDE_LIMITS, becomingWebp, readable } from "../config";
import { plural } from "../format";
import { CONTAINER } from "./Brand";
import { HelpTooltip } from "./HelpTooltip";
import { BUTTON, INPUT, PRIMARY, Segmented, Switch } from "./ui";

const TABS: { id: Mode; title: string; help: string }[] = [
  { id: "sinPerdida", title: "Sin pérdida", help: "Los mismos píxeles, mejor empaquetados" },
  { id: "webLigero", title: "Web / Ligero", help: "Recomprime con la calidad que elijas: es el que más ahorra" },
  { id: "soloMetadatos", title: "Metadatos", help: "Revisa y limpia los datos ocultos, sin recomprimir" },
];

const PROFILES: { id: Profile; title: string; help: string }[] = [
  {
    id: "conservarUtiles",
    title: "Conservar útiles",
    help: "Para respaldo: quita miniaturas, XMP y textos sobrantes. Conserva fecha, cámara, autor y también la ubicación GPS: no lo uses para compartir.",
  },
  {
    id: "privacidad",
    title: "Privacidad",
    help: "Para compartir: quita ubicación, cámara, autor y programa. Se quedan las fechas y el perfil de color; en un PDF, también el título, el asunto y las palabras clave.",
  },
  {
    id: "limpiarTodo",
    title: "Limpiar todo",
    help: "Para la web: no queda ningún dato que no haga falta para ver bien el archivo.",
  },
];

const SIDES: [MaxSide, string][] = [
  ["original", "Original"],
  ["1920", "1920 px"],
  ["1280", "1280 px"],
  ["custom", "Personalizado"],
];
const DPIS: [Dpi, string][] = [
  ["original", "Sin límite"],
  ["300", "300 DPI"],
  ["200", "200 DPI"],
  ["150", "150 DPI"],
];
const DESTS: [DestKind, string][] = [
  ["subfolder", "Carpeta de salida: subcarpeta"],
  ["custom", "Carpeta de salida: otra…"],
  ["beside", "Junto al original"],
  ["replace", "Reemplazar seguro"],
];
const DEST_HELP: Record<DestKind, string> = {
  subfolder: "Junto a cada original se crea una subcarpeta con los archivos nuevos. Los originales no se tocan.",
  custom: "Todos los archivos nuevos van a la misma carpeta. Los originales no se tocan.",
  beside: "El archivo nuevo se guarda al lado con este sufijo; si pasa a WebP, solo cambia la extensión. Los originales no se tocan.",
  replace: "El original se mueve a la Papelera y el archivo nuevo ocupa su sitio. Podrás restaurarlo mientras no la vacíes.",
};

const SIDE_HELP = "Límite del lado mayor. Las imágenes más pequeñas no se agrandan.";
const DPI_HELP = "Reduce las imágenes con más resolución de la que se aprecia en la página. 150 basta para pantalla; 300, para imprimir.";
const QUALITY_HELP = "Menos calidad, menos peso. Se aplica a JPG y WebP: un PNG se optimiza sin pérdida, y para bajar mucho su peso hay que convertirlo a WebP.";
const WEBP_HELP = "WebP pesa bastante menos que JPG y PNG y lo abren todos los navegadores. El archivo nuevo tendrá la extensión .webp.";
const SIGNED_HELP =
  "Apagado, los PDF firmados se omiten. Si lo activas, sus firmas digitales dejarán de ser válidas: conserva siempre el original. Los cifrados se omiten siempre.";

interface Props {
  config: Config;
  items: Item[];
  disabled: boolean;
  /** Archivos que se procesarán y los que el motor va a omitir. */
  files: number;
  skipped: number;
  /** Por qué no se puede empezar. */
  problem: string | null;
  onChange: (patch: Partial<Config>) => void;
  onPickFolder: () => void;
  onRun: () => void;
}

/** Pestañas y, debajo, solo las opciones de la pestaña activa. */
export function Ribbon(p: Props) {
  const { config: c, items, disabled, onChange } = p;
  const profile = PROFILES.find((o) => o.id === c.profile)!;
  const signed = items.filter((i) => i.badges.includes("signed")).length;
  const cleaning = c.mode === "soloMetadatos";
  return (
    <div className="relative z-30 shrink-0 border-b border-slate-800">
      <div className={`${CONTAINER} flex gap-1`} role="tablist" aria-label="Qué hacer">
        {TABS.map((t) => (
          <button
            key={t.id}
            role="tab"
            id={`tab-${t.id}`}
            aria-selected={c.mode === t.id}
            aria-controls="ribbon"
            title={t.help}
            onClick={() => onChange({ mode: t.id })}
            disabled={disabled}
            className={`rounded-t-lg border-x border-t px-5 py-2 text-sm font-medium transition disabled:cursor-not-allowed ${
              c.mode === t.id
                ? "border-slate-700 bg-slate-900 text-sky-200 shadow-[inset_0_2px_0_var(--color-sky-400)]"
                : "border-transparent text-slate-400 hover:bg-slate-900/60 hover:text-slate-200 disabled:opacity-50"
            }`}
          >
            {t.title}
          </button>
        ))}
      </div>
      <div id="ribbon" role="tabpanel" aria-labelledby={`tab-${c.mode}`} className="border-t border-slate-700 bg-slate-900">
        <div className={`${CONTAINER} flex flex-wrap items-center gap-x-5 gap-y-2 py-2.5`}>
          <div className="flex min-w-0 flex-1 basis-[36rem] flex-wrap items-start gap-x-5 gap-y-2.5">
            <Group title="Perfil de metadatos" help={profile.help}>
              <Segmented label="Perfil de metadatos" value={c.profile} options={PROFILES} disabled={disabled} onChange={(profile) => onChange({ profile })} />
            </Group>
            {c.mode === "webLigero" && <LightOptions {...p} />}
            {(signed > 0 || c.allowSigned) && (
              <Group title="PDF firmados" help={SIGNED_HELP}>
                <Switch on={c.allowSigned} onChange={(allowSigned) => onChange({ allowSigned })} disabled={disabled}>
                  <span className={c.allowSigned ? "text-amber-300" : ""}>{c.allowSigned ? "Permitidos: pierden la firma" : `Permitir (${signed})`}</span>
                </Switch>
              </Group>
            )}
            <Destination {...p} />
          </div>
          <div className="ml-auto flex max-w-64 flex-col items-end gap-1">
            <button onClick={p.onRun} disabled={disabled || !!p.problem || p.files === 0} className={`${PRIMARY} whitespace-nowrap`}>
              {items.length === 0 ? (cleaning ? "Limpiar metadatos" : "Optimizar") : `${cleaning ? "Limpiar" : "Optimizar"} ${plural(p.files, "archivo")}`}
            </button>
            {items.length > 0 && (p.problem || p.skipped > 0) && (
              <span
                className="text-right text-xs text-amber-300"
                title={p.problem ? undefined : "PDF firmados o cifrados, archivos solo en la nube o ilegibles"}
              >
                {p.problem ?? `${plural(p.skipped, "archivo")} se ${p.skipped === 1 ? "omitirá" : "omitirán"}`}
              </span>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}

function Group(p: { title: string; help?: string; children: ReactNode }) {
  return (
    <div className="min-w-0">
      <div className="mb-1 flex items-center gap-1.5 text-[11px] font-medium text-slate-400">
        {p.title}
        {p.help && <HelpTooltip text={p.help} label={`Ayuda: ${p.title}`} align="left" below />}
      </div>
      <div className="flex min-h-8 flex-wrap items-center gap-2">{p.children}</div>
    </div>
  );
}

function Select<T extends string>(p: { label: string; value: T; options: [T, string][]; disabled: boolean; onChange: (v: T) => void }) {
  return (
    <select
      aria-label={p.label}
      value={p.value}
      onChange={(e) => p.onChange(e.target.value as T)}
      disabled={p.disabled}
      className={`${INPUT} h-8`}
    >
      {p.options.map(([id, title]) => (
        <option key={id} value={id}>
          {title}
        </option>
      ))}
    </select>
  );
}

function Quality(p: { label: string; value: number; disabled: boolean; onChange: (n: number) => void }) {
  return (
    <>
      <input
        type="range"
        min={1}
        max={100}
        value={p.value}
        aria-label={p.label}
        onChange={(e) => p.onChange(Number(e.target.value))}
        disabled={p.disabled}
        className="w-28 accent-sky-500 disabled:opacity-40"
      />
      <span className="w-7 text-sm font-semibold text-sky-200 tabular-nums">{p.value}</span>
    </>
  );
}

function LightOptions({ config: c, items, disabled, onChange }: Props) {
  // Sin archivos se muestra todo; con ellos, lo que les afecta.
  const readables = items.filter(readable);
  const pdfs = readables.length === 0 || readables.some((i) => i.kind === "pdf");
  const images = readables.length === 0 || readables.some((i) => i.kind !== "pdf");
  return (
    <>
      {images && (
        <>
          <Group title="Calidad" help={QUALITY_HELP}>
            <Quality label="Calidad de las imágenes" value={c.quality} disabled={disabled} onChange={(quality) => onChange({ quality })} />
          </Group>
          <Group title="Formato" help={WEBP_HELP}>
            <Switch on={c.toWebp} onChange={(toWebp) => onChange({ toWebp })} disabled={disabled}>
              Convertir a WebP
            </Switch>
          </Group>
          <Group title="Tamaño máximo" help={SIDE_HELP}>
            <Select label="Tamaño máximo" value={c.maxSide} options={SIDES} disabled={disabled} onChange={(maxSide) => onChange({ maxSide })} />
            {c.maxSide === "custom" && (
              <label className="flex items-center gap-1 text-sm text-slate-400">
                <input
                  type="number"
                  {...SIDE_LIMITS}
                  value={c.customSide}
                  onChange={(e) => onChange({ customSide: e.target.value })}
                  disabled={disabled}
                  aria-label="Lado mayor en píxeles"
                  className={`${INPUT} h-8 w-20`}
                />
                px
              </label>
            )}
          </Group>
        </>
      )}
      {pdfs && (
        <Group title="Imágenes dentro de los PDF" help={DPI_HELP}>
          <Switch on={c.pdfImages} onChange={(pdfImages) => onChange({ pdfImages })} disabled={disabled}>
            Recomprimir
          </Switch>
          {c.pdfImages && (
            <>
              <Quality label="Calidad dentro del PDF" value={c.pdfQuality} disabled={disabled} onChange={(pdfQuality) => onChange({ pdfQuality })} />
              <Select label="Resolución máxima" value={c.pdfDpi} options={DPIS} disabled={disabled} onChange={(pdfDpi) => onChange({ pdfDpi })} />
            </>
          )}
        </Group>
      )}
    </>
  );
}

function Destination({ config: c, items, disabled, onChange, onPickFolder }: Props) {
  const noTrash = items.filter((i) => !i.recyclable).length;
  const webp = becomingWebp(items, c).length;
  const text = `${INPUT} h-8 w-36`;
  return (
    <Group title="Destino" help={DEST_HELP[c.dest]}>
      <Select label="Destino" value={c.dest} options={DESTS} disabled={disabled} onChange={(dest) => onChange({ dest })} />
      {c.dest === "subfolder" && (
        <input
          value={c.subfolder}
          maxLength={100}
          spellCheck={false}
          onChange={(e) => onChange({ subfolder: e.target.value })}
          disabled={disabled}
          aria-label="Nombre de la subcarpeta"
          className={text}
        />
      )}
      {c.dest === "custom" && (
        <button onClick={onPickFolder} disabled={disabled} title={c.customFolder ?? undefined} className={`${BUTTON} max-w-56 truncate`}>
          {c.customFolder ?? "Elegir carpeta…"}
        </button>
      )}
      {c.dest === "beside" && (
        <input
          value={c.suffix}
          maxLength={60}
          spellCheck={false}
          onChange={(e) => onChange({ suffix: e.target.value })}
          disabled={disabled}
          aria-label="Sufijo de los archivos nuevos"
          className={text}
        />
      )}
      {c.dest === "replace" && (
        <span className="max-w-72 text-xs text-amber-300">
          {noTrash > 0
            ? `${plural(noTrash, "archivo")} en una unidad sin Papelera: no se ${noTrash === 1 ? "reemplazará" : "reemplazarán"}`
            : webp > 0
              ? `Originales a la Papelera · ${webp === 1 ? "1 pasará" : `${webp} pasarán`} a .webp`
              : "Los originales irán a la Papelera"}
        </span>
      )}
    </Group>
  );
}
