import type { SavedCodeAsset } from "@solaris/engine-client";

// Blank categories are dropped below, so the empty string can never name a real category.
export const ALL_GFX_CATEGORIES = "";

export interface GfxCategory {
  name: string;
  count: number;
}

export function gfxCategories(assets: readonly SavedCodeAsset[]): GfxCategory[] {
  const counts = new Map<string, number>();
  for (const asset of assets) {
    const name = asset.category.trim();
    if (name) counts.set(name, (counts.get(name) ?? 0) + 1);
  }
  return [...counts]
    .map(([name, count]) => ({ name, count }))
    .sort((a, b) => a.name.localeCompare(b.name));
}

export function resolveGfxCategory(categories: readonly GfxCategory[], selected: string): string {
  if (selected === ALL_GFX_CATEGORIES) return selected;
  return categories.some((category) => category.name === selected)
    ? selected
    : ALL_GFX_CATEGORIES;
}

function parseGfxQuery(query: string): string[] {
  return query.trim().toLowerCase().split(/\s+/).filter(Boolean);
}

function propsSchemaKeys(asset: SavedCodeAsset): string[] {
  const schema = asset.props_schema as { properties?: unknown } | null | undefined;
  if (!schema || typeof schema !== "object") return [];
  const props = schema.properties;
  if (!props || typeof props !== "object" || Array.isArray(props)) return [];
  return Object.keys(props).map((key) => key.toLowerCase());
}

const SYNONYM_GROUPS: readonly (readonly string[])[] = [
  ["kpi", "stat", "metric"],
  ["chart", "graph", "bar", "donut"],
  ["code", "terminal", "diff"],
  ["cta", "social", "subscribe"],
  ["bg", "backdrop", "texture", "grid", "glow"],
];

function expandSynonyms(term: string): string[] {
  const out: string[] = [];
  for (const group of SYNONYM_GROUPS) {
    if (group.includes(term)) {
      for (const syn of group) {
        if (syn !== term && !out.includes(syn)) {
          out.push(syn);
        }
      }
    }
  }
  return out;
}

function scoreField(
  field: string,
  term: string,
  exactWeight: number,
  prefixWeight: number,
  substringWeight: number,
): number {
  if (field === term) return exactWeight;
  if (field.startsWith(term)) return prefixWeight;
  if (field.includes(term)) return substringWeight;
  return 0;
}

function scoreTermDirect(
  id: string,
  name: string,
  category: string,
  tags: readonly string[],
  propKeys: readonly string[],
  term: string,
): number {
  let best = 0;
  best = Math.max(best, scoreField(id, term, 120, 90, 60));
  best = Math.max(best, scoreField(name, term, 110, 85, 55));
  for (const tag of tags) {
    best = Math.max(best, scoreField(tag, term, 75, 60, 45));
  }
  best = Math.max(best, scoreField(category, term, 50, 40, 30));
  for (const key of propKeys) {
    best = Math.max(best, scoreField(key, term, 40, 30, 20));
  }
  return best;
}

function scoreTermSynonym(
  id: string,
  name: string,
  category: string,
  tags: readonly string[],
  propKeys: readonly string[],
  syn: string,
): number {
  let best = 0;
  if (id.includes(syn) || name.includes(syn)) {
    best = Math.max(best, 35);
  }
  if (tags.some((t) => t.includes(syn))) {
    best = Math.max(best, 25);
  }
  if (category.includes(syn)) {
    best = Math.max(best, 20);
  }
  if (propKeys.some((k) => k.includes(syn))) {
    best = Math.max(best, 15);
  }
  return best;
}

function scoreTerm(asset: SavedCodeAsset, term: string): number {
  const id = asset.id.toLowerCase();
  const name = asset.name.toLowerCase();
  const category = asset.category.toLowerCase();
  const tags = asset.tags.map((tag) => tag.toLowerCase());
  const propKeys = propsSchemaKeys(asset);

  const direct = scoreTermDirect(id, name, category, tags, propKeys, term);
  if (direct > 0) return direct;

  let bestSyn = 0;
  for (const syn of expandSynonyms(term)) {
    bestSyn = Math.max(bestSyn, scoreTermSynonym(id, name, category, tags, propKeys, syn));
  }
  return bestSyn;
}

// Every whitespace-separated term must match id, name, tags, category, or props_schema keys.
// Exact and prefix matches rank before substring matches.
export function filterGfxAssets(
  assets: readonly SavedCodeAsset[],
  { query, category }: { query: string; category: string },
): SavedCodeAsset[] {
  const terms = parseGfxQuery(query);
  const inCategory = assets.filter(
    (asset) => category === ALL_GFX_CATEGORIES || asset.category.trim() === category,
  );
  if (terms.length === 0) return inCategory;

  const scored: { asset: SavedCodeAsset; score: number; index: number }[] = [];
  for (let index = 0; index < inCategory.length; index += 1) {
    const asset = inCategory[index];
    let total = 0;
    let matched = true;
    for (const term of terms) {
      const termScore = scoreTerm(asset, term);
      if (termScore === 0) {
        matched = false;
        break;
      }
      total += termScore;
    }
    if (matched) scored.push({ asset, score: total, index });
  }

  scored.sort((a, b) => b.score - a.score || a.index - b.index);
  return scored.map((entry) => entry.asset);
}
