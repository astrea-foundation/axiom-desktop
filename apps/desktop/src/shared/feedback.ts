export type FeedbackSubmitResult =
  | { ok: true; id: string; status: string }
  | {
      ok: false;
      code: "rate_limited" | "unauthenticated" | "validation" | "unavailable";
      message: string;
      retryAfterSeconds?: number;
    };
