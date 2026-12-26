export type RelayRegistration = {
  registrationId: string;
  serverId: string;
  label: string | null;
  enabled: boolean;
};

export type RelayReview = {
  reviewId: string;
  serverId: string;
  relayOrigin: string;
  expiresAt: number;
};

export type RelayAgent = { id: string; title: string | null; status: string };
export type RelayCursor = { epoch: string; seq: number };
export type RelayLine = { role: "user" | "assistant"; text: string };

export type RelayOperations = {
  list: { input: Record<never, never>; output: RelayRegistration[] };
  review: { input: { invitation: string }; output: RelayReview };
  dismiss: { input: { reviewId: string }; output: null };
  join: {
    input: { reviewId: string; deviceName: string; label?: string };
    output: RelayRegistration;
  };
  forget: { input: { registrationId: string }; output: null };
  enable: { input: { registrationId: string; enabled: boolean }; output: null };
  agents: {
    input: { registrationId: string; cursor?: string };
    output: { agents: RelayAgent[]; nextCursor: string | null; canQueue: boolean };
  };
  timeline: {
    input: {
      registrationId: string;
      agentId: string;
      direction: "tail" | "before" | "after";
      cursor?: RelayCursor;
    };
    output: {
      lines: RelayLine[];
      earlier: RelayCursor | null;
      newer: RelayCursor | null;
      canQueue: boolean;
    };
  };
  queue: {
    input: { registrationId: string; agentId: string; prompt: string; messageId: string };
    output: { accepted: true };
  };
};

export type RelayFailure = "invalid" | "unavailable" | "uncertain";
export type RelayReply<T> = { ok: true; result: T } | { ok: false; error: RelayFailure };
export type RelayLink = <K extends keyof RelayOperations>(
  request: { op: K } & RelayOperations[K]["input"],
) => Promise<RelayReply<RelayOperations[K]["output"]>>;
