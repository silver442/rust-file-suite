// Tipos y llamadas al backend (src-tauri/src/commands.rs y session.rs). La
// ventana no envía ninguna ruta: identifica los archivos por un id que solo
// vale mientras la carpeta está abierta, y aplica un plan por su número.

import { Channel, convertFileSrc, invoke } from "@tauri-apps/api/core";

export type ItemId = number;
export type Orientation = "horizontal" | "vertical" | "square";
export type PreviewKind = "image" | "video" | "audio";
export type DateSource = "metadatoOArchivo" | "modificacion" | "creacion" | "hoy";
export type DateFormat = "YYYY_MM_DD" | "YYYY-MM-DD";
export type CaseMode = "lower" | "upper" | "title";
export type Padding = "auto" | { fixed: number };

export type Rule =
  | { kind: "clean"; separator: "_" | "-" }
  | { kind: "replace"; find: string; with: string; regex: boolean; ignoreCase: boolean }
  | { kind: "case"; mode: CaseMode };

export interface Counter {
  start: number;
  step: number;
  padding: Padding;
  perOrientation: boolean;
  starts: Partial<Record<Orientation, number>>;
}

export interface Recipe {
  /** `[Carpeta]_[Contador]`; `[[` es un corchete literal. */
  template: string;
  counter: Counter;
  orientation: Record<Orientation, string>;
  dateSource: DateSource;
  dateFormat: DateFormat;
  rules: Rule[];
  normalizeExtension: boolean;
}

export type PresetId = "carpetaContador" | "carpetaContadorFecha" | "imgOrientacionContador" | "limpiarOriginal";

export interface Item {
  id: ItemId;
  name: string;
  size: number;
  modifiedMs: number | null;
  preview: PreviewKind | null;
}

export interface Suggestion {
  first: string;
  last: string;
  /** Nombre que recibiría el primer archivo pendiente. */
  next: string;
  matching: ItemId[];
  pending: ItemId[];
  recipe: Recipe;
}

export interface Problem {
  name: string;
  message: string;
}

export interface Folder {
  path: string;
  name: string;
  items: Item[];
  others: number;
  errors: Problem[];
  suggestion: Suggestion | null;
}

export interface Meta {
  id: ItemId;
  orientation: Orientation | null;
  dimensions: [number, number] | null;
  day: string | null;
}

export interface Selection {
  id: ItemId;
  overrideStem: string | null;
}

export interface PreviewOptions {
  sanitize: boolean;
  suffix: boolean;
  fillGaps: boolean;
}

export type Status =
  | { kind: "ready" }
  | { kind: "unchanged" }
  | { kind: "conflict"; with: string; selected: boolean }
  | { kind: "invalid"; reason: string };

export interface PlannedItem {
  id: ItemId;
  from: string;
  to: string;
  status: Status;
  viaTemp: boolean;
  warning: string | null;
}

export interface Plan {
  planId: number;
  items: PlannedItem[];
  moves: number;
  clean: boolean;
}

export interface Batch {
  id: string;
  date: string;
  folder: string;
  files: number;
  state: "en_curso" | "completo" | "revertido" | "incompleto" | "deshecho";
  canUndo: boolean;
  undoOf: string | null;
  /** Devolvió nombres anteriores: deshacerlo es rehacer el cambio. */
  isUndo: boolean;
  interrupted: boolean;
  canResume: boolean;
}

export interface Outcome {
  kind: "done" | "cancelled" | "failed";
  message: string;
  renamed: number;
  modified: string[];
  problems: Problem[];
  folder: { kind: "unchanged" } | { kind: "closed" } | { kind: "updated"; view: Folder };
  history: Batch[];
}

export type ProgressEvent =
  | { event: "begin"; data: { total: number | null } }
  | { event: "update"; data: { done: number; total: number | null; items: number } }
  | { event: "end" };

export interface Startup {
  presets: Record<PresetId, Recipe>;
  history: Batch[];
  session: string;
}

let session = "";

export async function startup(): Promise<Startup> {
  const data = await invoke<Startup>("startup");
  session = data.session;
  return data;
}

/** Abre el diálogo del sistema; `null` si se cancela. */
export const pickFolder = () => invoke<Folder | null>("pick_folder");
/** Abre la carpeta que se acaba de soltar en la ventana. */
export const openDropped = () => invoke<Folder>("open_dropped");
export const reloadFolder = () => invoke<Folder>("reload_folder");
export const closeFolder = () => invoke<void>("close_folder");

export type OnProgress = (e: ProgressEvent) => void;

function channel(onProgress: OnProgress) {
  const ch = new Channel<ProgressEvent>();
  ch.onmessage = onProgress;
  return ch;
}

export const loadMetadata = (onProgress: OnProgress) =>
  invoke<Meta[]>("load_metadata", { onProgress: channel(onProgress) });

export const previewNames = (selection: Selection[], recipe: Recipe, options: PreviewOptions) =>
  invoke<Plan>("preview_names", { selection, recipe, options });

export const applyPlan = (planId: number, onProgress: OnProgress) =>
  invoke<Outcome>("apply_plan", { planId, onProgress: channel(onProgress) });
export const undoBatch = (batchId: string, onProgress: OnProgress) =>
  invoke<Outcome>("undo_batch", { batchId, onProgress: channel(onProgress) });
export const resumeBatch = (batchId: string, onProgress: OnProgress) =>
  invoke<Outcome>("resume_batch", { batchId, onProgress: channel(onProgress) });
export const cancelOperation = () => invoke<boolean>("cancel_operation");
export const batchDetail = (batchId: string) => invoke<[string, string][]>("batch_detail", { batchId });

// `convertFileSrc` codificaría la barra de «mini/12»: se usa solo para la base.
const url = (path: string) => `${convertFileSrc("", "renombrador-media")}${path}?sesion=${session}`;

/** URL de un MP4 o MP3 (src-tauri/src/media.rs). Los ids se repiten al reabrir
 *  la aplicación y WebView2 puede reutilizar lo que ya cargó de una misma URL:
 *  sin la sesión se vería la vista previa de otro archivo. */
export const mediaUrl = (id: ItemId) => url(String(id));
export const thumbnailUrl = (id: ItemId) => url(`mini/${id}`);

/** Los errores de los comandos llegan como texto; cualquier otra cosa se convierte. */
export function errorText(e: unknown): string {
  return typeof e === "string" ? e : e instanceof Error ? e.message : String(e);
}
