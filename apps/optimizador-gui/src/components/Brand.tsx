// Marca compartida por toda la app.

export const BRAND = "SilverWebs";

/** Versión de package.json, inyectada por Vite (`define` en vite.config.ts). */
export const APP_VERSION = __APP_VERSION__;

/** Margen común a la cabecera, la cinta y los paneles. */
export const CONTAINER = "mx-auto w-full max-w-[120rem] px-5";

/** Etiqueta discreta «by SilverWebs». No hay pie: ese alto es para los paneles. */
export function BrandTag() {
  return (
    <span className="text-xs font-normal text-slate-500">
      by {BRAND} · v{APP_VERSION}
    </span>
  );
}
