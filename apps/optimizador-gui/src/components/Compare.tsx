import { type PointerEvent, useEffect, useRef, useState } from "react";
import { type Item, type Preview, originalUrl, resultUrl } from "../api";
import { KIND } from "../labels";
import { BUTTON, chip } from "./ui";

interface Props {
  item: Item;
  preview: Preview;
  /** Dimensiones con que se ve el original. */
  size: { width: number; height: number };
}

/** Deslizador Antes/Después. Las dos imágenes ocupan el mismo recuadro, así que
 *  coinciden aunque el resultado tenga menos píxeles. */
function Slider({ item, preview, size, natural = false }: Props & { natural?: boolean }) {
  const [at, setAt] = useState(50);
  const [failed, setFailed] = useState<string | null>(null);
  const box = useRef<HTMLDivElement>(null);
  const before = originalUrl(item.id);
  const after = resultUrl(preview.previewId);

  function move(e: PointerEvent) {
    const rect = box.current?.getBoundingClientRect();
    if (rect) setAt(Math.min(100, Math.max(0, ((e.clientX - rect.left) * 100) / rect.width)));
  }
  const image = "absolute inset-0 h-full w-full object-contain";
  // A tamaño real: un píxel de la imagen por píxel de la pantalla.
  const scale = window.devicePixelRatio || 1;
  const style = natural ? { width: size.width / scale, height: size.height / scale } : { aspectRatio: `${size.width} / ${size.height}` };

  if (failed === before || failed === after) {
    return <p className="p-6 text-center text-sm text-slate-500">La imagen no se puede mostrar aquí, pero sí optimizar.</p>;
  }
  return (
    <div
      ref={box}
      style={style}
      onPointerDown={(e) => {
        e.currentTarget.setPointerCapture(e.pointerId);
        move(e);
      }}
      onPointerMove={(e) => e.buttons === 1 && move(e)}
      className={`relative touch-none overflow-hidden bg-[repeating-conic-gradient(#1e293b_0_25%,#0f172a_0_50%)] bg-[length:16px_16px] select-none ${
        natural ? "m-auto shrink-0" : "max-h-full w-full"
      }`}
    >
      <img src={after} alt="Después" draggable={false} onError={() => setFailed(after)} className={image} style={{ clipPath: `inset(0 0 0 ${at}%)` }} />
      <img src={before} alt="Antes" draggable={false} onError={() => setFailed(before)} className={image} style={{ clipPath: `inset(0 ${100 - at}% 0 0)` }} />
      <div className="pointer-events-none absolute inset-y-0 w-0.5 -translate-x-1/2 bg-white shadow-[0_0_4px_#000]" style={{ left: `${at}%` }}>
        <span className="absolute top-1/2 left-1/2 flex h-7 w-7 -translate-1/2 items-center justify-center rounded-full bg-white text-xs font-bold text-slate-900 shadow-lg">
          ⇔
        </span>
      </div>
      <input
        type="range"
        min={0}
        max={100}
        value={Math.round(at)}
        onChange={(e) => setAt(Number(e.target.value))}
        aria-label="Cuánto se ve de la imagen original"
        className="peer pointer-events-none absolute bottom-0 opacity-0"
      />
      <span className="pointer-events-none absolute inset-0 peer-focus-visible:ring-2 peer-focus-visible:ring-sky-400 peer-focus-visible:ring-inset" />
      <span className="pointer-events-none absolute top-2 left-2 rounded bg-slate-950/80 px-1.5 py-0.5 text-[11px] text-slate-200">Antes · {KIND[item.kind]}</span>
      <span className="pointer-events-none absolute top-2 right-2 rounded bg-slate-950/80 px-1.5 py-0.5 text-[11px] text-emerald-200">
        Después · {KIND[preview.kind]}
      </span>
    </div>
  );
}

export function Compare(p: Props) {
  const [big, setBig] = useState(false);
  return (
    <div className="space-y-2">
      {/* Una foto vertical a todo el ancho no cabría entera en el panel. */}
      <div
        className="mx-auto overflow-hidden rounded-lg border border-slate-800"
        style={{ width: `min(100%, calc(44vh * ${p.size.width / p.size.height}))` }}
      >
        <Slider {...p} />
      </div>
      <button onClick={() => setBig(true)} className={`${BUTTON} w-full`}>
        Ampliar para comparar el detalle
      </button>
      {big && <BigCompare {...p} onClose={() => setBig(false)} />}
    </div>
  );
}

function BigCompare(p: Props & { onClose: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  const scroller = useRef<HTMLDivElement>(null);
  const [natural, setNatural] = useState(false);
  const { width, height } = p.size;

  useEffect(() => {
    const element = dialog.current;
    element?.showModal();
    return () => element?.close();
  }, []);
  // A tamaño real se empieza por el centro, donde suele estar lo importante.
  useEffect(() => {
    const box = scroller.current;
    if (natural && box) box.scrollTo((box.scrollWidth - box.clientWidth) / 2, (box.scrollHeight - box.clientHeight) / 2);
  }, [natural]);

  return (
    <dialog
      ref={dialog}
      aria-label={`Comparación de ${p.item.name}`}
      onCancel={(e) => {
        e.preventDefault();
        p.onClose();
      }}
      className="m-auto h-[94vh] max-h-none w-[96vw] max-w-none rounded-xl border border-slate-700 bg-slate-900 text-slate-200 backdrop:bg-slate-950/80"
    >
      <div className="flex h-full flex-col">
        <div className="flex items-center gap-3 border-b border-slate-800 px-4 py-3">
          <span className="min-w-0 flex-1 truncate font-medium">{p.item.name}</span>
          <button aria-pressed={!natural} onClick={() => setNatural(false)} className={chip(!natural)}>
            Ajustar
          </button>
          <button aria-pressed={natural} onClick={() => setNatural(true)} className={chip(natural)}>
            Tamaño real (100 %)
          </button>
          <button onClick={p.onClose} className={BUTTON}>
            Cerrar
          </button>
        </div>
        <div ref={scroller} className="flex min-h-0 flex-1 overflow-auto bg-slate-950 p-3">
          {natural ? (
            <Slider {...p} natural />
          ) : (
            // El recuadro más grande con la proporción de la imagen que cabe.
            <div className="m-auto" style={{ width: `min(100%, calc((94vh - 6rem) * ${width / height}))` }}>
              <Slider {...p} />
            </div>
          )}
        </div>
      </div>
    </dialog>
  );
}
