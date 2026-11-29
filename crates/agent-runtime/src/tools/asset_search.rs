use solaris_core_ir::SavedCodeAsset;

const SYNONYM_GROUPS: &[&[&str]] = &[
    &["kpi", "stat", "metric"],
    &["chart", "graph", "bar", "donut"],
    &["code", "terminal", "diff"],
    &["cta", "social", "subscribe"],
    &["bg", "backdrop", "texture", "grid", "glow"],
];

fn expand_synonyms(term: &str) -> Vec<&'static str> {
    let mut out = Vec::new();
    for group in SYNONYM_GROUPS {
        if group.contains(&term) {
            for &syn in *group {
                if syn != term && !out.contains(&syn) {
                    out.push(syn);
                }
            }
        }
    }
    out
}

fn props_schema_keys(asset: &SavedCodeAsset) -> Vec<String> {
    asset
        .props_schema
        .get("properties")
        .and_then(|v| v.as_object())
        .map(|obj| obj.keys().map(|k| k.to_lowercase()).collect())
        .unwrap_or_default()
}

fn score_field(field: &str, term: &str, exact_w: u32, prefix_w: u32, sub_w: u32) -> u32 {
    if field == term {
        exact_w
    } else if field.starts_with(term) {
        prefix_w
    } else if field.contains(term) {
        sub_w
    } else {
        0
    }
}

fn score_term_direct(
    id: &str,
    name: &str,
    category: &str,
    tags: &[String],
    prop_keys: &[String],
    term: &str,
) -> u32 {
    let mut best = 0;
    best = best.max(score_field(id, term, 120, 90, 60));
    best = best.max(score_field(name, term, 110, 85, 55));
    for tag in tags {
        best = best.max(score_field(tag, term, 75, 60, 45));
    }
    best = best.max(score_field(category, term, 50, 40, 30));
    for key in prop_keys {
        best = best.max(score_field(key, term, 40, 30, 20));
    }
    best
}

fn score_term_synonym(
    id: &str,
    name: &str,
    category: &str,
    tags: &[String],
    prop_keys: &[String],
    syn: &str,
) -> u32 {
    let mut best = 0;
    if id.contains(syn) || name.contains(syn) {
        best = best.max(35);
    }
    if tags.iter().any(|t| t.contains(syn)) {
        best = best.max(25);
    }
    if category.contains(syn) {
        best = best.max(20);
    }
    if prop_keys.iter().any(|k| k.contains(syn)) {
        best = best.max(15);
    }
    best
}

fn score_asset(asset: &SavedCodeAsset, terms: &[String]) -> Option<u32> {
    let id = asset.id.to_lowercase();
    let name = asset.name.to_lowercase();
    let category = asset.category.to_lowercase();
    let tags: Vec<String> = asset.tags.iter().map(|t| t.to_lowercase()).collect();
    let prop_keys = props_schema_keys(asset);

    let mut total = 0u32;
    for term in terms {
        let direct = score_term_direct(&id, &name, &category, &tags, &prop_keys, term);
        if direct > 0 {
            total += direct;
            continue;
        }
        let syn_score = expand_synonyms(term)
            .into_iter()
            .map(|syn| score_term_synonym(&id, &name, &category, &tags, &prop_keys, syn))
            .max()
            .unwrap_or(0);
        if syn_score == 0 {
            return None;
        }
        total += syn_score;
    }
    Some(total)
}

/// Multi-term tokenized search with intent synonym expansion and weighted relevance scoring
/// across `id`, `name`, `category`, `tags`, and `props_schema` keys.
pub fn search_assets(
    assets: Vec<SavedCodeAsset>,
    query: &str,
    category: Option<&str>,
) -> Vec<SavedCodeAsset> {
    let cat_filter = category
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase);
    let terms: Vec<String> = query
        .split_whitespace()
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .collect();

    let filtered = assets.into_iter().filter(|a| {
        cat_filter
            .as_ref()
            .is_none_or(|c| a.category.to_lowercase() == *c)
    });

    if terms.is_empty() {
        return filtered.collect();
    }

    let mut scored: Vec<(u32, SavedCodeAsset)> = filtered
        .filter_map(|asset| score_asset(&asset, &terms).map(|score| (score, asset)))
        .collect();

    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
    scored.into_iter().map(|(_, asset)| asset).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use solaris_core_ir::starter_code_assets;

    #[test]
    fn synonym_expansion_matches_intent_queries() {
        let assets = starter_code_assets();

        let kpi_hits = search_assets(assets.clone(), "kpi", None);
        assert!(kpi_hits.iter().any(|a| a.id == "stat-card-solar"));
        assert!(kpi_hits.iter().any(|a| a.id == "kpi-dual-grid"));
        // Direct match on kpi-dual-grid / kpi-counter-pill ranks above synonym match stat-card-solar.
        let dual_pos = kpi_hits
            .iter()
            .position(|a| a.id == "kpi-dual-grid")
            .unwrap();
        let stat_pos = kpi_hits
            .iter()
            .position(|a| a.id == "stat-card-solar")
            .unwrap();
        assert!(dual_pos < stat_pos);

        let bg_hits = search_assets(assets.clone(), "bg", None);
        assert!(bg_hits.iter().any(|a| a.id == "subtle-grid-backdrop"));
        assert!(bg_hits.iter().any(|a| a.id == "ambient-glow-backdrop"));

        let graph_hits = search_assets(assets.clone(), "graph", None);
        assert!(graph_hits.iter().any(|a| a.id == "bar-chart-vertical"));
        assert!(graph_hits.iter().any(|a| a.id == "donut-progress-ring"));

        let terminal_hits = search_assets(assets.clone(), "terminal", None);
        assert!(terminal_hits.iter().any(|a| a.id == "code-diff-card"));
        assert!(
            terminal_hits
                .iter()
                .any(|a| a.id == "terminal-command-card")
        );

        let cta_hits = search_assets(assets, "cta", None);
        assert!(cta_hits.iter().any(|a| a.id == "cta-subscribe-badge"));
        assert!(cta_hits.iter().any(|a| a.id == "comment-bubble-solar"));
    }

    #[test]
    fn matches_multi_term_category_and_props_schema_keys() {
        let assets = starter_code_assets();

        let prop_hits = search_assets(assets.clone(), "eyebrow", None);
        assert_eq!(prop_hits.len(), 1);
        assert_eq!(prop_hits[0].id, "chapter-title-solar");

        let cat_and_term = search_assets(assets.clone(), "trend", Some("charts"));
        assert_eq!(cat_and_term.len(), 1);
        assert_eq!(cat_and_term[0].id, "sparkline-trend-card");

        let multi = search_assets(assets, "code diff", None);
        assert_eq!(multi[0].id, "code-diff-card");
    }

    #[test]
    fn empty_query_respects_category_filter() {
        let assets = starter_code_assets();
        let textures = search_assets(assets, "   ", Some("textures"));
        assert_eq!(textures.len(), 3);
        assert!(textures.iter().all(|a| a.category == "textures"));
    }
}
