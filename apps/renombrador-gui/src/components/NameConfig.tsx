import type { CaseMode, DateFormat, DateSource, Orientation, Padding, PresetId } from "../api";
import { type Config, uses } from "../recipe";
import { HelpTooltip } from "./HelpTooltip";
import { TokenBuilder } from "./TokenBuilder";
import { Chips, HEADING, INPUT, Label, Switch, chip } from "./ui";

const PRESETS: { id: PresetId; title: string; example: string }[] = [
  { id: "carpetaContador", title: "Carpeta + Contador", example: "audio_01" },
  { id: "carpetaContadorFecha", title: "Carpeta + Contador + Fecha", example: "audio_001_2026_12_27" },
  { id: "imgOrientacionContador", title: "Img + Orientación + Contador", example: "ImgH01 · ImgV01" },
  { id: "limpiarOriginal", title: "Limpiar nombre original", example: "Canción nueva → Cancion_nueva" },
];

const DATE_SOURCES: { id: DateSource; title: string }[] = [
  { id: "metadatoOArchivo", title: "De la foto (EXIF) o modificación" },
  { id: "modificacion", title: "Modificación" },
  { id: "creacion", title: "Creación" },
  { id: "hoy", title: "Hoy" },
];
const DATE_FORMATS: { id: DateFormat; title: string }[] = [
  { id: "YYYY_MM_DD", title: "2026_12_27" },
  { id: "YYYY-MM-DD", title: "2026-12-27" },
];
const CASES: { id: CaseMode | "none"; title: string }[] = [
  { id: "none", title: "Sin cambios" },
  { id: "lower", title: "minúsculas" },
  { id: "upper", title: "MAYÚSCULAS" },
  { id: "title", title: "Tipo Título" },
];
const CLEAN: { id: "none" | "_" | "-"; title: string }[] = [
  { id: "none", title: "No" },
  { id: "_", title: "Con _" },
  { id: "-", title: "Con -" },
];
const SERIES: { id: Orientation; title: string }[] = [
  { id: "horizontal", title: "H" },
  { id: "vertical", title: "V" },
  { id: "square", title: "C" },
];

const paddingWidth = (p: Padding) => (p === "auto" ? 0 : p.fixed);

function NumberInput(p: { label: string; value: number; disabled: boolean; onChange: (n: number) => void }) {
  return (
    <input
      type="number"
      min={0}
      max={999_999_999}
      value={p.value}
      aria-label={p.label}
      disabled={p.disabled}
      onChange={(e) => {
        const n = Math.trunc(e.target.valueAsNumber);
        p.onChange(Number.isFinite(n) ? Math.min(Math.max(n, 0), 999_999_999) : 0);
      }}
      className={`${INPUT} w-24`}
    />
  );
}

interface Props {
  config: Config;
  /** Primer nombre resultante, para ver el efecto sin bajar a la tabla. */
  example: string | null;
  error: string | null;
  disabled: boolean;
  onChange: (patch: Partial<Config>) => void;
  onPreset: (id: PresetId) => void;
}

export function NameConfig({ config: c, example, error, disabled, onChange, onPreset }: Props) {
  const hasOrientation = uses(c, "Orientacion");
  const split = c.perOrientation && hasOrientation;
  // Una serie detectada puede tener un ancho que no está en la lista.
  const widths = [...new Set([0, 2, 3, 4, paddingWidth(c.padding)])].sort((a, b) => a - b);
  const rules = [c.clean, c.find, c.caseMode, c.normalizeExtension, c.sanitize, c.suffix, c.fillGaps].filter(Boolean).length;

  return (
    <section className="space-y-5">
      <h2 className={HEADING}>2 · Cómo se llamarán</h2>

      <div className="grid grid-cols-2 gap-3 lg:grid-cols-4">
        {PRESETS.map((p) => (
          <button
            key={p.id}
            onClick={() => onPreset(p.id)}
            disabled={disabled}
            className="rounded-lg border border-slate-800 bg-slate-900 px-4 py-3 text-left transition hover:border-sky-400 disabled:opacity-40"
          >
            <span className="block text-sm font-medium text-slate-100">{p.title}</span>
            <span className="mt-1 block font-mono text-xs text-slate-500">{p.example}</span>
          </button>
        ))}
      </div>

      <TokenBuilder config={c} disabled={disabled} onChange={(blocks) => onChange({ blocks })} />

      {error ? (
        <p role="alert" className="text-sm text-rose-300">
          {error}
        </p>
      ) : (
        example && (
          <p className="text-sm text-slate-400">
            Ejemplo: <span className="font-mono text-emerald-300">{example}</span>
          </p>
        )
      )}

      <div className="flex flex-wrap gap-x-10 gap-y-5">
        {uses(c, "Contador") && (
          <>
            {hasOrientation && (
              <div>
                <Label>
                  Numeración
                  <HelpTooltip
                    text="Separada: ImgH01, ImgH02, ImgV01. Conjunta: ImgH01, ImgH02, ImgV03."
                    label="Diferencia entre serie separada y conjunta"
                    align="left"
                  />
                </Label>
                <Chips
                  label="Numeración por orientación"
                  value={c.perOrientation ? "split" : "joint"}
                  options={[
                    { id: "split", title: "Separada por orientación" },
                    { id: "joint", title: "Conjunta" },
                  ]}
                  disabled={disabled}
                  onChange={(v) => onChange({ perOrientation: v === "split", starts: {} })}
                />
              </div>
            )}
            <div>
              <Label>
                Empezar en
                <HelpTooltip
                  text="Si un número ya lo usa otro archivo de la carpeta, se continúa después del último de la serie. Nunca se sobrescribe nada."
                  label="Qué pasa si el número está ocupado"
                  align="center"
                />
              </Label>
              {split ? (
                <div className="flex gap-3">
                  {SERIES.map((s) => (
                    <label key={s.id} className="flex items-center gap-1.5 text-sm text-slate-400">
                      {s.title}
                      <NumberInput
                        label={`Inicio de la serie ${s.title}`}
                        value={c.starts[s.id] ?? c.start}
                        disabled={disabled}
                        onChange={(n) => onChange({ starts: { ...c.starts, [s.id]: n } })}
                      />
                    </label>
                  ))}
                </div>
              ) : (
                <NumberInput
                  label="Inicio del contador"
                  value={c.start}
                  disabled={disabled}
                  onChange={(start) => onChange({ start })}
                />
              )}
            </div>
            <div>
              <Label>Cifras del contador</Label>
              <div role="group" aria-label="Cifras del contador" className="flex gap-2">
                {widths.map((w) => (
                  <button
                    key={w}
                    aria-pressed={paddingWidth(c.padding) === w}
                    onClick={() => onChange({ padding: w === 0 ? "auto" : { fixed: w } })}
                    disabled={disabled}
                    title={w === 0 ? "Las que necesite el número más alto, y al menos dos" : undefined}
                    className={chip(paddingWidth(c.padding) === w)}
                  >
                    {w === 0 ? "Auto" : "1".padStart(w, "0")}
                  </button>
                ))}
              </div>
            </div>
          </>
        )}
        {uses(c, "Fecha") && (
          <>
            <div>
              <Label>Fecha</Label>
              <Chips
                label="De dónde sale la fecha"
                value={c.dateSource}
                options={DATE_SOURCES}
                disabled={disabled}
                onChange={(dateSource) => onChange({ dateSource })}
              />
            </div>
            <div>
              <Label>Formato</Label>
              <Chips
                label="Formato de la fecha"
                value={c.dateFormat}
                options={DATE_FORMATS}
                disabled={disabled}
                onChange={(dateFormat) => onChange({ dateFormat })}
              />
            </div>
          </>
        )}
      </div>

      <details className="rounded-lg border border-slate-800 bg-slate-900/50">
        <summary className="cursor-pointer px-4 py-3 text-sm text-slate-300 select-none">
          Reglas avanzadas
          {rules > 0 && <span className="ml-2 rounded-full bg-sky-500/20 px-2 py-0.5 text-xs text-sky-200">{rules} activas</span>}
        </summary>
        <div className="grid gap-x-10 gap-y-5 border-t border-slate-800 p-4 md:grid-cols-2">
          <div>
            <Label>
              Buscar y reemplazar
              <HelpTooltip
                text="Las reglas de texto actúan sobre [Carpeta] y [Original]; nunca cambian el contador, la fecha ni el texto fijo. Con Regex, $1 inserta el primer grupo."
                label="Sobre qué actúan las reglas"
                align="left"
              />
            </Label>
            <div className="flex flex-wrap items-center gap-2">
              <input
                value={c.find}
                onChange={(e) => onChange({ find: e.target.value })}
                disabled={disabled}
                placeholder={c.regex ? "Expresión regular" : "Buscar"}
                aria-label="Buscar"
                spellCheck={false}
                className={`${INPUT} w-40 font-mono`}
              />
              <span aria-hidden className="text-slate-500">
                →
              </span>
              <input
                value={c.with}
                onChange={(e) => onChange({ with: e.target.value })}
                disabled={disabled}
                placeholder="(quitar)"
                aria-label="Reemplazar por"
                spellCheck={false}
                className={`${INPUT} w-40 font-mono`}
              />
            </div>
            <div className="mt-2 flex gap-6">
              <Switch on={c.regex} disabled={disabled} onChange={(regex) => onChange({ regex })}>
                Regex
              </Switch>
              <Switch on={c.ignoreCase} disabled={disabled} onChange={(ignoreCase) => onChange({ ignoreCase })}>
                Ignorar mayúsculas
              </Switch>
            </div>
          </div>
          <div>
            <Label>Quitar acentos y espacios</Label>
            <Chips
              label="Quitar acentos y espacios"
              value={c.clean ?? "none"}
              options={CLEAN}
              disabled={disabled}
              onChange={(v) => onChange({ clean: v === "none" ? null : v })}
            />
          </div>
          <div>
            <Label>Mayúsculas y minúsculas</Label>
            <Chips
              label="Mayúsculas y minúsculas"
              value={c.caseMode ?? "none"}
              options={CASES}
              disabled={disabled}
              onChange={(v) => onChange({ caseMode: v === "none" ? null : v })}
            />
          </div>
          <div>
            <Label>Extensión y nombres problemáticos</Label>
            <Switch on={c.normalizeExtension} disabled={disabled} onChange={(v) => onChange({ normalizeExtension: v })}>
              Normalizar extensiones (.JPEG → .jpg)
            </Switch>
            <Switch on={c.sanitize} disabled={disabled} onChange={(sanitize) => onChange({ sanitize })}>
              Corregir los nombres que Windows no admite
            </Switch>
            <Switch on={c.suffix} disabled={disabled} onChange={(suffix) => onChange({ suffix })}>
              Añadir «(2)» a los nombres repetidos sin contador
            </Switch>
            <Switch on={c.fillGaps} disabled={disabled} onChange={(fillGaps) => onChange({ fillGaps })}>
              Aprovechar los números libres de la serie
            </Switch>
          </div>
        </div>
      </details>
    </section>
  );
}
