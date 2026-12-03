// Lazily fetch bounded pages of context accounting; file bodies never cross IPC.
import { useEffect, useState } from "react";
import { getContextFiles } from "../api/chat";
import type { ContextFileDto, ContextFilesPage, ContextSkipReason } from "../api/chat";
import type { MessageKey } from "../i18n";
import { formatBytes } from "./ContextBar";
import type { Translate } from "./Header";
import { LoadingBlock } from "./Skeleton";

const REASONS: Record<ContextSkipReason, MessageKey> = {
  binary: "context.reason.binary",
  too_large: "context.reason.tooLarge",
  secret: "context.reason.secret",
  ignored: "context.reason.ignored",
  symlink: "context.reason.symlink",
  unreadable: "context.reason.unreadable",
  budget: "context.reason.budget",
  too_many_files: "context.reason.tooManyFiles",
};

function statusLabel(t: Translate, file: ContextFileDto): string {
  if (file.status === "included") return t("context.included");
  if (file.status === "truncated") return t("context.partial");
  return t("context.skipped", { reason: t(REASONS[file.status.skipped]) });
}

export function ContextFiles({ t, revision }: { t: Translate; revision: string }) {
  const [offset, setOffset] = useState(0);
  const [attempt, setAttempt] = useState(0);
  const [result, setResult] = useState<{
    revision: string;
    offset: number;
    attempt: number;
    page: ContextFilesPage | null;
  } | null>(null);

  useEffect(() => {
    let cancelled = false;
    const finish = (page: ContextFilesPage | null) => {
      if (!cancelled) setResult({ revision, offset, attempt, page });
    };
    void getContextFiles(revision, offset).then(finish, () => finish(null));
    return () => { cancelled = true; };
  }, [revision, offset, attempt]);

  const current = result?.revision === revision && result.offset === offset &&
    result.attempt === attempt ? result : null;
  const page = current?.page;
  if (current === null) {
    return <LoadingBlock label={t("context.detailsLoading")} />;
  }
  if (page == null) {
    return (
      <div>
        <p role="alert" className="context-line">{t("context.detailsFailed")}</p>
        <button type="button" className="link-button" onClick={() => setAttempt(v => v + 1)}>
          {t("errors.retry")}
        </button>
      </div>
    );
  }
  return (
    <div className="context-details">
      <p className="context-line">{t("context.detailsRange", {
        first: page.total === 0 ? 0 : page.offset + 1,
        last: page.offset + page.files.length,
        total: page.total,
      })}</p>
      <ul className="context-files context-accounting">
        {page.files.map(file => (
          <li key={file.path} title={file.path}>
            <span className="context-file-path">{file.path}</span>
            <span className={`context-file-status file-state-${typeof file.status === "string" ? file.status : "skipped"}`}>
              {statusLabel(t, file)} · {formatBytes(file.included_bytes)} / {formatBytes(file.bytes)}
            </span>
          </li>
        ))}
      </ul>
      <div className="context-actions">
        <button type="button" className="link-button" disabled={page.offset === 0}
          onClick={() => setOffset(Math.max(0, page.offset - 100))}>{t("common.back")}</button>
        <button type="button" className="link-button"
          disabled={page.offset + page.files.length >= page.total}
          onClick={() => setOffset(page.offset + page.files.length)}>{t("common.next")}</button>
      </div>
    </div>
  );
}
