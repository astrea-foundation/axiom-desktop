import { failureCodes } from "../shared/agent-failure";
import { AcpError, ProtocolError } from "@axiom/axiom-acp-client";

/** Electron IPC serializes Error.message, not ACP's separate error data. */
export function actionableAcpError(error: unknown): Error {
  if (error instanceof AcpError && typeof error.data === "string" && error.data.trim()) {
    return new AcpError(error.code, error.data.trim());
  }
  return error instanceof Error ? error : new Error(String(error));
}

export function agentFailure(error: unknown) {
  const reason = error instanceof AcpError ? failureCodes.get(error.code)
    : error instanceof ProtocolError ? error.reason : undefined;
  return { agentFailure: reason ?? "unknown" };
}
