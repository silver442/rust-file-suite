import type { ReactNode } from "react";

export const chip = (active: boolean) =>
  `rounded-full border px-3 py-1 text-sm transition disabled:opacity-40 ${
    active ? "border-sky-400 bg-sky-500/15 text-sky-200" : "border-slate-700 text-slate-400 hover:border-slate-500"
  }`;

export const BUTTON =
  "rounded-md border border-slate-700 bg-slate-900 px-3 py-1.5 text-sm hover:border-slate-500 disabled:cursor-not-allowed disabled:opacity-40";
export const PRIMARY =
  "rounded-md bg-sky-500 px-5 py-2 text-sm font-semibold text-slate-950 hover:bg-sky-400 disabled:cursor-not-allowed disabled:bg-slate-700 disabled:text-slate-400";
export const INPUT =
  "rounded-md border border-slate-700 bg-slate-900 px-2 py-1 text-sm text-slate-100 outline-none focus:border-sky-400 disabled:opacity-40";
export const HEADING = "flex items-center gap-2 text-sm font-semibold tracking-wide text-slate-400 uppercase";

export function Label({ children }: { children: ReactNode }) {
  return <div className="mb-2 flex items-center gap-1.5 text-xs font-medium text-slate-400">{children}</div>;
}

export function Switch(p: { on: boolean; disabled?: boolean; onChange: (on: boolean) => void; children: ReactNode }) {
  return (
    <button
      role="switch"
      aria-checked={p.on}
      onClick={() => p.onChange(!p.on)}
      disabled={p.disabled}
      className="flex items-center gap-2 py-1 text-left text-sm text-slate-300 disabled:opacity-40"
    >
      <span className={`relative h-5 w-9 shrink-0 rounded-full transition ${p.on ? "bg-sky-500" : "bg-slate-700"}`}>
        <span className={`absolute top-0.5 h-4 w-4 rounded-full bg-white transition-all ${p.on ? "left-4.5" : "left-0.5"}`} />
      </span>
      {p.children}
    </button>
  );
}

export function Chips<T extends string>(p: {
  label: string;
  value: T;
  options: readonly { id: T; title: string }[];
  disabled?: boolean;
  onChange: (v: T) => void;
}) {
  return (
    <div role="group" aria-label={p.label} className="flex flex-wrap gap-2">
      {p.options.map((o) => (
        <button
          key={o.id}
          aria-pressed={p.value === o.id}
          onClick={() => p.onChange(o.id)}
          disabled={p.disabled}
          className={chip(p.value === o.id)}
        >
          {o.title}
        </button>
      ))}
    </div>
  );
}

const TONES = {
  info: "border-sky-500/30 bg-sky-500/10 text-sky-100",
  good: "border-emerald-500/30 bg-emerald-500/10 text-emerald-200",
  warn: "border-amber-500/30 bg-amber-500/10 text-amber-200",
  bad: "border-rose-500/30 bg-rose-500/10 text-rose-200",
};

export function Notice(p: { tone: keyof typeof TONES; actions?: ReactNode; onClose?: () => void; children: ReactNode }) {
  return (
    <div role={p.tone === "bad" ? "alert" : "status"} className={`flex flex-wrap items-center gap-3 rounded-lg border px-4 py-3 text-sm ${TONES[p.tone]}`}>
      <div className="min-w-0 flex-1 basis-80 space-y-1">{p.children}</div>
      {p.actions && <div className="flex flex-wrap gap-2">{p.actions}</div>}
      {p.onClose && (
        <button onClick={p.onClose} className="self-start hover:text-slate-100" aria-label="Cerrar">
          ✕
        </button>
      )}
    </div>
  );
}

export const NOTICE_BUTTON =
  "rounded-md border border-current/30 px-3 py-1.5 font-medium hover:bg-white/5 disabled:opacity-40";
