import { describe, expect, it } from "vitest";
import type { AppErrorPayload } from "./events";
import { APP_EVENTS } from "./events";

describe("event contract", () => {
  it("uses the app:// and chat:// namespaces", () => {
    expect(APP_EVENTS.request).toBe("app://request");
    expect(APP_EVENTS.openSettings).toBe("app://open-settings");
    expect(APP_EVENTS.openSetup).toBe("app://open-setup");
    expect(APP_EVENTS.appError).toBe("app://error");
    expect(APP_EVENTS.chatDelta).toBe("chat://delta");
    expect(APP_EVENTS.chatDone).toBe("chat://done");
    expect(APP_EVENTS.chatError).toBe("chat://error");
  });

  it("carries app-level errors without a request id", () => {
    const payload: AppErrorPayload = { message: "bad request file" };
    expect(payload.message).toContain("bad request");
  });
});
