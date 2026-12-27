import { useCallback, useEffect, useRef, useState } from "react";
import { type Item, mediaUrl, thumbnailUrl } from "../api";
import { formatDuration } from "../format";
import { splitName } from "../rows";

const BOX = "flex h-10 w-[72px] shrink-0 items-center justify-center overflow-hidden rounded bg-slate-950 text-slate-500";

/** Lo que tarda una fila en cargar su vista previa: al desplazarse deprisa,
 *  las que solo pasan no piden nada. */
const DELAY_MS = 150;

/** Solo suena uno a la vez. */
let playing: HTMLMediaElement | null = null;

/** `suspended`: se está renombrando, así que ningún reproductor puede estar
 *  montado. Al desmontarse, cada uno suelta su archivo. */
export function RowPreview({ item, suspended }: { item: Item; suspended: boolean }) {
  const [ready, setReady] = useState(false);
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    const timer = setTimeout(() => setReady(true), DELAY_MS);
    return () => clearTimeout(timer);
  }, []);

  if (item.preview === null || failed) {
    const ext = splitName(item.name)[1].slice(1, 6).toUpperCase();
    return (
      <div className={`${BOX} text-[10px] font-semibold`} title={failed ? "Sin vista previa" : undefined}>
        {ext || "—"}
      </div>
    );
  }
  if (!ready) return <div className={BOX} />;
  if (item.preview === "image") {
    return (
      <div className={BOX}>
        <img
          src={thumbnailUrl(item.id)}
          alt=""
          draggable={false}
          onError={() => setFailed(true)}
          className="max-h-full max-w-full object-contain"
        />
      </div>
    );
  }
  if (suspended) return <div className={BOX}>▶</div>;
  return <Player item={item} isVideo={item.preview === "video"} onFail={() => setFailed(true)} />;
}

function Player({ item, isVideo, onFail }: { item: Item; isVideo: boolean; onFail: () => void }) {
  const element = useRef<HTMLMediaElement | null>(null);
  const [active, setActive] = useState(false);
  const [duration, setDuration] = useState<string | null>(null);
  // #t=0.5: la miniatura es el fotograma de ese instante; el primero suele ser negro.
  const src = mediaUrl(item.id) + (isVideo ? "#t=0.5" : "");

  // El `src` se pone y se quita aquí, no en el JSX, para soltar el archivo al
  // desmontar. Se quita el atributo porque `src = ""` dispararía `onError`.
  const attach = useCallback(
    (media: HTMLMediaElement | null) => {
      if (!media) return;
      element.current = media;
      media.src = src;
      return () => {
        media.pause();
        media.removeAttribute("src");
        media.load();
        if (playing === media) playing = null;
        element.current = null;
      };
    },
    [src],
  );

  function toggle() {
    const media = element.current;
    if (!media) return;
    if (!media.paused) return media.pause();
    if (playing !== media) playing?.pause();
    playing = media;
    // Se rechaza si se pausa o se desmonta antes de empezar: no es un fallo.
    media.play().catch(() => {});
  }

  const common = {
    preload: "metadata",
    onError: onFail,
    onPlay: () => setActive(true),
    onPause: () => setActive(false),
    onLoadedMetadata: (e: { currentTarget: HTMLMediaElement }) => {
      const media = e.currentTarget;
      // Un códec de video no admitido carga solo el audio, sin ningún error.
      if (media instanceof HTMLVideoElement && media.videoWidth === 0) onFail();
      setDuration(formatDuration(media.duration));
    },
  } as const;

  return (
    <div className={`${BOX} relative`}>
      {isVideo ? (
        <video ref={attach} {...common} playsInline className="h-full w-full object-contain" />
      ) : (
        <audio ref={attach} {...common} />
      )}
      <button
        onClick={toggle}
        aria-label={`${active ? "Pausar" : "Reproducir"} ${item.name}`}
        className={`absolute inset-0 flex items-center justify-center gap-1 text-xs hover:text-sky-300 ${
          isVideo ? `text-slate-100 transition-opacity [text-shadow:0_1px_2px_#000] ${active ? "opacity-0 hover:opacity-100" : ""}` : "text-slate-300"
        }`}
      >
        <span aria-hidden>{active ? "❚❚" : "▶"}</span>
        <span className="font-mono text-[10px]">{duration ?? ""}</span>
      </button>
    </div>
  );
}
