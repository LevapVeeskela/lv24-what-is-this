import { describe, expect, it } from "vitest";
import { SCROLL_BOTTOM_THRESHOLD, isNearBottom } from "./autoscroll";

describe("isNearBottom", () => {
  it("follows while within the threshold of the bottom", () => {
    expect(isNearBottom(950, 100, 1000)).toBe(true);
    expect(isNearBottom(1000 - 100 - SCROLL_BOTTOM_THRESHOLD, 100, 1000)).toBe(true);
  });

  it("detaches once the user scrolls beyond the threshold", () => {
    expect(isNearBottom(100, 100, 1000)).toBe(false);
    expect(isNearBottom(0, 100, 1000)).toBe(false);
  });

  it("honors a custom threshold", () => {
    expect(isNearBottom(700, 100, 1000, 300)).toBe(true);
    expect(isNearBottom(700, 100, 1000, 150)).toBe(false);
  });

  it("treats a non-scrollable container as the bottom", () => {
    expect(isNearBottom(0, 500, 500)).toBe(true);
  });
});
