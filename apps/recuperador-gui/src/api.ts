// Tipos y llamadas al backend (src-tauri/src/commands.rs). Los nombres de
// campo coinciden con los `#[serde(rename_all = "camelCase")]` de Rust.

import { Channel, invoke } from "@tauri-apps/api/core";

export type DriveKind = "fixed" | "removable" | "network" | "cdRom" | "ramDisk" | "unknown";

export interface VolumeInfo {
  letter: string; // "F:"
  label: string;
  fileSystem: string;
  totalBytes: number;
  freeBytes: number;
  kind: DriveKind;
  /** Red, subst, Google Drive, WinFsp, Dokan...: no se puede leer como volumen. */
  isVirtual: boolean;
}

export interface SystemInfo {
  volumes: VolumeInfo[];
  elevated: boolean;
}

export type Mode = "ntfs" | "carveFree" | "carveFull";

export interface RecoveryRequest {
  source: string;
  outDir: string;
  mode: Mode;
  types: string[];
  minSize: number;
  dryRun: boolean;
  pathFilter?: string;
  onlyIntact?: boolean;
  /** Solo NTFS: registros marcados; si viene, se ignoran los demás filtros. */
  selectedRecords?: number[];
}

export interface RecoveredItem {
  path: string;
  kind: string;
  size: number;
  detail: string;
}

export interface RecoverySummary {
  mode: Mode;
  outDir: string;
  dryRun: boolean;
  cancelled: boolean;
  bytesProcessed: number;
  items: RecoveredItem[];
  recoveredBytes: number;
  duplicates: number;
  discarded: number;
  rejected: number;
  tooSmall: number;
  /** Imágenes escritas (JPG/PNG), ya autorizadas en el protocolo de assets. */
  previews: string[];
  previewTotal: number;
}

export type Integrity = "intact" | "partial" | "overwritten";

export interface DeletedEntry {
  record: number;
  path: string;
  name: string;
  size: number;
  integrity: Integrity;
  integrityLabel: string;
}

export interface NtfsListing {
  clusterSize: number;
  recordCount: number;
  files: DeletedEntry[];
  unsupported: number;
  corrupt: number;
}

export type ProgressEvent =
  | { event: "begin"; data: { total: number | null } }
  | { event: "update"; data: { done: number; total: number | null; items: number } }
  | { event: "end" };

export const getVolumes = () => invoke<SystemInfo>("get_volumes");

export const relaunchAsAdmin = () => invoke<void>("relaunch_as_admin");

/** Rechaza con el motivo si el destino está en la unidad o disco del origen. */
export const checkDestination = (source: string, outDir: string) =>
  invoke<void>("check_destination", { source, outDir });

export const listNtfsDeleted = (source: string) =>
  invoke<NtfsListing>("list_ntfs_deleted", { source });

export function startRecovery(
  request: RecoveryRequest,
  onProgress: (e: ProgressEvent) => void,
): Promise<RecoverySummary> {
  const channel = new Channel<ProgressEvent>();
  channel.onmessage = onProgress;
  return invoke<RecoverySummary>("start_recovery", { request, onProgress: channel });
}

export const cancelRecovery = () => invoke<boolean>("cancel_recovery");

export const openOutputFolder = () => invoke<void>("open_output_folder");

/** Los errores de los comandos llegan como texto; cualquier otra cosa se convierte. */
export function errorText(e: unknown): string {
  return typeof e === "string" ? e : e instanceof Error ? e.message : String(e);
}
