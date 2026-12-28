// Tipos y llamadas al backend (src-tauri/src/commands.rs y session.rs). La
// ventana no envía ninguna ruta: identifica los archivos por un id que solo
// vale en esta sesión, y las rutas que recibe son solo para mostrarlas.

import { Channel, convertFileSrc, invoke } from "@tauri-apps/api/core";

export type ItemId = number;
export type FileKind = "jpeg" | "png" | "webp" | "pdf";
export type Badge =
  | "gps"
  | "author"
  | "camera"
  | "heavyXmp"
  | "heavyText"
  | "exifThumbnail"
  | "rotated"
  | "signed"
  | "encrypted"
  | "cloudOnly";

export interface ImageReport {
  /** Tamaño con que se ve, con el giro EXIF aplicado. */
  width: number;
  height: number;
  /** De 1 a 8. */
  orientation: number;
  taken: string | null;
  icc: { description: string | null; isSrgb: boolean; bytes: number } | null;
  gps: { latitude: number; longitude: number } | null;
  camera: { make: string | null; model: string | null; lens: string | null; serial: string | null };
  author: string | null;
  software: string | null;
  metadataBytes: number;
  thumbnailBytes: number;
  xmpBytes: number;
  textBytes: number;
  trailingBytes: number;
  animated: boolean;
  /** Color de imprenta: no se recodifica. */
  cmyk: boolean;
}

export interface PdfReport {
  version: string;
  pages: number;
  title: string | null;
  author: string | null;
  subject: string | null;
  keywords: string | null;
  creator: string | null;
  producer: string | null;
  created: string | null;
  modified: string | null;
  xmpBytes: number;
  encrypted: boolean;
  signed: boolean;
  signatureFields: number;
  images: number;
  imageBytes: number;
}

/** Como serializa Rust un `Result<Content, String>`. */
export type Content = { Ok: { image: ImageReport } | { pdf: PdfReport } } | { Err: string };

export interface Item {
  id: ItemId;
  name: string;
  folder: string;
  size: number;
  kind: FileKind;
  badges: Badge[];
  content: Content;
  mismatch: boolean;
  recyclable: boolean;
}

export interface Problem {
  path: string;
  message: string;
}

export interface Added {
  items: Item[];
  duplicates: number;
  unsupported: number;
  linksSkipped: number;
  cloudOnly: number;
  errors: Problem[];
}

export type Mode = "sinPerdida" | "webLigero" | "soloMetadatos";
export type Profile = "conservarUtiles" | "privacidad" | "limpiarTodo";

export interface Options {
  mode: Mode;
  profile: Profile;
  image: { quality: number; maxSide: number | null; toWebp: boolean };
  pdf: { recompressImages: boolean; quality: number; maxDpi: number | null; allowSigned: boolean };
}

/** `custom` es la última carpeta elegida con `pickOutputFolder`. */
export type Destination =
  | { kind: "subfolder"; name: string }
  | { kind: "custom" }
  | { kind: "beside"; suffix: string }
  | { kind: "replace"; allowExtensionChange: boolean };

export type Status =
  | "optimizado"
  | "yaOptimizado"
  | "omitidoFirmado"
  | "omitidoCifrado"
  | "omitidoNube"
  | "cancelado"
  | "error";

export type MetaKind =
  | "gps"
  | "camera"
  | "author"
  | "software"
  | "date"
  | "description"
  | "thumbnail"
  | "xmp"
  | "iptc"
  | "text"
  | "iccProfile"
  | "trailer"
  | "other";

/** Un campo o un bloque de metadatos (`entries.rs` del motor). */
export interface Entry {
  id: string;
  section: "useful" | "privacy" | "blocks";
  kind: MetaKind | null;
  /** De dónde sale: `EXIF`, `tEXt`, `APP13`, `Info`... */
  source: string;
  name: string;
  value: string | null;
  /** Lo que ocupa en el archivo; 0 si es un campo dentro de un bloque. */
  bytes: number;
  removedBy: Profile[];
  /** Bloques que se conservan con menos contenido, y su nuevo tamaño. */
  shrinks: [Profile, number][];
  /** Cuándo se pierde aunque el perfil lo conserve. */
  lost: ("repack" | "recode" | "webp")[];
  /** No se interpreta: podría contener datos que no se listan. */
  unread: boolean;
}

export interface EngineNotice {
  tipo: string;
  message: string;
}

interface Outcome {
  status: Status;
  originalSize: number;
  pixels: "untouched" | "lossless" | "reencoded";
  removed: MetaKind[];
  notices: EngineNotice[];
}

export interface Preview extends Outcome {
  previewId: number;
  size: number;
  kind: FileKind;
}

export interface Result extends Outcome {
  id: ItemId;
  name: string;
  finalSize: number;
  output: string | null;
  error: string | null;
}

export interface Run {
  results: Result[];
  cancelled: boolean;
  folders: string[];
  replaced: [ItemId, Item | null][];
}

export type ProgressEvent =
  | { event: "begin"; data: { total: number | null } }
  | { event: "update"; data: { done: number; total: number | null; items: number } }
  | { event: "end" };

let session = "";

export async function startup(): Promise<void> {
  session = await invoke<string>("startup");
}

export type OnProgress = (e: ProgressEvent) => void;

function channel(onProgress: OnProgress) {
  const ch = new Channel<ProgressEvent>();
  ch.onmessage = onProgress;
  return ch;
}

/** Abre el diálogo del sistema; `null` si se cancela. */
export const pickFiles = (onProgress: OnProgress) =>
  invoke<Added | null>("pick_files", { onProgress: channel(onProgress) });
export const pickFolders = (subfolders: boolean, onProgress: OnProgress) =>
  invoke<Added | null>("pick_folders", { subfolders, onProgress: channel(onProgress) });
/** Añade lo que se acaba de soltar en la ventana. */
export const addDropped = (subfolders: boolean, onProgress: OnProgress) =>
  invoke<Added | null>("add_dropped", { subfolders, onProgress: channel(onProgress) });

export const removeItem = (id: ItemId) => invoke<void>("remove_item", { id });
export const clearItems = () => invoke<void>("clear_items");
export const pickOutputFolder = () => invoke<string | null>("pick_output_folder");

export const itemMetadata = (id: ItemId) => invoke<Entry[]>("item_metadata", { id });
export const previewItem = (id: ItemId, options: Options) => invoke<Preview>("preview_item", { id, options });
export const runBatch = (ids: ItemId[], options: Options, destination: Destination, onProgress: OnProgress) =>
  invoke<Run>("run_batch", { ids, options, destination, onProgress: channel(onProgress) });
export const cancelOperation = () => invoke<boolean>("cancel_operation");
export const openOutput = (index: number) => invoke<void>("open_output", { index });

// `convertFileSrc` codificaría la barra: se usa solo para la base. Los números
// se repiten al reabrir la aplicación; la sesión evita ver una imagen anterior.
const url = (path: string) => `${convertFileSrc("", "optimizador-media")}${path}?sesion=${session}`;

export const originalUrl = (id: ItemId) => url(`original/${id}`);
export const resultUrl = (previewId: number) => url(`resultado/${previewId}`);

/** Los errores de los comandos llegan como texto; cualquier otra cosa se convierte. */
export function errorText(e: unknown): string {
  return typeof e === "string" ? e : e instanceof Error ? e.message : String(e);
}
