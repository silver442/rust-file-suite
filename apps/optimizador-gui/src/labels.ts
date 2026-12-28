// Textos para lo que devuelve el motor.

import type { FileKind, Item, MetaKind, Status } from "./api";

export const KIND: Record<FileKind, string> = { jpeg: "JPG", png: "PNG", webp: "WebP", pdf: "PDF" };

export const KIND_TONE: Record<FileKind, string> = {
  jpeg: "bg-sky-500/15 text-sky-300",
  png: "bg-violet-500/15 text-violet-300",
  webp: "bg-emerald-500/15 text-emerald-300",
  pdf: "bg-rose-500/15 text-rose-300",
};

export const STATUS: Record<Status, string> = {
  optimizado: "Optimizado",
  yaOptimizado: "Ya optimizado",
  omitidoFirmado: "Omitido: firmado",
  omitidoCifrado: "Omitido: cifrado",
  omitidoNube: "Omitido: solo nube",
  cancelado: "Cancelado",
  error: "Error",
};

export const META: Record<MetaKind, string> = {
  gps: "ubicación GPS",
  camera: "cámara",
  author: "autor",
  software: "programa",
  date: "fecha",
  description: "título y descripción",
  thumbnail: "miniatura",
  xmp: "XMP",
  iptc: "IPTC",
  text: "textos",
  iccProfile: "perfil de color",
  trailer: "datos adjuntos",
  other: "otros campos",
};

export interface BadgeView {
  text: string;
  tone: string;
  help: string;
}

const AMBER = "border-amber-400/40 bg-amber-500/15 text-amber-200";
const NEUTRAL = "border-slate-600/60 bg-slate-800 text-slate-300";
const BLUE = "border-sky-400/40 bg-sky-500/10 text-sky-200";
const RED = "border-rose-400/40 bg-rose-500/10 text-rose-200";

/** De más a menos importante: si no caben todos, los últimos se resumen. */
export function badges(item: Item): BadgeView[] {
  const has = new Set(item.badges);
  const list: BadgeView[] = [];
  const add = (on: boolean, text: string, tone: string, help: string) => {
    if (on) list.push({ text, tone, help });
  };
  add(has.has("cloudOnly"), "Solo nube", BLUE, "Solo está en la nube: no se lee para no descargarlo");
  add("Err" in item.content && !has.has("cloudOnly"), "No se puede leer", RED, "Err" in item.content ? item.content.Err : "");
  add(has.has("encrypted"), "Cifrado", RED, "PDF protegido con contraseña o permisos: se omite siempre");
  add(has.has("signed"), "Firmado", BLUE, "PDF con firma digital: modificarlo la invalidaría");
  add(has.has("gps"), "GPS", AMBER, "Revela dónde se tomó");
  const people = [has.has("author") && "Autor", has.has("camera") && "Cámara"].filter(Boolean).join(" · ");
  add(people !== "", people, NEUTRAL, "Identifica a la persona o al equipo");
  add(has.has("heavyXmp"), "XMP pesado", NEUTRAL, "Bloque de datos de programas de edición, de más de 16 KiB");
  add(has.has("exifThumbnail"), "Miniatura", NEUTRAL, "Lleva dentro una copia pequeña de la imagen");
  add(has.has("heavyText"), "Textos", NEUTRAL, "Comentarios o textos incrustados de más de 16 KiB");
  add(item.mismatch, "Extensión", NEUTRAL, `El contenido es ${KIND[item.kind]}, no lo que dice su extensión`);
  return list;
}

export function dimensions(item: Item): string {
  if ("Err" in item.content) return "—";
  const content = item.content.Ok;
  if ("image" in content) return `${content.image.width}×${content.image.height}`;
  if (content.pdf.encrypted) return "Protegido";
  return content.pdf.pages === 1 ? "1 página" : `${content.pdf.pages} páginas`;
}
