export type TargetKind = "shell" | "agent" | "other" | "unknown";

export interface TargetSummary {
  blockId: string;
  sessionId: string;
  name: string;
  kind: TargetKind;
  cwd: string;
  bracketedPaste: boolean;
}

export interface HistoryEntry {
  text: string;
  ts?: number;
  cwd?: string | null;
  source: "composer";
}

export interface ComposerState {
  target: TargetSummary;
  after: "close" | "stay";
  confirmMode: "auto" | "always" | "never";
  defaultEnter: boolean;
  transparent: boolean;
  historyEnabled: boolean;
  history: HistoryEntry[];
  status: "ready" | "submitting" | "submitted" | "cancelled" | "error";
  lastError: string | null;
}

export interface SubmitRequest {
  text: string;
  enter: boolean;
  force?: boolean;
}

export interface SubmitResponse {
  ok: boolean;
  submitted?: boolean;
  needsConfirm?: boolean;
  confirmReason?: string;
  strippedCount?: number;
  sanitizedText?: string;
  error?: string;
}
