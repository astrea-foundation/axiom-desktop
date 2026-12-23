export const failureCodes = new Map<number, string>([
  [-32001, "session_expired"], [-32011, "card_unavailable"], [-32012, "plan_conflict"],
  [-32013, "reauthenticate"], [-32014, "unknown_session"], [-32015, "invoice_capacity"],
  [-32016, "amount_too_small"], [-32017, "invoice_stale"],
]);

// Only data objects traverse both Electron boundaries. Error subclasses and
// custom properties on thrown Error instances are lost by IPC serialization.
export function agentFailureReason(value: unknown): string | null {
  if (!value || typeof value !== "object" || !("agentFailure" in value)) return null;
  const reason = value.agentFailure;
  if (typeof reason === "string" && (reason === "unsupported" || [...failureCodes.values()].includes(reason))) return reason;
  return "unknown";
}

const messages: Record<string, [string, string]> = {
  session_expired: ["Sign in again to continue.", "再度ログインしてください。"],
  reauthenticate: ["Sign in again before creating an API key.", "API キーを作成するには再度ログインしてください。"],
  card_unavailable: ["The credit card processor is temporarily unavailable.", "現在カード決済を利用できません。後でもう一度お試しください。"],
  plan_conflict: ["Your plan changed. Refresh and review it before retrying.", "プランが変更されました。更新してから再度お試しください。"],
  unknown_session: ["Reopen the conversation and try again.", "会話を開き直してから再度お試しください。"],
  invoice_capacity: ["Cancel an active invoice before creating another.", "新しい請求書を作成する前に有効な請求書をキャンセルしてください。"],
  amount_too_small: ["Increase the amount or choose another currency.", "金額を増やすか別の通貨を選んでください。"],
  invoice_stale: ["Refresh the invoice before retrying.", "請求書を更新してから再度お試しください。"],
  unsupported: ["Restart AstreaAI with the updated native app.", "更新した AstreaAI を再起動してください。"],
};

export function agentFailureMessage(value: unknown, fallback: string, locale: "en" | "ja"): string {
  const reason = agentFailureReason(value);
  return (reason && messages[reason]?.[locale === "ja" ? 1 : 0]) || fallback;
}
