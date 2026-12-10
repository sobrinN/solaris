use std::collections::HashSet;

use solaris_core_ir::SavedCodeAsset;

const SYNONYM_GROUPS: &[&[&str]] = &[
    &["kpi", "stat", "metric"],
    &["chart", "graph", "bar", "donut"],
    &["code", "terminal", "diff"],
    &["cta", "social", "subscribe"],
    &["bg", "backdrop", "texture", "grid", "glow"],
    &["quote", "testimonial", "pullquote", "callout"],
    &[
        "lower-third",
        "lower third",
        "nameplate",
        "speaker",
        "chyron",
        "person",
    ],
    &["hook", "intro", "opener", "headline"],
    &["badge", "pill", "banner", "tag", "toast", "alert"],
    &["comparison", "vs", "versus"],
    &["checklist", "list", "step", "steps"],
    &["progress", "milestone", "roadmap"],
    &["spotlight", "highlight", "focus", "frame"],
    &["trend", "sparkline", "line"],
    &["editorial", "magazine", "serif", "card", "prompt"],
];

fn normalize_singular(word: &str) -> String {
    let w = word.trim().to_ascii_lowercase();
    if matches!(
        w.as_str(),
        "" | "vs"
            | "versus"
            | "progress"
            | "news"
            | "series"
            | "canvas"
            | "glass"
            | "focus"
            | "plus"
            | "minus"
            | "lens"
            | "status"
            | "process"
            | "success"
            | "access"
            | "analytics"
            | "code"
            | "social"
            | "kpi"
            | "cta"
            | "bg"
    ) {
        return w;
    }
    if let Some(stem) = w.strip_suffix("ies")
        && stem.len() >= 2
    {
        return format!("{stem}y");
    }
    if w.ends_with("ches")
        || w.ends_with("shes")
        || w.ends_with("xes")
        || w.ends_with("zes")
        || w.ends_with("sses")
    {
        return w[..w.len() - 2].to_string();
    }
    if w.len() > 3
        && w.ends_with('s')
        && !w.ends_with("ss")
        && !w.ends_with("us")
        && !w.ends_with("is")
    {
        return w[..w.len() - 1].to_string();
    }
    w
}

fn tokenize_query(query: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut terms = Vec::new();
    for raw in query.split(|c: char| c.is_whitespace() || c == '-' || c == '_') {
        let tok = raw.trim().to_ascii_lowercase();
        if !tok.is_empty() && seen.insert(tok.clone()) {
            terms.push(tok);
        }
    }
    terms
}

fn expand_synonyms(term: &str) -> Vec<&'static str> {
    let term_norm = normalize_singular(term);
    let mut out = Vec::new();
    for group in SYNONYM_GROUPS {
        let matched_group = group
            .iter()
            .any(|&g| g == term || normalize_singular(g) == term_norm);
        if matched_group {
            for &syn in *group {
                if syn != term && normalize_singular(syn) != term_norm && !out.contains(&syn) {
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
    let term_norm = normalize_singular(term);
    let field_space = field.replace(['-', '_'], " ");
    let tokens: Vec<&str> = field
        .split(|c: char| c.is_whitespace() || c == '-' || c == '_')
        .filter(|s| !s.is_empty())
        .collect();

    if field == term || field_space == term || tokens.contains(&term) {
        return exact_w;
    }
    if normalize_singular(&field_space) == term_norm
        || tokens.iter().any(|t| normalize_singular(t) == term_norm)
    {
        return exact_w.saturating_sub(5);
    }
    if field.starts_with(term)
        || field_space.starts_with(term)
        || tokens.iter().any(|t| t.starts_with(term))
        || (term_norm.len() >= 3
            && (field.starts_with(&term_norm)
                || field_space.starts_with(&term_norm)
                || tokens.iter().any(|t| t.starts_with(&term_norm))))
    {
        return prefix_w;
    }
    if field.contains(term)
        || field_space.contains(term)
        || (term_norm.len() >= 3
            && (field.contains(&term_norm) || field_space.contains(&term_norm)))
    {
        return sub_w;
    }
    0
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

fn field_matches_synonym(field: &str, syn: &str, syn_space: &str, syn_norm: &str) -> bool {
    let field_space = field.replace(['-', '_'], " ");
    if field.contains(syn) || field_space.contains(syn_space) {
        return true;
    }
    if syn_norm.len() >= 3 && (field.contains(syn_norm) || field_space.contains(syn_norm)) {
        return true;
    }
    field
        .split(|c: char| c.is_whitespace() || c == '-' || c == '_')
        .any(|tok| !tok.is_empty() && normalize_singular(tok) == syn_norm)
}

fn score_term_synonym(
    id: &str,
    name: &str,
    category: &str,
    tags: &[String],
    prop_keys: &[String],
    syn: &str,
) -> u32 {
    let syn_space = syn.replace(['-', '_'], " ");
    let syn_norm = normalize_singular(&syn_space);
    let mut best = 0;
    if field_matches_synonym(id, syn, &syn_space, &syn_norm)
        || field_matches_synonym(name, syn, &syn_space, &syn_norm)
    {
        best = best.max(35);
    }
    if tags
        .iter()
        .any(|t| field_matches_synonym(t, syn, &syn_space, &syn_norm))
    {
        best = best.max(25);
    }
    if field_matches_synonym(category, syn, &syn_space, &syn_norm) {
        best = best.max(20);
    }
    if prop_keys
        .iter()
        .any(|k| field_matches_synonym(k, syn, &syn_space, &syn_norm))
    {
        best = best.max(15);
    }
    best
}

fn score_asset_terms(asset: &SavedCodeAsset, terms: &[String]) -> (usize, u32) {
    let id = asset.id.to_lowercase();
    let name = asset.name.to_lowercase();
    let category = asset.category.to_lowercase();
    let tags: Vec<String> = asset.tags.iter().map(|t| t.to_lowercase()).collect();
    let prop_keys = props_schema_keys(asset);

    let mut matched = 0usize;
    let mut total = 0u32;
    for term in terms {
        let direct = score_term_direct(&id, &name, &category, &tags, &prop_keys, term);
        if direct > 0 {
            matched += 1;
            total += direct;
            continue;
        }
        let syn_score = expand_synonyms(term)
            .into_iter()
            .map(|syn| score_term_synonym(&id, &name, &category, &tags, &prop_keys, syn))
            .max()
            .unwrap_or(0);
        if syn_score > 0 {
            matched += 1;
            total += syn_score;
        }
    }
    (matched, total)
}

/// Multi-term tokenized search with singular/plural normalization, hyphen/underscore token
/// splitting, intent synonym expansion, soft multi-term fallback, and weighted relevance scoring
/// across `id`, `name`, `category`, `tags`, and `props_schema` keys.
pub fn search_assets(
    assets: Vec<SavedCodeAsset>,
    query: &str,
    category: Option<&str>,
) -> Vec<SavedCodeAsset> {
    let cat_filter = category
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(normalize_singular);
    let terms = tokenize_query(query);

    let filtered: Vec<SavedCodeAsset> = assets
        .into_iter()
        .filter(|a| {
            cat_filter
                .as_ref()
                .is_none_or(|c| normalize_singular(&a.category) == *c)
        })
        .collect();

    if terms.is_empty() {
        return filtered;
    }

    let evaluated: Vec<(usize, u32, SavedCodeAsset)> = filtered
        .into_iter()
        .map(|asset| {
            let (matched, score) = score_asset_terms(&asset, &terms);
            (matched, score, asset)
        })
        .collect();

    let mut strict: Vec<(u32, SavedCodeAsset)> = evaluated
        .iter()
        .filter(|(matched, score, _)| *matched == terms.len() && *score > 0)
        .map(|(_, score, asset)| (*score, asset.clone()))
        .collect();

    if !strict.is_empty() {
        strict.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
        return strict.into_iter().map(|(_, asset)| asset).collect();
    }

    // Soft multi-term fallback when strict ALL-term AND returns 0 results on multi-word queries
    if terms.len() > 1 {
        let mut soft: Vec<(usize, u32, SavedCodeAsset)> = evaluated
            .into_iter()
            .filter(|(matched, score, _)| *matched >= 1 && *score > 0)
            .collect();
        soft.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| a.2.id.cmp(&b.2.id))
        });
        return soft.into_iter().map(|(_, _, asset)| asset).collect();
    }

    Vec::new()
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
        assert_eq!(prop_hits.len(), 2);
        assert!(prop_hits.iter().any(|a| a.id == "chapter-title-solar"));
        assert!(prop_hits.iter().any(|a| a.id == "editorial-headline-split"));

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

    #[test]
    fn video_gfx_synonyms_singular_categories_and_soft_multi_term_fallback_work() {
        let assets = starter_code_assets();

        // 1. Multi-word & hyphenated GFX queries
        let lower_hits = search_assets(assets.clone(), "lower third speaker nameplate", None);
        assert!(!lower_hits.is_empty());
        assert_eq!(lower_hits[0].id, "lower-third-solar");

        let hyphen_hits = search_assets(assets.clone(), "lower-third chyron", None);
        assert!(!hyphen_hits.is_empty());
        assert_eq!(hyphen_hits[0].id, "lower-third-solar");

        let hook_hits = search_assets(assets.clone(), "kinetic hook intro", None);
        assert!(!hook_hits.is_empty());
        assert_eq!(hook_hits[0].id, "kinetic-hook-title");

        // 2. Soft multi-term fallback when one domain word ("song" / "music") is absent
        let song_badge_hits = search_assets(assets.clone(), "song title badge", None);
        assert!(
            !song_badge_hits.is_empty(),
            "soft multi-term fallback must return title/badge hits for 'song title badge'"
        );
        // Assets matching BOTH "title" and "badge" (or banner/pill synonyms) rank ahead of single-term hits
        assert!(
            song_badge_hits[..3]
                .iter()
                .any(|a| a.id == "section-divider-banner" || a.id == "chapter-title-solar")
        );

        let music_quote_hits = search_assets(assets.clone(), "music quote card", None);
        assert!(!music_quote_hits.is_empty());
        assert_eq!(music_quote_hits[0].id, "quote-spotlight-card");

        // 3. Singular category filter matches plural starter categories
        let title_cat = search_assets(assets.clone(), "", Some("title"));
        assert_eq!(title_cat.len(), 5);
        assert!(title_cat.iter().all(|a| a.category == "titles"));

        let card_cat = search_assets(assets.clone(), "", Some("card"));
        assert_eq!(card_cat.len(), 6);
        assert!(card_cat.iter().all(|a| a.category == "cards"));

        // 4. Unrelated single-word or completely unmatched multi-word queries still return empty
        assert!(search_assets(assets.clone(), "nonexistent", None).is_empty());
        assert!(search_assets(assets, "xylophone spaceship", None).is_empty());
    }
}
