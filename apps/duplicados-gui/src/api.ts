// Tipos y llamadas al backend (src-tauri/src/commands.rs y session.rs). Los
// archivos se identifican por id: la única ruta que envía la ventana es la
// carpeta donde crear la cuarentena, y el backend la valida.

import { Channel, convertFileSrc, invoke } from "@tauri-apps/api/core";

export type FileKind = "jpg" | "png" | "webp" | "pdf" | "mp4" | "mp3";
/** Como `FileKind::is_image`: los formatos que se comparan por aspecto. */
const IMAGE_KINDS: readonly FileKind[] = ["jpg", "png", "webp"];
/** ¿Los formatos elegidos incluyen imágenes? Ninguno elegido = todos. */
export const includesImages = (kinds: ReadonlySet<FileKind>) => kinds.size === 0 || IMAGE_KINDS.some((k) => kinds.has(k));
export type GroupKind = "exact" | "similar";
export type Similarity = "strict" | "balanced" | "wide";
export type KeepRule = "oldest" | "newest" | "shortestPath" | "highestResolution";

export interface DupFile {
  id: number;
  path: string;
  kind: FileKind;
  size: number;
  modifiedMs: number | null;
  createdMs: number | null;
  width: number | null;
  height: number | null;
  /** Solo en similares: distancia de Hamming (0 a 64) a la referencia. */
  distance: number | null;
  /** "F:\\" si su unidad no tiene Papelera: irá a la cuarentena de ahí. */
  quarantineRoot: string | null;
}

export interface Group {
  id: number;
  kind: GroupKind;
  reclaimable: number;
  hash: string | null;
  files: DupFile[];
}

export interface Results {
  groups: Group[];
  exactGroups: number;
  similarGroups: number;
  reclaimableText: string;
}

export interface PathError {
  path: string;
  message: string;
}

export interface ScanRequest {
  roots: string[];
  kinds: FileKind[];
  minSize: number;
  similarity: Similarity | null;
}

export interface ScanSummary {
  cancelled: boolean;
  files: number;
  bytes: number;
  hardLinks: number;
  linksSkipped: number;
  cloudSkipped: number;
  quarantinesSkipped: number;
  errors: PathError[];
  errorTotal: number;
  results: Results;
}

/** Dónde apartar los archivos de una unidad sin Papelera: `parent\\name`. */
export interface QuarantineChoice {
  /** "F:\\" */
  root: string;
  parent: string;
  name: string;
}

export interface QuarantineSummary {
  root: string;
  folder: string;
  moved: number;
  movedText: string;
}

export interface RemovalSummary {
  /** Llegaron a la Papelera; los de cuarentena van aparte. */
  trashed: number;
  trashedText: string;
  quarantines: QuarantineSummary[];
  errors: PathError[];
  errorTotal: number;
  results: Results;
}

export type Phase = "walk" | "partial" | "full" | "images";

export type ProgressEvent =
  | { event: "phase"; data: { name: Phase } }
  | { event: "begin"; data: { total: number | null } }
  | { event: "update"; data: { done: number; total: number | null; items: number } }
  | { event: "end" };

/** Análisis iniciados desde que se abrió la ventana; ver `mediaUrl`. */
let scans = 0;

export function startScan(request: ScanRequest, onProgress: (e: ProgressEvent) => void): Promise<ScanSummary> {
  scans += 1;
  const channel = new Channel<ProgressEvent>();
  channel.onmessage = onProgress;
  return invoke<ScanSummary>("start_scan", { request, onProgress: channel });
}

export const cancelScan = () => invoke<boolean>("cancel_scan");

/** Olvida el último análisis en el backend: sus ids dejan de valer. */
export const clearResults = () => invoke<void>("clear_results");

/** Ids que sobran al aplicar la regla (la lógica está en duplicados-core). */
export const autoSelect = (rule: KeepRule, only: GroupKind | null) =>
  invoke<number[]>("auto_select", { rule, only });

/** Autoriza las imágenes de un grupo en `asset:` y devuelve sus ids. */
export const authorizePreviews = (group: number) => invoke<number[]>("authorize_previews", { group });

/** URL de un MP4 o MP3 del último análisis (src-tauri/src/media.rs). Los ids se
 *  repiten entre análisis y WebView2 reutiliza en memoria los medios de una
 *  misma URL, aunque reciba `no-store`: sin el número de análisis (que el
 *  backend ignora) podría mostrar el video de otro archivo. */
export const mediaUrl = (id: number) => `${convertFileSrc(String(id), "duplicados-media")}?analisis=${scans}`;

/** Abre un MP4 o MP3 con el programa predeterminado de Windows. */
export const openMedia = (id: number) => invoke<void>("open_media", { id });

/** Una propuesta por cada unidad sin Papelera que haya en `ids`. */
export const suggestQuarantines = (ids: number[]) => invoke<QuarantineChoice[]>("suggest_quarantines", { ids });

/** Se rechaza con un mensaje para el usuario si ahí no se puede crear. */
export const checkQuarantine = (choice: QuarantineChoice) => invoke<void>("check_quarantine", { choice: trimmed(choice) });

/** A la Papelera o, si la unidad no tiene, a la cuarentena elegida. */
export const removeFiles = (ids: number[], confirmedGroups: number[], quarantines: QuarantineChoice[]) =>
  invoke<RemovalSummary>("remove_files", { ids, confirmedGroups, quarantines: quarantines.map(trimmed) });

const trimmed = (choice: QuarantineChoice) => ({ ...choice, name: choice.name.trim() });

/** Abre en el Explorador `quarantines[index]` de la última operación. */
export const openQuarantine = (index: number) => invoke<void>("open_quarantine", { index });

/** Los errores de los comandos llegan como texto; cualquier otra cosa se convierte. */
export function errorText(e: unknown): string {
  return typeof e === "string" ? e : e instanceof Error ? e.message : String(e);
}
