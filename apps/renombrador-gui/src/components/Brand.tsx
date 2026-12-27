// Marca y elementos de pie compartidos por toda la app.

export const BRAND = "SilverWebs";

/** Versión de package.json, inyectada por Vite (`define` en vite.config.ts). */
export const APP_VERSION = __APP_VERSION__;

/** Contenedor centrado común a header, main y footer: así todo queda
 *  alineado al mismo ancho y margen. */
export const CONTAINER = "mx-auto w-full max-w-6xl px-6";

/** Etiqueta discreta «by SilverWebs». */
export function BrandTag() {
  return <span className="text-xs font-normal text-slate-500">by {BRAND}</span>;
}

export function AppFooter() {
  return (
    <footer className="border-t border-slate-800/60">
      <div className={`${CONTAINER} py-3 text-xs text-slate-600`}>
        by {BRAND} · v{APP_VERSION}
      </div>
    </footer>
  );
}
