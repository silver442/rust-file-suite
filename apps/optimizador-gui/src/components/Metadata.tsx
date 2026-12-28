import { type ReactNode, useState } from "react";
import type { Entry, Item, MetaKind, Result } from "../api";
import { type Config, type Fate, fate, willSkip } from "../config";
import { formatSize, plural } from "../format";
import { KIND, META, STATUS } from "../labels";
import type { MetadataState } from "../useMetadata";
import { Notice } from "./ui";

const PROFILE = { conservarUtiles: "Conservar útiles", privacidad: "Privacidad", limpiarTodo: "Limpiar todo" };

const FATES: Record<Fate, { text: string; tone: string; help: string }> = {
  keep: { text: "Se conserva", tone: "text-slate-500", help: "Seguirá en el archivo nuevo" },
  remove: { text: "Se quita", tone: "rounded bg-rose-500/15 px-1.5 text-rose-300", help: "No estará en el archivo nuevo" },
  maybe: {
    text: "Puede quitarse",
    tone: "rounded bg-amber-500/15 px-1.5 text-amber-200",
    help: "Depende de si compensa recodificar la imagen. La vista previa lo confirma",
  },
  turned: {
    text: "Se respeta",
    tone: "text-sky-300",
    help: "La imagen se gira de verdad o, si eso le quitara calidad, se conserva la etiqueta. Nunca queda acostada",
  },
};

const capital = (text: string) => text.charAt(0).toUpperCase() + text.slice(1);

interface Props {
  item: Item;
  config: Config;
  state: MetadataState;
  /** Lo que le pasó en el último lote. */
  result: Result | undefined;
}

export function Metadata({ item, config, state, result }: Props) {
  if ("Err" in item.content) return <Notice tone={item.badges.includes("cloudOnly") ? "info" : "bad"}>{capital(item.content.Err)}.</Notice>;
  const content = item.content.Ok;
  if ("pdf" in content && content.pdf.encrypted) {
    return <Notice tone="warn">El PDF está cifrado: sus metadatos no se pueden leer y nunca se modifica.</Notice>;
  }
  if (state.error) return <Notice tone="bad">{capital(state.error)}.</Notice>;
  if (!state.entries) return <p role="status" className="py-6 text-center text-sm text-slate-400">Leyendo metadatos…</p>;

  const skipped = willSkip(item, config);
  const entries = state.entries.map((entry) => ({ entry, fate: fate(entry, item, config) }));
  const of = (section: Entry["section"]) => entries.filter((e) => e.entry.section === section);
  const row = (e: Marked, i: number) => <Field key={`${e.entry.id}-${i}`} {...e} skipped={skipped} value={fieldValue(e.entry, item)} />;

  const privacy = of("privacy");
  const all = of("blocks");
  const blocks = all.filter((e) => e.entry.bytes > 0 || e.entry.source !== "XMP");
  const inXmp = all.filter((e) => e.entry.bytes === 0 && e.entry.source === "XMP");
  return (
    <div className="space-y-4">
      {result && <LastRun result={result} />}
      <Summary entries={entries} item={item} config={config} skipped={skipped} />
      {item.mismatch && <Notice tone="warn">El contenido es {KIND[item.kind]}, aunque la extensión diga otra cosa.</Notice>}

      <Group title="Privacidad" tone="text-amber-300">
        <Absent entries={state.entries} pdf={item.kind === "pdf"} />
        {privacy.map(row)}
      </Group>
      <Group title="Útiles" tone="text-emerald-300">
        <Facts item={item} />
        {of("useful").map(row)}
      </Group>
      <Group title="Bloques / Peso de metadatos" tone="text-sky-300">
        {blocks.length === 0 && <p className="py-1.5 text-sm text-slate-500">El archivo no lleva ningún bloque de metadatos.</p>}
        {blocks.map((e, i) => (
          <Block key={`${e.entry.id}-${i}`} {...e} skipped={skipped} config={config} />
        ))}
        {inXmp.length > 0 && (
          <details className="py-1.5 text-sm">
            <summary className="cursor-pointer text-slate-400 hover:text-slate-200">Otros datos del XMP ({inXmp.length})</summary>
            <dl className="mt-1 divide-y divide-slate-800/70">{inXmp.map(row)}</dl>
          </details>
        )}
      </Group>
    </div>
  );
}

interface Marked {
  entry: Entry;
  fate: Fate;
}

function Group(p: { title: string; tone: string; children: ReactNode }) {
  return (
    <section aria-label={p.title}>
      <h3 className={`mb-0.5 text-xs font-semibold tracking-wide uppercase ${p.tone}`}>{p.title}</h3>
      <dl className="divide-y divide-slate-800/70 text-sm">{p.children}</dl>
    </section>
  );
}

// --- Resumen ----------------------------------------------------------------

/** Lo que ocupan los bloques. La miniatura va dentro del EXIF: no se suma. */
function weight(entries: Marked[], config: Config) {
  let [before, after] = [0, 0];
  for (const { entry, fate } of entries) {
    if (entry.section !== "blocks" || entry.id === "thumbnail" || entry.id === "files") continue;
    before += entry.bytes;
    if (fate !== "remove") after += entry.shrinks.find(([p]) => p === config.profile)?.[1] ?? entry.bytes;
  }
  return { before, after };
}

function Summary({ entries, item, config, skipped }: { entries: Marked[]; item: Item; config: Config; skipped: boolean }) {
  if (skipped) {
    return <Notice tone="warn">Este PDF está firmado y se omitirá: no se le quita nada. Puedes permitirlo en «PDF firmados», en la cinta.</Notice>;
  }
  const removed = entries.filter((e) => e.fate === "remove").length;
  const { before, after } = weight(entries, config);
  const share = (before * 100) / Math.max(1, item.size);
  return (
    <div role="status" className="rounded-lg border border-slate-800 bg-slate-950/60 px-3 py-2 text-sm">
      <p className="text-slate-300">
        Con <b className="font-semibold text-sky-200">{PROFILE[config.profile]}</b>{" "}
        {removed === 0 ? (
          "no se quita ningún dato de este archivo."
        ) : (
          <>
            se {removed === 1 ? "quita" : "quitan"} <b className="font-semibold text-rose-300">{plural(removed, "dato")}</b> de {entries.length}.
          </>
        )}
      </p>
      <p className="text-xs text-slate-500">
        Metadatos: {formatSize(before)} ({share > 0 && share < 0.1 ? "<0.1" : share.toFixed(1)} % del archivo)
        {after < before && ` → ${formatSize(after)}`}
      </p>
    </div>
  );
}

function LastRun({ result: r }: { result: Result }) {
  const cleaned = r.status === "optimizado";
  return (
    <Notice tone={cleaned ? "good" : r.status === "error" ? "bad" : "info"}>
      <p>
        <b className="font-medium">Último lote · {STATUS[r.status]}.</b>{" "}
        {cleaned
          ? r.removed.length > 0
            ? `Se quitó: ${r.removed.map((k) => META[k]).join(", ")}.`
            : "No había metadatos que quitar."
          : r.error
            ? `${capital(r.error)}.`
            : "El archivo no cambió."}
      </p>
      {r.output && <p className="text-xs break-all opacity-80">Guardado como {r.output}</p>}
    </Notice>
  );
}

// --- Filas ------------------------------------------------------------------

const SENSITIVE: [MetaKind, string][] = [
  ["gps", "Sin GPS"],
  ["camera", "Sin cámara"],
  ["author", "Sin autor"],
  ["software", "Sin programa"],
];

/** Dice qué datos sensibles no hay, y si algo no se pudo interpretar. */
function Absent({ entries, pdf }: { entries: Entry[]; pdf: boolean }) {
  const kinds = new Set(entries.map((e) => e.kind));
  const missing = SENSITIVE.filter(([kind]) => !kinds.has(kind) && !(pdf && kind === "camera"));
  const unread = entries.filter((e) => e.unread);
  if (missing.length === 0 && unread.length === 0) return null;
  return (
    <div className="space-y-1.5 py-1.5">
      <div className="flex flex-wrap gap-1.5">
        {missing.map(([kind, text]) => (
          <span key={kind} className="rounded border border-emerald-400/30 bg-emerald-500/10 px-1.5 text-xs leading-5 text-emerald-200">
            ✓ {text}
          </span>
        ))}
      </div>
      {unread.length > 0 && (
        <p className="text-xs text-slate-500">
          No se interpreta y podría contener más datos: {[...new Set(unread.map((e) => e.name))].join(", ")}.
        </p>
      )}
    </div>
  );
}

/** Datos del propio archivo, que ningún perfil puede quitar. */
function Facts({ item }: { item: Item }) {
  if ("Err" in item.content) return null;
  const content = item.content.Ok;
  const facts: [string, ReactNode][] = [];
  if ("image" in content) {
    const r = content.image;
    facts.push(["Dimensiones", `${r.width} × ${r.height} px`]);
    if (!r.icc) facts.push(["Perfil de color", r.cmyk ? "Sin perfil (CMYK)" : "Sin perfil (se ve como sRGB)"]);
    if (r.cmyk) facts.push(["Color", "CMYK: no se recodifica"]);
    if (r.animated) facts.push(["Animación", "Sí: no se recodifica"]);
    if (!r.taken) facts.push(["Fecha de la toma", "No consta"]);
  } else {
    const r = content.pdf;
    const fields = `${plural(r.signatureFields, "campo")} de firma sin firmar`;
    facts.push(["Páginas", r.pages], ["Versión de PDF", r.version]);
    facts.push(["Imágenes incrustadas", r.images > 0 ? `${r.images} · ${formatSize(r.imageBytes)}` : "Ninguna"]);
    facts.push(["Firma digital", r.signed ? "Firmado: modificarlo invalida la firma" : r.signatureFields > 0 ? fields : "Sin firmar"]);
  }
  return facts.map(([label, value]) => (
    <div key={label} className={ROW}>
      <dt className="text-slate-500">{label}</dt>
      <dd className="min-w-0 break-words text-slate-200">{value}</dd>
      <span />
    </div>
  ));
}

/** Franja a la izquierda de lo que se va a quitar. */
const GONE = "-ml-2.5 border-l-2 border-l-rose-400/70 pl-2";
const ROW = "grid grid-cols-[8.5rem_minmax(0,1fr)_auto] items-baseline gap-x-2 py-1";

function Mark({ fate, skipped }: { fate: Fate; skipped: boolean }) {
  if (skipped) return <span />;
  const { text, tone, help } = FATES[fate];
  return (
    <span title={help} className={`text-[11px] leading-[18px] whitespace-nowrap ${tone}`}>
      {text}
    </span>
  );
}

function Field({ entry, fate, skipped, value }: Marked & { skipped: boolean; value: ReactNode }) {
  const gone = fate === "remove";
  return (
    <div className={`${ROW} ${gone && !skipped ? GONE : ""}`}>
      <dt className="break-words text-slate-500" title={entry.name}>
        {entry.name}
        {/* El mismo dato puede estar en varios sitios. */}
        {(entry.source === "XMP" || entry.source === "IPTC") && <span className="ml-1.5 text-[10px] text-slate-600">{entry.source}</span>}
      </dt>
      <dd className="min-w-0 break-words whitespace-pre-line text-slate-200">{value}</dd>
      <Mark fate={fate} skipped={skipped} />
    </div>
  );
}

function fieldValue(entry: Entry, item: Item): ReactNode {
  const image = "Ok" in item.content && "image" in item.content.Ok ? item.content.Ok.image : null;
  if (entry.id === "gps" && image?.gps) return <Coordinates {...image.gps} />;
  return entry.value ?? <span className="text-slate-500">(vacío)</span>;
}

function Block({ entry, fate, skipped, config }: Marked & { skipped: boolean; config: Config }) {
  const smaller = !skipped && fate !== "remove" && entry.shrinks.find(([p]) => p === config.profile)?.[1];
  const gone = fate === "remove";
  return (
    <div className={`py-1 ${gone && !skipped ? GONE : ""}`}>
      <div className="flex items-baseline gap-2">
        <span className="shrink-0 rounded bg-slate-800 px-1.5 font-mono text-[11px] leading-[18px] text-slate-300">{entry.source}</span>
        <dt className="min-w-0 flex-1 break-words text-slate-200">{entry.name}</dt>
        <span className="text-xs whitespace-nowrap text-slate-400 tabular-nums">
          {entry.bytes > 0 && formatSize(entry.bytes)}
          {smaller !== false && smaller !== undefined && <span className="text-emerald-300"> → {formatSize(smaller)}</span>}
        </span>
        {smaller !== false && smaller !== undefined && fate === "keep" ? (
          <span title="Se conserva solo lo que permite el perfil" className="text-[11px] leading-[18px] whitespace-nowrap text-emerald-300">
            Se reduce
          </span>
        ) : (
          <Mark fate={fate} skipped={skipped} />
        )}
      </div>
      {entry.value && <dd className="line-clamp-3 text-xs break-words text-slate-500" title={entry.value}>{entry.value}</dd>}
    </div>
  );
}

function Coordinates({ latitude, longitude }: { latitude: number; longitude: number }) {
  const [copied, setCopied] = useState(false);
  const text = `${latitude.toFixed(6)}, ${longitude.toFixed(6)}`;
  const side = (value: number, positive: string, negative: string) => {
    // En décimas de segundo, para que el redondeo no dé 60″.
    const tenths = Math.round(Math.abs(value) * 36000);
    const [d, m, s] = [Math.floor(tenths / 36000), Math.floor(tenths / 600) % 60, (tenths % 600) / 10];
    return `${d}° ${m}′ ${s.toFixed(1)}″ ${value < 0 ? negative : positive}`;
  };
  return (
    <span className="text-amber-200">
      <span className="font-mono text-[13px]">{text}</span>
      <br />
      <span className="text-xs opacity-80">
        {side(latitude, "N", "S")}, {side(longitude, "E", "O")}
      </span>{" "}
      <button
        onClick={() =>
          navigator.clipboard.writeText(text).then(
            () => setCopied(true),
            () => setCopied(false),
          )
        }
        className="text-xs text-sky-300 underline-offset-4 hover:underline"
      >
        {copied ? "Copiadas" : "Copiar"}
      </button>
    </span>
  );
}
