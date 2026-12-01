// Autoscroll policy for the chat column: new content is followed only while
// the user is already near the bottom; scrolling up detaches (and reveals
// the "scroll to bottom" button). Pure helpers, unit-tested.

/** Distance (px) from the bottom that still counts as "following". */
export const SCROLL_BOTTOM_THRESHOLD = 96;

/** True when the scrolled container is within `threshold` of the bottom. */
export function isNearBottom(
  scrollTop: number,
  clientHeight: number,
  scrollHeight: number,
  threshold: number = SCROLL_BOTTOM_THRESHOLD,
): boolean {
  return scrollHeight - scrollTop - clientHeight <= threshold;
}
