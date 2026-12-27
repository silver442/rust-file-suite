import { type PointerEvent, useEffect, useRef, useState } from "react";

interface Handlers<K> {
  /** El puntero está en (x, y): mueve `key` si corresponde. */
  onMove: (key: K, x: number, y: number) => void;
  /** Escape: deja la lista como estaba. */
  onCancel: () => void;
}

/** Arrastre con eventos de puntero. No se usa el de HTML5 porque Tauri lo
 *  desactiva en Windows para poder recibir carpetas soltadas del Explorador. */
export function useDrag<K>(handlers: Handlers<K>) {
  const [dragging, setDragging] = useState<K | null>(null);
  const latest = useRef(handlers);
  useEffect(() => {
    latest.current = handlers;
  });

  useEffect(() => {
    if (dragging === null) return;
    let point: [number, number] | null = null;
    let frame = 0;
    // En cada fotograma, no en cada evento: la lista puede desplazarse sola
    // con el puntero quieto en el borde.
    const tick = () => {
      if (point) latest.current.onMove(dragging, ...point);
      frame = requestAnimationFrame(tick);
    };
    frame = requestAnimationFrame(tick);
    const move = (e: globalThis.PointerEvent) => (point = [e.clientX, e.clientY]);
    const stop = () => setDragging(null);
    const key = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      latest.current.onCancel();
      stop();
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", stop);
    window.addEventListener("pointercancel", stop);
    window.addEventListener("keydown", key);
    return () => {
      cancelAnimationFrame(frame);
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", stop);
      window.removeEventListener("pointercancel", stop);
      window.removeEventListener("keydown", key);
    };
  }, [dragging]);

  function start(e: PointerEvent, key: K) {
    if (e.button !== 0) return;
    e.preventDefault(); // sin seleccionar texto al arrastrar
    setDragging(key);
  }

  return { dragging, start };
}
