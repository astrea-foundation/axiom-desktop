/** Session IDs use random UUIDv4 for saved chats and application-defined
 * UUIDv8 for temporary chats. The storage class survives queue snapshots,
 * deletion races and missing session metadata. See native SessionId. */
export function isTemporaryThread(id: string | null | undefined): boolean {
  return !!id && /^[\da-f]{8}-[\da-f]{4}-8[\da-f]{3}-[89ab][\da-f]{3}-[\da-f]{12}$/i.test(id);
}

export function temporaryThreadId(): string {
  const id = crypto.randomUUID();
  return id.slice(0, 14) + "8" + id.slice(15);
}
