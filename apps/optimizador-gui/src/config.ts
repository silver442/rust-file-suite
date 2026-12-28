// Lo que se elige en la ventana y cómo se traduce para el motor.

import type { Destination, Entry, Item, Mode, Options, Profile } from "./api";

export type MaxSide = "original" | "1920" | "1280" | "custom";
export type Dpi = "original" | "300" | "200" | "150";
export type DestKind = Destination["kind"];

export interface Config {
  mode: Mode;
  profile: Profile;
  quality: number;
  toWebp: boolean;
  maxSide: MaxSide;
  customSide: string;
  pdfImages: boolean;
  pdfQuality: number;
  pdfDpi: Dpi;
  allowSigned: boolean;
  dest: DestKind;
  subfolder: string;
  suffix: string;
  /** Solo para mostrarla: la carpeta de verdad la guarda el backend. */
  customFolder: string | null;
}

export const DEFAULTS: Config = {
  mode: "sinPerdida",
  profile: "conservarUtiles",
  quality: 82,
  toWebp: false,
  maxSide: "original",
  customSide: "2560",
  pdfImages: true,
  pdfQuality: 82,
  pdfDpi: "200",
  allowSigned: false,
  dest: "subfolder",
  subfolder: "optimizados",
  suffix: "_optimizado",
  customFolder: null,
};

/** Lo que admite el lado máximo personalizado, en píxeles. */
export const SIDE_LIMITS = { min: 16, max: 16383 };

function side(c: Config): number | null {
  if (c.maxSide === "original") return null;
  return Number(c.maxSide === "custom" ? c.customSide : c.maxSide);
}

const validSide = (n: number | null) =>
  n === null || (Number.isInteger(n) && n >= SIDE_LIMITS.min && n <= SIDE_LIMITS.max);

/** Opciones para el motor; `null` si falta corregir algo. */
export function toOptions(c: Config): Options | null {
  const light = c.mode === "webLigero";
  const maxSide = light ? side(c) : null;
  if (!validSide(maxSide)) return null;
  return {
    mode: c.mode,
    profile: c.profile,
    image: { quality: c.quality, maxSide, toWebp: light && c.toWebp },
    pdf: {
      recompressImages: c.pdfImages,
      quality: c.pdfQuality,
      maxDpi: c.pdfDpi === "original" ? null : Number(c.pdfDpi),
      allowSigned: c.allowSigned,
    },
  };
}

/** Por qué no se puede empezar todavía. */
export function problem(c: Config): string | null {
  if (!toOptions(c)) return `El tamaño máximo tiene que estar entre ${SIDE_LIMITS.min} y ${SIDE_LIMITS.max} px.`;
  if (c.dest === "custom" && !c.customFolder) return "Elige la carpeta de salida.";
  if (c.dest === "subfolder" && !c.subfolder.trim()) return "Escribe el nombre de la subcarpeta.";
  if (c.dest === "beside" && !c.suffix) return "Escribe el sufijo de los archivos nuevos.";
  return null;
}

export function toDestination(c: Config, allowExtensionChange: boolean): Destination {
  switch (c.dest) {
    case "subfolder":
      return { kind: "subfolder", name: c.subfolder.trim() };
    case "custom":
      return { kind: "custom" };
    case "beside":
      return { kind: "beside", suffix: c.suffix };
    case "replace":
      return { kind: "replace", allowExtensionChange };
  }
}

/** Se puede leer: ni solo en la nube, ni dañado. */
export const readable = (item: Item) => "Ok" in item.content;

/** Archivos que acabarían con extensión .webp. */
export const becomingWebp = (items: Item[], c: Config) =>
  c.mode === "webLigero" && c.toWebp ? items.filter((i) => readable(i) && (i.kind === "jpeg" || i.kind === "png")) : [];

/** El motor los va a omitir con esta configuración. */
export const willSkip = (item: Item, c: Config) =>
  !readable(item) || item.badges.includes("encrypted") || (item.badges.includes("signed") && !c.allowSigned);

/** Qué pasará con un metadato: `turned` es la orientación, que se aplica a los
 *  píxeles o se conserva, y `maybe` depende de cómo quede mejor la imagen. */
export type Fate = "keep" | "remove" | "maybe" | "turned";

/** Bloques que sobran si los colores se convierten a sRGB. */
const COLOR = new Set(["icc", "icc:name", "sRGB", "gAMA", "cHRM", "cICP", "mDCV", "cLLI"]);

/** Lo que quita cada perfil lo dice el motor (`removedBy`); aquí solo se añade
 *  lo que se pierde por el modo elegido. */
export function fate(entry: Entry, item: Item, c: Config): Fate {
  if ("Err" in item.content || willSkip(item, c)) return "keep";
  const content = item.content.Ok;
  const image = "image" in content ? content.image : null;
  if (entry.id === "orientation" && image && image.orientation !== 1) return "turned";
  if (entry.removedBy.includes(c.profile)) return "remove";
  if (c.mode !== "soloMetadatos" && entry.lost.includes("repack")) return "remove";
  if (c.mode !== "webLigero" || !image || image.animated || image.cmyk) return "keep";

  const max = side(c);
  const webp = c.toWebp && item.kind !== "webp";
  const recoded = webp || (max !== null && Math.max(image.width, image.height) > max);
  if ((webp && entry.lost.includes("webp")) || (recoded && entry.lost.includes("recode"))) return "remove";
  if (COLOR.has(entry.id) && image.icc && !image.icc.isSrgb && (c.profile === "limpiarTodo" || c.toWebp)) return "maybe";
  // Un JPG solo se recodifica si así pesa claramente menos.
  return item.kind !== "png" && entry.lost.includes("recode") ? "maybe" : "keep";
}
