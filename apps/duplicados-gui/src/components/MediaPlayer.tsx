import { useCallback, useEffect, useRef, useState } from "react";
import { type DupFile, errorText, mediaUrl, openMedia } from "../api";

/** Lo que solo se sabe cuando WebView2 lee los metadatos. */
export interface MediaInfo {
  /** Segundos. */
  duration: number;
  /** `null` en los audios. */
  width: number | null;
  height: number | null;
}

interface Props {
  file: DupFile;
  className?: string;
  onInfo: (id: number, info: MediaInfo) => void;
}

/** Reproductor de un MP4 o MP3. Al desmontarse suelta el archivo. */
export function MediaPlayer({ file, className = "", onInfo }: Props) {
  const box = useRef<HTMLDivElement>(null);
  const [seen, setSeen] = useState(false);
  const [failed, setFailed] = useState(false);
  const [openError, setOpenError] = useState<string | null>(null);
  const isVideo = file.kind === "mp4";
  // #t=0.5: la miniatura es el fotograma de ese instante; el primero suele ser negro.
  const src = mediaUrl(file.id) + (isVideo ? "#t=0.5" : "");

  // Solo carga lo que llega a verse: un grupo puede tener decenas de videos.
  useEffect(() => {
    const target = box.current;
    if (!target) return;
    const observer = new IntersectionObserver((entries) => {
      if (entries.some((e) => e.isIntersecting)) {
        setSeen(true);
        observer.disconnect();
      }
    });
    observer.observe(target);
    return () => observer.disconnect();
  }, []);

  // El `src` se pone y se quita aquí, no en el JSX, para descargar el archivo
  // al desmontar. Se quita el atributo porque `src = ""` dispararía `onError`.
  const attach = useCallback(
    (media: HTMLMediaElement | null) => {
      if (!media) return;
      media.src = src;
      return () => {
        media.pause();
        media.removeAttribute("src");
        media.load();
      };
    },
    [src],
  );

  function onLoadedMetadata(media: HTMLMediaElement) {
    const video = media instanceof HTMLVideoElement ? media : null;
    // Con un códec de video no admitido (p. ej. HEVC) puede cargar solo el
    // audio, sin ningún error: se nota en que no hay imagen.
    if (video && video.videoWidth === 0) setFailed(true);
    onInfo(file.id, {
      duration: media.duration,
      width: video?.videoWidth || null,
      height: video?.videoHeight || null,
    });
  }

  async function openExternal() {
    setOpenError(null);
    try {
      await openMedia(file.id);
    } catch (e) {
      setOpenError(errorText(e));
    }
  }

  const common = {
    controls: true,
    controlsList: "nodownload",
    preload: "metadata",
    "aria-label": `Reproducir ${file.path}`,
    onError: () => setFailed(true),
  } as const;

  return (
    <div ref={box} className="flex h-full w-full items-center justify-center">
      {failed ? (
        <div className="space-y-2 px-3 text-center text-xs text-slate-400">
          <p>No se puede reproducir aquí: el formato no es compatible o el archivo está dañado.</p>
          <button
            onClick={openExternal}
            className="rounded-md border border-slate-700 bg-slate-900 px-3 py-1 text-slate-200 hover:border-slate-500"
          >
            Abrir en reproductor
          </button>
          {openError && (
            <p role="alert" className="text-rose-300">
              {openError}
            </p>
          )}
        </div>
      ) : !seen ? null : isVideo ? (
        <video
          ref={attach}
          {...common}
          playsInline
          onLoadedMetadata={(e) => onLoadedMetadata(e.currentTarget)}
          className={`h-full w-full object-contain ${className}`}
        />
      ) : (
        <audio
          ref={attach}
          {...common}
          onLoadedMetadata={(e) => onLoadedMetadata(e.currentTarget)}
          className={`w-full px-2 ${className}`}
        />
      )}
    </div>
  );
}
