export function usdFromMicrousd(value: number, maximumFractionDigits = 6): string {
  // Intl prints a debt too small to show as "-$0.00".
  const dollars = Math.abs(value / 1_000_000) * 10 ** maximumFractionDigits < 0.5 ? 0 : value / 1_000_000;
  return new Intl.NumberFormat(undefined, {
    style: "currency",
    currency: "USD",
    minimumFractionDigits: 2,
    maximumFractionDigits,
  }).format(dollars);
}
