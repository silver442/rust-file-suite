import { type KeyboardEvent, type SyntheticEvent, useId, useRef, useState } from "react";

/** Hacia dónde se despliega el globo respecto al ícono: `left` lo ancla por
 *  la izquierda (crece hacia la derecha), `right` por la derecha (crece hacia
 *  la izquierda) y `center` lo centra. */
export type TooltipAlign = "left" | "center" | "right";

interface Props {
  text: string;
  /** Nombre accesible del botón (lo lee el lector de pantalla). */
  label?: string;
  align?: TooltipAlign;
  /** Se despliega hacia abajo: para lo que está junto al borde superior. */
  below?: boolean;
}

const BUBBLE: Record<TooltipAlign, string> = {
  left: "left-0",
  center: "left-1/2 -translate-x-1/2",
  right: "right-0",
};

const ARROW: Record<TooltipAlign, string> = {
  left: "left-[3px]",
  center: "left-1/2 -translate-x-1/2",
  right: "right-[3px]",
};

/** Ancho del globo (`w-64`) y margen mínimo con el borde de la ventana. */
const WIDTH = 256;
const MARGIN = 8;

/** Si la alineación pedida sacaría el globo de la ventana, la que cabe. */
function fit(align: TooltipAlign, icon: DOMRect): TooltipAlign {
  const roomLeft = icon.right - MARGIN; // espacio si crece hacia la izquierda
  const roomRight = window.innerWidth - icon.left - MARGIN; // si crece hacia la derecha
  const center = icon.left + icon.width / 2;
  const overflows = {
    left: roomRight < WIDTH,
    right: roomLeft < WIDTH,
    center: center - WIDTH / 2 < MARGIN || center + WIDTH / 2 > window.innerWidth - MARGIN,
  };
  if (!overflows[align]) return align;
  return roomRight >= roomLeft ? "left" : "right";
}

/** Ícono «?» con un globo de ayuda. Se muestra con hover y con foco de
 *  teclado (`:focus-visible`) solo con CSS (`peer-*`); justo antes se
 *  comprueba que la alineación quepa en la ventana. El clic no se propaga,
 *  así que puede ir sobre una tarjeta seleccionable sin cambiar la selección.
 *
 *  La raíz es `relative` para anclar el globo: para colocar el ícono con
 *  `absolute`, envuélvelo en un contenedor posicionado. */
export function HelpTooltip({ text, label = "Más información", align = "right", below = false }: Props) {
  const id = useId();
  const button = useRef<HTMLButtonElement>(null);
  const [placed, setPlaced] = useState<TooltipAlign>(align);

  const place = () => {
    if (button.current) setPlaced(fit(align, button.current.getBoundingClientRect()));
  };
  const stop = (e: SyntheticEvent) => {
    e.preventDefault();
    e.stopPropagation();
  };
  const onKeyDown = (e: KeyboardEvent<HTMLButtonElement>) => {
    if (e.key === "Escape") e.currentTarget.blur();
    else if (e.key === "Enter" || e.key === " ") stop(e);
  };

  return (
    <span className="relative inline-flex">
      <button
        ref={button}
        type="button"
        aria-label={label}
        aria-describedby={id}
        onClick={stop}
        onMouseDown={(e) => e.stopPropagation()}
        onMouseEnter={place}
        onFocus={place}
        onKeyDown={onKeyDown}
        className="peer flex h-4 w-4 cursor-help items-center justify-center rounded-full border border-slate-500 text-[10px] leading-none font-semibold text-slate-400 transition hover:border-sky-400 hover:text-sky-300 focus:outline-none focus-visible:border-sky-400 focus-visible:text-sky-300 focus-visible:ring-2 focus-visible:ring-sky-400/50"
      >
        ?
      </button>
      <span
        role="tooltip"
        id={id}
        className={`pointer-events-none invisible absolute ${BUBBLE[placed]} ${below ? "top-full mt-2" : "bottom-full mb-2"} z-50 w-64 rounded-md bg-slate-800 px-3 py-2 text-left text-xs leading-relaxed font-normal whitespace-normal text-slate-100 normal-case opacity-0 shadow-lg shadow-black/40 transition-opacity duration-150 peer-hover:visible peer-hover:opacity-100 peer-focus-visible:visible peer-focus-visible:opacity-100`}
      >
        {text}
        <span className={`absolute ${below ? "bottom-full border-b-slate-800" : "top-full border-t-slate-800"} ${ARROW[placed]} border-[5px] border-transparent`} />
      </span>
    </span>
  );
}
