import type { ProviderModel } from "./types";

/** New chats use the first available provider and snapshot when no choice is saved. */
const defaults = [
  { providerId: "near", model: "deepseek-ai/DeepSeek-V4.1-Flash-1214-abliterated" },
  { providerId: "near", model: "deepseek-ai/DeepSeek-V4.1-Flash-1017-abliterated" },
  { providerId: "tinfoil", model: "deepseek-v4-1-flash" },
];

export function defaultModelRank(model: ProviderModel): number {
  const index = defaults.findIndex(item => model.providerId === item.providerId && model.model === item.model);
  return index < 0 ? defaults.length : index;
}

export function preferredDefaultModel(models: readonly ProviderModel[]): ProviderModel | undefined {
  for (const candidate of defaults) {
    const found = models.find(model => model.providerId === candidate.providerId && model.model === candidate.model);
    if (found) return found;
  }
  return undefined;
}

const providerPriority = (provider: string): number => provider === "tinfoil" ? 0 : provider === "near" ? 1 : 2;

/** Presentation/default preference only; every entry still comes from the native catalog. */
export function compareModelPreference(left: ProviderModel, right: ProviderModel): number {
  return defaultModelRank(left) - defaultModelRank(right)
    || providerPriority(left.providerId) - providerPriority(right.providerId)
    || left.providerId.localeCompare(right.providerId)
    || left.id.localeCompare(right.id);
}
