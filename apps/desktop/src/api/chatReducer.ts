// Pure chat transcript reducer. Stale `requestId` events are ignored so a
// replaced session can never receive another session's text.

export interface ChatMessage {
  id: string;
  role: "user" | "assistant";
  text: string;
  pending: boolean;
}

export interface ChatState {
  messages: ChatMessage[];
  /** Request id of the in-flight turn, if any. */
  activeRequestId: string | null;
  error: string | null;
  cancelled: boolean;
  /** Usage reported by the last completed turn (null when unreported). */
  lastUsage: { inputTokens: number | null; outputTokens: number | null } | null;
}

export const initialChatState: ChatState = {
  messages: [],
  activeRequestId: null,
  error: null,
  cancelled: false,
  lastUsage: null,
};

export type ChatAction =
  | { type: "start"; requestId: string; prompt: string }
  | { type: "restart"; requestId: string }
  | { type: "delta"; requestId: string; text: string }
  | {
      type: "done";
      requestId: string;
      usage?: { inputTokens: number | null; outputTokens: number | null } | null;
    }
  | { type: "error"; requestId: string; message: string }
  | { type: "cancel"; requestId: string }
  | { type: "reset" }
  | { type: "clearError" }
  | { type: "request_replacement" };

function assistantFor(messages: ChatMessage[], requestId: string): number {
  return messages.findIndex((m) => m.role === "assistant" && m.id === requestId);
}

export function chatReducer(state: ChatState, action: ChatAction): ChatState {
  switch (action.type) {
    case "start": {
      const user: ChatMessage = {
        id: `${action.requestId}-user`,
        role: "user",
        text: action.prompt,
        pending: false,
      };
      const assistant: ChatMessage = {
        id: action.requestId,
        role: "assistant",
        text: "",
        pending: true,
      };
      return {
        ...state,
        messages: [...state.messages, user, assistant],
        activeRequestId: action.requestId,
        error: null,
        cancelled: false,
        lastUsage: null,
      };
    }
    case "restart": {
      // Retry/Regenerate: the trailing assistant turn (a failed partial or a
      // completed answer) is dropped and re-armed for the same prompt; the
      // user bubble stays so no duplicate ever appears.
      const last = state.messages[state.messages.length - 1];
      const kept =
        last !== undefined && last.role === "assistant"
          ? state.messages.slice(0, -1)
          : state.messages;
      return {
        ...state,
        messages: [
          ...kept,
          { id: action.requestId, role: "assistant", text: "", pending: true },
        ],
        activeRequestId: action.requestId,
        error: null,
        cancelled: false,
        lastUsage: null,
      };
    }
    case "delta": {
      if (state.activeRequestId !== action.requestId) {
        return state;
      }
      const index = assistantFor(state.messages, action.requestId);
      if (index === -1) {
        return state;
      }
      const messages = state.messages.slice();
      const current = messages[index];
      messages[index] = { ...current, text: current.text + action.text };
      return { ...state, messages };
    }
    case "done": {
      if (state.activeRequestId !== action.requestId) {
        return state;
      }
      const index = assistantFor(state.messages, action.requestId);
      const messages =
        index === -1
          ? state.messages
          : state.messages.map((m, i) => (i === index ? { ...m, pending: false } : m));
      return { ...state, messages, activeRequestId: null, lastUsage: action.usage ?? null };
    }
    case "error": {
      if (state.activeRequestId !== action.requestId) {
        return state;
      }
      // Partial text is kept; the error is shown inline.
      const messages = state.messages.map((m) =>
        m.role === "assistant" && m.id === action.requestId ? { ...m, pending: false } : m,
      );
      return { ...state, messages, activeRequestId: null, error: action.message };
    }
    case "cancel": {
      if (state.activeRequestId !== action.requestId) {
        return state;
      }
      const messages = state.messages.map((m) =>
        m.role === "assistant" && m.id === action.requestId ? { ...m, pending: false } : m,
      );
      return { ...state, messages, activeRequestId: null, cancelled: true };
    }
    case "reset":
    case "request_replacement": {
      return { ...initialChatState, messages: [] };
    }
    case "clearError": {
      return { ...state, error: null };
    }
    default: {
      const _exhaustive: never = action;
      return _exhaustive;
    }
  }
}
