import { afterEach, beforeAll } from "vitest";
import { randomFillSync } from "node:crypto";
import { clearMocks } from "@tauri-apps/api/mocks";

beforeAll(() => {
  Object.defineProperty(window, "crypto", {
    value: { getRandomValues: (b: Uint8Array) => randomFillSync(b) },
  });
});

afterEach(() => {
  clearMocks();
});
