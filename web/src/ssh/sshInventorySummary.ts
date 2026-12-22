export function sshInventorySummary(keyCount: number, replies: number, total: number): string {
  if (!total) {
    return "No machines in this view";
  }
  const machines = total === 1 ? "machine" : "machines";
  if (!replies) {
    return `No key data from ${total} ${machines}`;
  }
  const coverage = replies === total ? String(total) : `${replies} of ${total}`;
  return `${keyCount} ${keyCount === 1 ? "key" : "keys"} across ${coverage} ${machines}`;
}
