/**
 * A file location that opens a source preview only when the preview API
 * serves that file (see `sourceLinks.ts`). Otherwise the same text is shown
 * as plain text, never as a control, so nothing looks clickable that is not.
 */

import type { ReactNode } from "react";

import { NO_PREVIEW_REASON } from "./sourceLinks";

/** The visible marker for a location without a preview. */
export function NoPreview() {
  return (
    <span className="bx-no-preview" title={NO_PREVIEW_REASON}>
      no preview
    </span>
  );
}

interface Props {
  file: string;
  line?: number | undefined;
  canPreview: (file: string) => boolean;
  onSource: (file: string, line?: number) => void;
  children: ReactNode;
  /** Show the "no preview" marker beside unavailable text (default true). */
  marker?: boolean;
  className?: string;
}

export default function SourceLocation({ file, line, canPreview, onSource, children, marker = true, className }: Props) {
  const where = `${file}${line !== undefined ? ` at line ${line}` : ""}`;
  if (canPreview(file)) {
    return (
      <button
        type="button"
        className={className === undefined ? "bx-link" : `bx-link ${className}`}
        onClick={() => onSource(file, line)}
        aria-label={`Open the source of ${where}`}
      >
        {children}
      </button>
    );
  }
  return (
    <>
      <span
        className={className === undefined ? "bx-loc-static" : `bx-loc-static ${className}`}
        data-preview="unavailable"
      >
        {children}
      </span>
      {marker && (
        <>
          {" "}
          <NoPreview />
        </>
      )}
    </>
  );
}
