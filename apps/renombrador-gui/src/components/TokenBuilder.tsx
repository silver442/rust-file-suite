import { useRef } from "react";
import { type Block, type Config, TOKENS, type TokenKind, textBlock, tokenBlock, uses } from "../recipe";
import { moveTo } from "../rows";
import { useDrag } from "../useDrag";

const NAMES: Record<TokenKind, string> = {
  Carpeta: "Carpeta",
  Contador: "Contador",
  Orientacion: "Orientación H/V/C",
  Fecha: "Fecha",
  Original: "Original",
};

const SEPARATORS = [
  { text: "_", title: "_" },
  { text: "-", title: "-" },
  { text: "", title: "Texto" },
];

const ADD =
  "rounded-md border border-dashed border-slate-600 px-2.5 py-1 text-sm text-slate-300 hover:border-sky-400 hover:text-sky-200 disabled:cursor-not-allowed disabled:opacity-30";

interface Props {
  config: Config;
  disabled: boolean;
  onChange: (blocks: Block[]) => void;
}

/** Fichas que forman el nombre: se agregan, se quitan y se arrastran. */
export function TokenBuilder({ config, disabled, onChange }: Props) {
  const { blocks } = config;
  const list = useRef<HTMLUListElement>(null);
  const before = useRef(blocks);

  const { dragging, start } = useDrag<number>({
    onMove: (key, x, y) => {
      const from = blocks.findIndex((b) => b.key === key);
      const boxes = [...(list.current?.children ?? [])].map((c) => c.getBoundingClientRect());
      const to = boxes.findIndex((r) => x >= r.left && x <= r.right && y >= r.top && y <= r.bottom);
      const [box, own] = [boxes[to], boxes[from]];
      if (!box || !own || to === from) return;
      // Solo al pasar de la mitad: con anchos distintos, cambiar antes haría
      // que las dos fichas se alternaran sin parar.
      const sameLine = Math.abs(box.top - own.top) < own.height / 2;
      const middle = (box.left + box.right) / 2;
      if (sameLine && (to > from ? x < middle : x > middle)) return;
      onChange(moveTo(blocks, from, to));
    },
    onCancel: () => onChange(before.current),
  });

  function addToken(kind: TokenKind) {
    // Entre dos datos seguidos hace falta un separador, salvo en «ImgH01».
    const last = blocks.at(-1);
    const joined = !last || last.kind === "Texto" || last.kind === "Orientacion";
    onChange([...blocks, ...(joined ? [] : [textBlock("_")]), tokenBlock(kind)]);
  }

  function nudge(index: number, by: number) {
    const to = index + by;
    if (to >= 0 && to < blocks.length) onChange(moveTo(blocks, index, to));
  }

  return (
    <div className="space-y-3">
      <ul
        ref={list}
        aria-label="Fichas del nombre"
        className="flex min-h-14 flex-wrap items-center gap-2 rounded-lg border border-slate-800 bg-slate-900 p-3"
      >
        {blocks.length === 0 && <li className="text-sm text-slate-500">Agrega al menos una ficha.</li>}
        {blocks.map((b, i) => (
          <li
            key={b.key}
            className={`flex items-center rounded-md border text-sm ${
              b.kind === "Texto" ? "border-slate-600 bg-slate-800 text-slate-200" : "border-sky-500/50 bg-sky-500/15 text-sky-100"
            } ${dragging === b.key ? "opacity-70 ring-2 ring-sky-400" : ""}`}
          >
            <button
              disabled={disabled}
              onPointerDown={(e) => {
                before.current = blocks;
                start(e, b.key);
              }}
              onKeyDown={(e) => {
                if (e.key === "ArrowLeft") nudge(i, -1);
                else if (e.key === "ArrowRight") nudge(i, 1);
              }}
              title="Arrastra para mover, o usa las flechas ← →"
              aria-label={`Mover ${b.kind === "Texto" ? `el texto «${b.text}»` : NAMES[b.kind]}`}
              className="flex cursor-grab touch-none items-center gap-1.5 py-1.5 pl-2 active:cursor-grabbing"
            >
              <span aria-hidden className="text-slate-500">
                ⠿
              </span>
              {b.kind !== "Texto" && NAMES[b.kind]}
            </button>
            {b.kind === "Texto" && (
              <input
                value={b.text}
                disabled={disabled}
                placeholder="texto"
                aria-label="Texto fijo"
                spellCheck={false}
                autoFocus={b.text === ""}
                onChange={(e) => onChange(blocks.map((x) => (x.key === b.key ? { ...b, text: e.target.value } : x)))}
                style={{ width: `${Math.max(b.text.length, b.text ? 1 : 5) + 1.5}ch` }}
                className="ml-1 rounded bg-slate-950/60 py-0.5 text-center font-mono text-slate-100 outline-none focus:ring-1 focus:ring-sky-400"
              />
            )}
            <button
              disabled={disabled}
              onClick={() => onChange(blocks.filter((x) => x.key !== b.key))}
              aria-label={`Quitar ${b.kind === "Texto" ? `el texto «${b.text}»` : NAMES[b.kind]}`}
              className="px-2 py-1.5 text-slate-500 hover:text-rose-300"
            >
              ✕
            </button>
          </li>
        ))}
      </ul>
      <div className="flex flex-wrap items-center gap-2">
        <span className="text-xs text-slate-500">Agregar:</span>
        {TOKENS.map((kind) => (
          <button key={kind} onClick={() => addToken(kind)} disabled={disabled || uses(config, kind)} className={ADD}>
            + {NAMES[kind]}
          </button>
        ))}
        <span className="mx-1 h-5 w-px bg-slate-700" />
        {SEPARATORS.map((s) => (
          <button
            key={s.title}
            onClick={() => onChange([...blocks, textBlock(s.text)])}
            disabled={disabled}
            aria-label={s.text ? `Agregar el separador ${s.text}` : "Agregar un texto fijo"}
            className={`${ADD} ${s.text ? "font-mono" : ""}`}
          >
            + {s.title}
          </button>
        ))}
      </div>
    </div>
  );
}
