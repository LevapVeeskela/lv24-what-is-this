import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { AppStateDto } from "./api/state";

const FALLBACK_TITLE = "What is this?";

export function App() {
  const [state, setState] = useState<AppStateDto | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    invoke<AppStateDto>("get_state")
      .then((dto) => {
        if (!cancelled) {
          setState(dto);
          document.title = dto.windowTitle ?? FALLBACK_TITLE;
        }
      })
      .catch((err: unknown) => {
        if (!cancelled) {
          setError(err instanceof Error ? err.message : String(err));
        }
      });
    return () => {
      cancelled = true;
    };
  }, []);

  if (error !== null) {
    return (
      <main className="shell">
        <h1>{FALLBACK_TITLE}</h1>
        <p role="alert">Failed to load state: {error}</p>
      </main>
    );
  }

  if (state === null) {
    return (
      <main className="shell">
        <h1>{FALLBACK_TITLE}</h1>
        <p>Loading…</p>
      </main>
    );
  }

  const provider = state.providers.find((p) => p.id === state.defaultProvider);

  return (
    <main className="shell">
      <header className="header">
        <h1>{state.windowTitle ?? FALLBACK_TITLE}</h1>
        <button type="button" disabled title="Settings (Task 5)">
          Settings
        </button>
      </header>
      <section aria-label="Provider summary">
        <p>
          Provider: {provider !== undefined ? provider.label : "none"} · Model:{" "}
          {provider !== undefined ? provider.model : "—"}
        </p>
        <p>
          Context: {state.contextSummary.fileCount} files ·{" "}
          {state.contextSummary.totalBytes} bytes · ~{state.contextSummary.estimatedTokens}{" "}
          tokens
        </p>
      </section>
      <section aria-label="Chat">
        <p>Chat UI lands in Task 4.</p>
      </section>
    </main>
  );
}
