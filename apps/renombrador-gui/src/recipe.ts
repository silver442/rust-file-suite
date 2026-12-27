// La configuración tal como se edita en la ventana y su paso a la `Recipe` del
// motor, que es quien decide los nombres.

import type { CaseMode, DateFormat, DateSource, Orientation, Padding, PreviewOptions, Recipe, Rule } from "./api";

export const TOKENS = ["Carpeta", "Contador", "Orientacion", "Fecha", "Original"] as const;
export type TokenKind = (typeof TOKENS)[number];

/** Una ficha del constructor. `key` la identifica al reordenar. */
export type Block = { key: number; kind: TokenKind } | { key: number; kind: "Texto"; text: string };

export interface Config extends PreviewOptions {
  blocks: Block[];
  start: number;
  starts: Partial<Record<Orientation, number>>;
  padding: Padding;
  perOrientation: boolean;
  labels: Record<Orientation, string>;
  dateSource: DateSource;
  dateFormat: DateFormat;
  /** Separador de «limpiar», o `null` si no se limpia. */
  clean: "_" | "-" | null;
  find: string;
  with: string;
  regex: boolean;
  ignoreCase: boolean;
  caseMode: CaseMode | null;
  normalizeExtension: boolean;
}

let nextKey = 0;
export const textBlock = (text: string): Block => ({ key: nextKey++, kind: "Texto", text });
export const tokenBlock = (kind: TokenKind): Block => ({ key: nextKey++, kind });

/** Inversa de `Template::from_str`; solo recibe plantillas que escribió el motor. */
function parseTemplate(template: string): Block[] {
  const blocks: Block[] = [];
  let text = "";
  for (const [part] of template.matchAll(/\[\[|\[[^\]]*\]|[^[]+/g)) {
    const kind = TOKENS.find((t) => part === `[${t}]`);
    if (!kind) {
      text += part === "[[" ? "[" : part;
      continue;
    }
    if (text) blocks.push(textBlock(text));
    text = "";
    blocks.push(tokenBlock(kind));
  }
  if (text) blocks.push(textBlock(text));
  return blocks;
}

/** `keep`: ajustes que no dependen de la plantilla y se conservan al cambiarla. */
export function fromRecipe(recipe: Recipe, keep?: Config): Config {
  const config: Config = {
    blocks: parseTemplate(recipe.template),
    start: recipe.counter.start,
    starts: recipe.counter.starts,
    padding: recipe.counter.padding,
    perOrientation: recipe.counter.perOrientation,
    labels: recipe.orientation,
    dateSource: recipe.dateSource,
    dateFormat: recipe.dateFormat,
    clean: null,
    find: "",
    with: "",
    regex: false,
    ignoreCase: false,
    caseMode: null,
    normalizeExtension: keep?.normalizeExtension ?? recipe.normalizeExtension,
    sanitize: keep?.sanitize ?? false,
    suffix: keep?.suffix ?? false,
    fillGaps: keep?.fillGaps ?? false,
  };
  for (const rule of recipe.rules) {
    if (rule.kind === "clean") config.clean = rule.separator;
  }
  return config;
}

export function toRecipe(c: Config): Recipe {
  const rules: Rule[] = [];
  // Primero se busca, sobre el nombre tal como lo ve el usuario: si se limpiara
  // antes, « - » ya no aparecería.
  if (c.find) rules.push({ kind: "replace", find: c.find, with: c.with, regex: c.regex, ignoreCase: c.ignoreCase });
  if (c.clean) rules.push({ kind: "clean", separator: c.clean });
  if (c.caseMode) rules.push({ kind: "case", mode: c.caseMode });
  return {
    template: c.blocks.map((b) => (b.kind === "Texto" ? b.text.replaceAll("[", "[[") : `[${b.kind}]`)).join(""),
    counter: { start: c.start, step: 1, padding: c.padding, perOrientation: c.perOrientation, starts: c.starts },
    orientation: c.labels,
    dateSource: c.dateSource,
    dateFormat: c.dateFormat,
    rules,
    normalizeExtension: c.normalizeExtension,
  };
}

export const uses = (c: Config, kind: TokenKind) => c.blocks.some((b) => b.kind === kind);

/** Como `Recipe::needs_metadata`: hay que abrir las imágenes. */
export const needsMetadata = (c: Config) =>
  uses(c, "Orientacion") || (uses(c, "Fecha") && c.dateSource === "metadatoOArchivo");
