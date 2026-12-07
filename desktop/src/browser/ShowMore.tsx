/**
 * A long list that says how much of it is shown.
 *
 * The first `step` items render; a line under them states "Showing N of M"
 * and offers the next `step` and the rest. Nothing is dropped without that
 * line, and every item is one or two clicks away. Rendering a few thousand
 * rows at once is what this avoids, not reading them.
 */

import { type ReactNode, useState } from "react";

import { shownText } from "./gaps";

interface Props<T> {
  items: readonly T[];
  render: (item: T, index: number) => ReactNode;
  /** How many to show at first, and how many more each time. */
  step?: number;
  /** What the items are, for the count line ("requests", "files"). */
  noun: string;
  /** The list element; `ul` by default. */
  as?: "ul" | "ol" | "tbody";
  className?: string;
}

export default function ShowMore<T>({ items, render, step = 50, noun, as = "ul", className }: Props<T>) {
  const [shown, setShown] = useState(step);
  const visible = items.slice(0, shown);
  const List = as;
  const more = items.length - visible.length;
  const footer =
    more > 0 ? (
      <div className="bx-showmore" role="status">
        <span className="bx-muted">{shownText(visible.length, items.length, noun)}.</span>{" "}
        <button type="button" className="bx-button bx-small" onClick={() => setShown((n) => n + step)}>
          Show {Math.min(step, more).toLocaleString()} more
        </button>{" "}
        <button type="button" className="bx-button bx-small" onClick={() => setShown(items.length)}>
          Show all {items.length.toLocaleString()}
        </button>
      </div>
    ) : null;
  if (as === "tbody") {
    return (
      <>
        <tbody className={className}>{visible.map(render)}</tbody>
        {footer !== null && (
          <tbody>
            <tr>
              <td colSpan={99}>{footer}</td>
            </tr>
          </tbody>
        )}
      </>
    );
  }
  return (
    <>
      <List className={className}>{visible.map(render)}</List>
      {footer}
    </>
  );
}
