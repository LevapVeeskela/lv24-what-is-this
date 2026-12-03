import type { Translate } from "./Header";

export function Skeleton({ lines = 3, className = "" }: { lines?: number; className?: string }) {
  return <div className={`skeleton-lines ${className}`} aria-hidden="true">
    {Array.from({ length: lines }, (_, i) => <span key={i} className="skeleton-line" />)}
  </div>;
}

/** A status is announced once; decorative placeholders never become controls. */
export function LoadingBlock({ label, lines = 3 }: { label: string; lines?: number }) {
  return <div className="loading-block" role="status" aria-busy="true">
    <span className="loading-label">{label}</span>
    <Skeleton lines={lines} />
  </div>;
}

export function AppSkeleton({ t }: { t: Translate }) {
  return <main className="app boot-skeleton" role="status" aria-busy="true">
    <span className="visually-hidden">{t("app.loading")}</span>
    <aside className="sidebar" aria-hidden="true">
      <div className="sidebar-brand"><span className="brand-mark">?</span><strong>{t("app.title")}</strong></div>
      <Skeleton lines={1} className="skeleton-button" />
      <Skeleton lines={4} />
      <Skeleton lines={3} />
      <div className="sidebar-footer"><Skeleton lines={1} /></div>
    </aside>
    <section className="chat-main" aria-hidden="true">
      <div className="topbar"><Skeleton lines={1} className="skeleton-toolbar" /></div>
      <div className="boot-center"><span className="skeleton-emblem" /><Skeleton lines={3} /><div className="suggestion-grid"><Skeleton lines={2} /><Skeleton lines={2} /><Skeleton lines={2} /></div></div>
      <div className="composer"><div className="composer-box"><Skeleton lines={2} /></div></div>
    </section>
  </main>;
}
