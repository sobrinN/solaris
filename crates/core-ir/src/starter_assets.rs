use chrono::{DateTime, Utc};

use crate::model::SavedCodeAsset;

struct StarterAssetSpec<'a> {
    id: &'a str,
    name: &'a str,
    category: &'a str,
    tags: &'a [&'a str],
    props_schema: serde_json::Value,
    default_props: serde_json::Value,
    html_source: &'a str,
    default_duration_sec: f64,
    created_at: DateTime<Utc>,
}

fn asset(spec: StarterAssetSpec<'_>) -> SavedCodeAsset {
    SavedCodeAsset {
        id: spec.id.to_string(),
        name: spec.name.to_string(),
        category: spec.category.to_string(),
        tags: spec.tags.iter().map(|t| (*t).to_string()).collect(),
        props_schema: spec.props_schema,
        default_props: spec.default_props,
        html_source: spec.html_source.to_string(),
        default_duration_sec: spec.default_duration_sec,
        created_at: spec.created_at,
    }
}

/// Built-in curated Solaris motion component pack (30 brand-tokenized, lint-clean GFX assets).
pub fn starter_code_assets() -> Vec<SavedCodeAsset> {
    let now = Utc::now();
    vec![
        // --- 5 Original Starter Assets (exact IDs and schemas preserved) ---
        asset(StarterAssetSpec {
            id: "chapter-title-solar",
            name: "Chapter Title",
            category: "titles",
            tags: &["title", "hook", "chapter"],
            props_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "eyebrow": { "type": "string" },
                    "headline": { "type": "string" }
                }
            }),
            default_props: serde_json::json!({
                "eyebrow": "THE LIST",
                "headline": "3 AI TOOLS"
            }),
            html_source: r#"<div class="clip" data-start="0" data-duration="2.5" style="display:grid;place-items:center;font-family:var(--brand-font-display,Sora);color:var(--brand-ink,#F7F5EF);"><div class="solar-card" style="padding:18px 28px;border-radius:20px;background:rgba(16,9,9,0.88);border:1px solid rgba(240,90,0,0.55);box-shadow:0 18px 44px rgba(0,0,0,0.55),0 0 28px rgba(240,90,0,0.18);text-align:center;max-width:440px;"><div style="font-size:15px;font-weight:600;letter-spacing:0.22em;color:var(--brand-accent-secondary,#F7B733);">{{eyebrow}}</div><div style="font-size:34px;font-weight:700;line-height:1.1;letter-spacing:-0.02em;margin-top:6px;">{{headline}}</div></div></div><script>(function(){if(!window.gsap)return;var el=document.querySelector('.solar-card');var tl=gsap.timeline({paused:true});tl.fromTo(el,{opacity:0,y:22,scale:0.94},{opacity:1,y:0,scale:1,duration:0.42,ease:'power3.out'}).to(el,{opacity:1,duration:1.7}).to(el,{opacity:0,y:-14,duration:0.35,ease:'power2.in'});window.__timelines=window.__timelines||{};window.__timelines.main=tl;})();</script>"#,
            default_duration_sec: 2.5,
            created_at: now,
        }),
        asset(StarterAssetSpec {
            id: "stat-card-solar",
            name: "Stat Card",
            category: "cards",
            tags: &["stat", "metric", "callout"],
            props_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "value": { "type": "string" },
                    "label": { "type": "string" }
                }
            }),
            default_props: serde_json::json!({
                "value": "10 HRS",
                "label": "SAVED EVERY WEEK"
            }),
            html_source: r#"<div class="clip" data-start="0" data-duration="3.0" style="display:flex;align-items:center;justify-content:center;font-family:var(--brand-font-display,Sora);"><div class="solar-stat" style="display:flex;align-items:center;gap:14px;padding:16px 24px;border-radius:18px;background:rgba(12,6,6,0.90);border:1px solid rgba(247,245,239,0.18);box-shadow:0 18px 40px rgba(0,0,0,0.52);color:#F7F5EF;max-width:440px;"><span style="font-size:32px;font-weight:700;letter-spacing:-0.02em;white-space:nowrap;color:var(--brand-accent,#F05A00);">{{value}}</span><span style="font-size:14px;font-weight:600;letter-spacing:0.12em;line-height:1.3;opacity:0.88;">{{label}}</span></div></div><script>(function(){if(!window.gsap)return;var el=document.querySelector('.solar-stat');var tl=gsap.timeline({paused:true});tl.fromTo(el,{opacity:0,y:18,scale:0.92},{opacity:1,y:0,scale:1,duration:0.4,ease:'back.out(1.4)'}).to(el,{opacity:1,duration:2.25}).to(el,{opacity:0,y:-12,duration:0.35,ease:'power2.in'});window.__timelines=window.__timelines||{};window.__timelines.main=tl;})();</script>"#,
            default_duration_sec: 3.0,
            created_at: now,
        }),
        asset(StarterAssetSpec {
            id: "comment-bubble-solar",
            name: "Comment Bubble",
            category: "social",
            tags: &["social", "comment", "cta"],
            props_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "author": { "type": "string" },
                    "comment": { "type": "string" }
                }
            }),
            default_props: serde_json::json!({
                "author": "@creator",
                "comment": "the voice clone one is insane"
            }),
            html_source: r#"<div class="clip" data-start="0" data-duration="2.8" style="display:grid;place-items:center;font-family:var(--brand-font-body,Sora);"><div class="solar-bubble" style="padding:14px 20px;border-radius:20px;background:rgba(20,11,11,0.92);border:1px solid rgba(247,183,51,0.42);box-shadow:0 16px 38px rgba(0,0,0,0.52);color:#F7F5EF;max-width:420px;"><div style="font-size:14px;color:#F7B733;font-weight:600;letter-spacing:0.04em;">{{author}}</div><div style="font-size:16px;line-height:1.35;margin-top:4px;">{{comment}}</div></div></div><script>(function(){if(!window.gsap)return;var el=document.querySelector('.solar-bubble');var tl=gsap.timeline({paused:true});tl.fromTo(el,{opacity:0,y:16,scale:0.94},{opacity:1,y:0,scale:1,duration:0.38,ease:'back.out(1.3)'}).to(el,{opacity:1,duration:2.1}).to(el,{opacity:0,y:-10,duration:0.32,ease:'power2.in'});window.__timelines=window.__timelines||{};window.__timelines.main=tl;})();</script>"#,
            default_duration_sec: 2.8,
            created_at: now,
        }),
        asset(StarterAssetSpec {
            id: "lower-third-solar",
            name: "Lower Third",
            category: "titles",
            tags: &["lower-third", "speaker", "explainer"],
            props_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "title": { "type": "string" },
                    "subtitle": { "type": "string" }
                }
            }),
            default_props: serde_json::json!({
                "title": "Speaker Name",
                "subtitle": "Founder & Host"
            }),
            html_source: r#"<div class="clip" data-start="0" data-duration="3.2" style="display:grid;place-items:center;font-family:'Inter',var(--brand-font-display,Sora),sans-serif;"><div class="solar-lt" style="display:inline-flex;align-items:center;gap:12px;padding:10px 18px 10px 14px;border-radius:10px;background:rgba(14,16,15,0.84);border:1px solid rgba(247,245,239,0.16);box-shadow:0 12px 28px rgba(0,0,0,0.38);color:var(--brand-ink,#F7F5EF);max-width:min(88vw,420px);"><div class="solar-lt-rule" style="width:2px;height:32px;border-radius:2px;background:var(--brand-accent,#F05A00);flex-shrink:0;transform-origin:top center;"></div><div><div style="font-family:'Inter','Sora',sans-serif;font-size:18px;font-weight:700;line-height:1.15;letter-spacing:-0.015em;color:var(--brand-ink,#F7F5EF);">{{title}}</div><div style="font-family:'JetBrains Mono',monospace;font-size:15px;font-weight:500;line-height:1.25;letter-spacing:0.10em;text-transform:uppercase;color:#E2DED5;margin-top:3px;">{{subtitle}}</div></div></div></div><script>(function(){if(!window.gsap)return;var el=document.querySelector('.solar-lt');var rule=document.querySelector('.solar-lt-rule');var tl=gsap.timeline({paused:true});tl.fromTo(el,{opacity:0,x:-20},{opacity:1,x:0,duration:0.4,ease:'power3.out'}).fromTo(rule,{scaleY:0},{scaleY:1,duration:0.34,ease:'expo.out'},0.08).to(el,{opacity:1,duration:2.4}).to(el,{opacity:0,x:-12,duration:0.35,ease:'power2.in'});window.__timelines=window.__timelines||{};window.__timelines.main=tl;})();</script>"#,
            default_duration_sec: 3.2,
            created_at: now,
        }),
        asset(StarterAssetSpec {
            id: "progress-bar-solar",
            name: "Progress Pill",
            category: "overlays",
            tags: &["progress", "retention", "bar"],
            props_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "label": { "type": "string" },
                    "percent": { "type": "number" }
                }
            }),
            default_props: serde_json::json!({
                "label": "STEP 01 / 03",
                "percent": 65
            }),
            html_source: r#"<div class="clip" data-start="0" data-duration="3.0" style="display:grid;place-items:center;font-family:var(--brand-font-body,Sora);"><div class="solar-prog" style="padding:12px 20px;border-radius:999px;background:rgba(16,9,9,0.90);border:1px solid rgba(247,245,239,0.18);box-shadow:0 16px 36px rgba(0,0,0,0.48);color:var(--brand-ink,#F7F5EF);"><div style="display:flex;align-items:center;justify-content:space-between;gap:16px;font-size:14px;font-weight:600;letter-spacing:0.10em;color:var(--brand-accent-secondary,#F7B733);"><span>{{label}}</span><span>{{percent}}%</span></div><div style="margin-top:6px;height:6px;width:240px;border-radius:999px;background:rgba(247,245,239,0.14);overflow:hidden;"><div class="solar-prog-bar" style="height:100%;width:{{percent}}%;border-radius:999px;background:linear-gradient(90deg,var(--brand-accent,#F05A00),var(--brand-accent-secondary,#F7B733));transform-origin:left center;"></div></div></div></div><script>(function(){if(!window.gsap)return;var card=document.querySelector('.solar-prog');var bar=document.querySelector('.solar-prog-bar');var tl=gsap.timeline({paused:true});tl.fromTo(card,{opacity:0,y:14},{opacity:1,y:0,duration:0.35,ease:'power3.out'}).fromTo(bar,{scaleX:0.08},{scaleX:1,duration:1.1,ease:'power2.out'},0.15).to(card,{opacity:1,duration:1.3}).to(card,{opacity:0,y:-10,duration:0.3,ease:'power2.in'});window.__timelines=window.__timelines||{};window.__timelines.main=tl;})();</script>"#,
            default_duration_sec: 3.0,
            created_at: now,
        }),
        // --- 21 New Curated Solaris Motion Components ---
        asset(StarterAssetSpec {
            id: "kinetic-hook-title",
            name: "Kinetic Hook Title",
            category: "titles",
            tags: &["title", "hook", "kinetic", "slam", "opener"],
            props_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "kicker": { "type": "string" },
                    "headline": { "type": "string" },
                    "accent": { "type": "string" }
                }
            }),
            default_props: serde_json::json!({
                "kicker": "STOP SCROLLING",
                "headline": "BUILD FASTER",
                "accent": "IN 60 SECONDS"
            }),
            html_source: r#"<div class="clip" data-start="0" data-duration="2.4" style="display:grid;place-items:center;font-family:'Instrument Serif',var(--brand-font-display,Sora),serif;color:var(--brand-ink,#F7F5EF);"><div class="kh-wrap" style="text-align:center;max-width:min(90vw,580px);padding:8px 12px;"><div class="kh-kicker" style="font-family:'Inter','Sora',sans-serif;font-size:15px;font-weight:700;letter-spacing:0.20em;text-transform:uppercase;color:var(--brand-accent-secondary,#F7B733);text-shadow:0 2px 12px rgba(0,0,0,0.68);">{{kicker}}</div><div class="kh-head" style="font-family:'Instrument Serif',Georgia,serif;font-size:52px;font-weight:400;line-height:0.98;letter-spacing:-0.02em;color:var(--brand-ink,#F7F5EF);text-shadow:0 4px 22px rgba(0,0,0,0.72),0 1px 4px rgba(0,0,0,0.85);margin-top:6px;">{{headline}}</div><div class="kh-acc" style="display:inline-block;margin-top:12px;padding:5px 14px;border-radius:999px;background:var(--brand-accent,#F05A00);color:var(--brand-bg,#080404);font-family:'Inter','Sora',sans-serif;font-size:14px;font-weight:700;letter-spacing:0.12em;text-transform:uppercase;box-shadow:0 8px 24px rgba(0,0,0,0.45);">{{accent}}</div></div></div><script>(function(){if(!window.gsap)return;var w=document.querySelector('.kh-wrap');var k=document.querySelector('.kh-kicker');var h=document.querySelector('.kh-head');var a=document.querySelector('.kh-acc');var tl=gsap.timeline({paused:true});tl.fromTo(w,{opacity:0,scale:0.94},{opacity:1,scale:1,duration:0.34,ease:'expo.out'}).fromTo(k,{opacity:0,y:10},{opacity:1,y:0,duration:0.24,ease:'power3.out'},0.04).fromTo(h,{opacity:0,y:16},{opacity:1,y:0,duration:0.36,ease:'expo.out'},0.10).fromTo(a,{opacity:0,scale:0.86},{opacity:1,scale:1,duration:0.28,ease:'back.out(1.6)'},0.20).to(w,{opacity:1,duration:1.45}).to(w,{opacity:0,y:-10,duration:0.3,ease:'power3.in'});window.__timelines=window.__timelines||{};window.__timelines.main=tl;})();</script>"#,
            default_duration_sec: 2.4,
            created_at: now,
        }),
        asset(StarterAssetSpec {
            id: "section-divider-banner",
            name: "Section Divider Banner",
            category: "titles",
            tags: &["divider", "section", "chapter", "banner", "title"],
            props_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "index": { "type": "string" },
                    "title": { "type": "string" }
                }
            }),
            default_props: serde_json::json!({
                "index": "PART 02",
                "title": "THE WORKFLOW"
            }),
            html_source: r#"<div class="clip" data-start="0" data-duration="2.5" style="display:grid;place-items:center;font-family:var(--brand-font-display,Sora);color:var(--brand-ink,#F7F5EF);"><div class="sd-bar" style="display:flex;align-items:center;gap:14px;max-width:min(90vw,520px);padding:14px 24px;border-radius:14px;background:var(--brand-surface,#1A0E0E);border:1px solid rgba(247,245,239,0.16);box-shadow:0 18px 40px rgba(0,0,0,0.5);"><span style="padding:4px 10px;border-radius:8px;background:var(--brand-accent,#F05A00);font-size:14px;font-weight:700;letter-spacing:0.12em;white-space:nowrap;">{{index}}</span><span style="font-size:22px;font-weight:700;letter-spacing:-0.01em;">{{title}}</span></div></div><script>(function(){if(!window.gsap)return;var el=document.querySelector('.sd-bar');var tl=gsap.timeline({paused:true});tl.fromTo(el,{opacity:0,x:-28},{opacity:1,x:0,duration:0.42,ease:'expo.out'}).to(el,{opacity:1,duration:1.75}).to(el,{opacity:0,x:24,duration:0.3,ease:'power3.in'});window.__timelines=window.__timelines||{};window.__timelines.main=tl;})();</script>"#,
            default_duration_sec: 2.5,
            created_at: now,
        }),
        asset(StarterAssetSpec {
            id: "kpi-dual-grid",
            name: "KPI Dual Grid",
            category: "cards",
            tags: &["kpi", "stat", "metric", "grid", "dual"],
            props_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "metric_a": { "type": "string" },
                    "label_a": { "type": "string" },
                    "metric_b": { "type": "string" },
                    "label_b": { "type": "string" }
                }
            }),
            default_props: serde_json::json!({
                "metric_a": "3.4x",
                "label_a": "FASTER RENDER",
                "metric_b": "99.2%",
                "label_b": "SYNC ACCURACY"
            }),
            html_source: r#"<div class="clip" data-start="0" data-duration="3.0" style="display:grid;place-items:center;font-family:var(--brand-font-display,Sora);color:var(--brand-ink,#F7F5EF);"><div style="display:grid;grid-template-columns:1fr 1fr;gap:12px;max-width:min(90vw,480px);width:100%;"><div class="kpi-tile" style="padding:16px 20px;border-radius:16px;background:var(--brand-surface,#1A0E0E);border:1px solid rgba(240,90,0,0.45);box-shadow:0 16px 36px rgba(0,0,0,0.48);"><div style="font-size:28px;font-weight:700;color:var(--brand-accent,#F05A00);">{{metric_a}}</div><div style="font-size:14px;font-weight:600;letter-spacing:0.08em;margin-top:4px;opacity:0.85;">{{label_a}}</div></div><div class="kpi-tile" style="padding:16px 20px;border-radius:16px;background:var(--brand-surface,#1A0E0E);border:1px solid rgba(247,183,51,0.45);box-shadow:0 16px 36px rgba(0,0,0,0.48);"><div style="font-size:28px;font-weight:700;color:var(--brand-accent-secondary,#F7B733);">{{metric_b}}</div><div style="font-size:14px;font-weight:600;letter-spacing:0.08em;margin-top:4px;opacity:0.85;">{{label_b}}</div></div></div></div><script>(function(){if(!window.gsap)return;var tiles=document.querySelectorAll('.kpi-tile');var tl=gsap.timeline({paused:true});tl.fromTo(tiles,{opacity:0,y:18,scale:0.94},{opacity:1,y:0,scale:1,duration:0.42,stagger:0.1,ease:'back.out(1.4)'}).to(tiles,{opacity:1,duration:2.1}).to(tiles,{opacity:0,y:-10,duration:0.3,ease:'power2.in'});window.__timelines=window.__timelines||{};window.__timelines.main=tl;})();</script>"#,
            default_duration_sec: 3.0,
            created_at: now,
        }),
        asset(StarterAssetSpec {
            id: "kpi-counter-pill",
            name: "KPI Counter Pill",
            category: "cards",
            tags: &["kpi", "stat", "metric", "pill", "badge"],
            props_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "badge": { "type": "string" },
                    "value": { "type": "string" },
                    "caption": { "type": "string" }
                }
            }),
            default_props: serde_json::json!({
                "badge": "LIVE",
                "value": "+142%",
                "caption": "RETENTION LIFT"
            }),
            html_source: r#"<div class="clip" data-start="0" data-duration="2.6" style="display:grid;place-items:center;font-family:var(--brand-font-display,Sora);color:var(--brand-ink,#F7F5EF);"><div class="kpi-pill" style="display:flex;align-items:center;gap:12px;padding:10px 18px;border-radius:999px;background:rgba(16,9,9,0.92);border:1px solid rgba(247,245,239,0.2);box-shadow:0 14px 32px rgba(0,0,0,0.5);max-width:min(92vw,460px);"><span style="padding:3px 9px;border-radius:999px;background:var(--brand-accent,#F05A00);font-size:14px;font-weight:700;letter-spacing:0.10em;">{{badge}}</span><span style="font-size:22px;font-weight:700;color:var(--brand-accent-secondary,#F7B733);">{{value}}</span><span style="font-size:14px;font-weight:600;letter-spacing:0.06em;opacity:0.86;">{{caption}}</span></div></div><script>(function(){if(!window.gsap)return;var el=document.querySelector('.kpi-pill');var tl=gsap.timeline({paused:true});tl.fromTo(el,{opacity:0,scale:0.9,y:12},{opacity:1,scale:1,y:0,duration:0.38,ease:'back.out(1.5)'}).to(el,{opacity:1,duration:1.9}).to(el,{opacity:0,y:-10,duration:0.3,ease:'power2.in'});window.__timelines=window.__timelines||{};window.__timelines.main=tl;})();</script>"#,
            default_duration_sec: 2.6,
            created_at: now,
        }),
        asset(StarterAssetSpec {
            id: "quote-spotlight-card",
            name: "Quote Spotlight Card",
            category: "cards",
            tags: &["quote", "testimonial", "callout", "editorial"],
            props_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "quote": { "type": "string" },
                    "author": { "type": "string" }
                }
            }),
            default_props: serde_json::json!({
                "quote": "Simplicity is the ultimate sophistication.",
                "author": "LEONARDO DA VINCI"
            }),
            html_source: r#"<div class="clip" data-start="0" data-duration="3.0" style="display:grid;place-items:center;font-family:'Instrument Serif',var(--brand-font-body,Sora),serif;color:#141915;"><div class="qs-card" style="max-width:min(90vw,480px);padding:24px 28px;border-radius:12px;background:#F4F1EA;border:1px solid rgba(20,25,21,0.16);border-left:3px solid var(--brand-accent,#F05A00);box-shadow:0 18px 44px rgba(8,4,4,0.32);color:#141915;"><div style="font-family:'Instrument Serif',Georgia,serif;font-size:28px;font-weight:400;line-height:1.2;letter-spacing:-0.01em;color:#141915;">“{{quote}}”</div><div style="display:flex;align-items:center;gap:8px;margin-top:14px;"><span style="width:18px;height:1px;background:var(--brand-accent,#F05A00);display:inline-block;"></span><span style="font-family:'Instrument Serif',Georgia,serif;font-style:italic;font-size:17px;letter-spacing:0.02em;color:#3A423C;">{{author}}</span></div></div></div><script>(function(){if(!window.gsap)return;var el=document.querySelector('.qs-card');var tl=gsap.timeline({paused:true});tl.fromTo(el,{opacity:0,y:16},{opacity:1,y:0,duration:0.45,ease:'expo.out'}).to(el,{opacity:1,duration:2.2}).to(el,{opacity:0,y:-10,duration:0.32,ease:'power2.in'});window.__timelines=window.__timelines||{};window.__timelines.main=tl;})();</script>"#,
            default_duration_sec: 3.0,
            created_at: now,
        }),
        asset(StarterAssetSpec {
            id: "comparison-vs-card",
            name: "Comparison VS Card",
            category: "cards",
            tags: &["comparison", "versus", "vs", "pros-cons"],
            props_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "left_label": { "type": "string" },
                    "left_value": { "type": "string" },
                    "right_label": { "type": "string" },
                    "right_value": { "type": "string" }
                }
            }),
            default_props: serde_json::json!({
                "left_label": "BEFORE",
                "left_value": "4 HRS",
                "right_label": "AFTER",
                "right_value": "12 MIN"
            }),
            html_source: r#"<div class="clip" data-start="0" data-duration="3.0" style="display:grid;place-items:center;font-family:var(--brand-font-display,Sora);color:var(--brand-ink,#F7F5EF);"><div class="vs-card" style="display:flex;align-items:center;gap:14px;max-width:min(90vw,480px);padding:16px 22px;border-radius:18px;background:rgba(16,9,9,0.92);border:1px solid rgba(247,245,239,0.16);box-shadow:0 18px 40px rgba(0,0,0,0.52);"><div style="text-align:center;min-width:110px;"><div style="font-size:14px;font-weight:600;letter-spacing:0.10em;opacity:0.78;">{{left_label}}</div><div style="font-size:24px;font-weight:700;color:#FF5A5F;margin-top:4px;">{{left_value}}</div></div><div style="padding:5px 10px;border-radius:999px;background:var(--brand-surface,#1A0E0E);border:1px solid rgba(247,245,239,0.2);font-size:14px;font-weight:700;color:var(--brand-accent-secondary,#F7B733);">VS</div><div style="text-align:center;min-width:110px;"><div style="font-size:14px;font-weight:600;letter-spacing:0.10em;opacity:0.78;">{{right_label}}</div><div style="font-size:24px;font-weight:700;color:#2BD67B;margin-top:4px;">{{right_value}}</div></div></div></div><script>(function(){if(!window.gsap)return;var el=document.querySelector('.vs-card');var tl=gsap.timeline({paused:true});tl.fromTo(el,{opacity:0,scale:0.92},{opacity:1,scale:1,duration:0.4,ease:'back.out(1.4)'}).to(el,{opacity:1,duration:2.25}).to(el,{opacity:0,scale:0.96,duration:0.3,ease:'power2.in'});window.__timelines=window.__timelines||{};window.__timelines.main=tl;})();</script>"#,
            default_duration_sec: 3.0,
            created_at: now,
        }),
        asset(StarterAssetSpec {
            id: "bar-chart-vertical",
            name: "Vertical Bar Chart",
            category: "charts",
            tags: &["chart", "graph", "bar", "data", "metric"],
            props_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "title": { "type": "string" },
                    "label_1": { "type": "string" },
                    "label_2": { "type": "string" },
                    "label_3": { "type": "string" }
                }
            }),
            default_props: serde_json::json!({
                "title": "WEEKLY GROWTH",
                "label_1": "W1",
                "label_2": "W2",
                "label_3": "W3"
            }),
            html_source: r#"<div class="clip" data-start="0" data-duration="3.0" style="display:grid;place-items:center;font-family:var(--brand-font-display,Sora);color:var(--brand-ink,#F7F5EF);"><div class="bc-card" style="max-width:min(90vw,400px);width:100%;padding:18px 22px;border-radius:18px;background:var(--brand-surface,#1A0E0E);border:1px solid rgba(247,245,239,0.16);box-shadow:0 18px 40px rgba(0,0,0,0.52);"><div style="font-size:14px;font-weight:700;letter-spacing:0.14em;color:var(--brand-accent-secondary,#F7B733);margin-bottom:14px;">{{title}}</div><div style="display:flex;align-items:flex-end;justify-content:space-around;height:110px;gap:14px;"><div style="display:flex;flex-direction:column;align-items:center;gap:6px;flex:1;"><div class="bc-bar" style="width:100%;height:48px;border-radius:8px 8px 2px 2px;background:rgba(247,245,239,0.28);transform-origin:bottom center;"></div><span style="font-size:14px;opacity:0.85;">{{label_1}}</span></div><div style="display:flex;flex-direction:column;align-items:center;gap:6px;flex:1;"><div class="bc-bar" style="width:100%;height:74px;border-radius:8px 8px 2px 2px;background:var(--brand-accent,#F05A00);transform-origin:bottom center;"></div><span style="font-size:14px;opacity:0.85;">{{label_2}}</span></div><div style="display:flex;flex-direction:column;align-items:center;gap:6px;flex:1;"><div class="bc-bar" style="width:100%;height:96px;border-radius:8px 8px 2px 2px;background:var(--brand-accent-secondary,#F7B733);transform-origin:bottom center;"></div><span style="font-size:14px;font-weight:700;">{{label_3}}</span></div></div></div></div><script>(function(){if(!window.gsap)return;var card=document.querySelector('.bc-card');var bars=document.querySelectorAll('.bc-bar');var tl=gsap.timeline({paused:true});tl.fromTo(card,{opacity:0,y:16},{opacity:1,y:0,duration:0.35,ease:'power3.out'}).fromTo(bars,{scaleY:0.05},{scaleY:1,duration:0.65,stagger:0.12,ease:'expo.out'},0.18).to(card,{opacity:1,duration:1.6}).to(card,{opacity:0,y:-10,duration:0.3,ease:'power2.in'});window.__timelines=window.__timelines||{};window.__timelines.main=tl;})();</script>"#,
            default_duration_sec: 3.0,
            created_at: now,
        }),
        asset(StarterAssetSpec {
            id: "horizontal-bar-race",
            name: "Horizontal Bar Race",
            category: "charts",
            tags: &["chart", "graph", "bar", "ranking", "comparison"],
            props_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "title": { "type": "string" },
                    "row_1": { "type": "string" },
                    "row_2": { "type": "string" },
                    "row_3": { "type": "string" }
                }
            }),
            default_props: serde_json::json!({
                "title": "BENCHMARK SCORE",
                "row_1": "Solaris",
                "row_2": "Tool B",
                "row_3": "Tool C"
            }),
            html_source: r#"<div class="clip" data-start="0" data-duration="3.0" style="display:grid;place-items:center;font-family:var(--brand-font-body,Sora);color:var(--brand-ink,#F7F5EF);"><div class="hbr-card" style="max-width:min(90vw,440px);width:100%;padding:18px 22px;border-radius:18px;background:rgba(16,9,9,0.92);border:1px solid rgba(247,245,239,0.16);box-shadow:0 18px 40px rgba(0,0,0,0.52);"><div style="font-size:14px;font-weight:700;letter-spacing:0.14em;color:var(--brand-accent-secondary,#F7B733);margin-bottom:12px;">{{title}}</div><div style="display:flex;flex-direction:column;gap:10px;"><div><div style="font-size:14px;font-weight:600;margin-bottom:4px;">{{row_1}}</div><div class="hbr-fill" style="height:10px;width:92%;border-radius:999px;background:linear-gradient(90deg,var(--brand-accent,#F05A00),var(--brand-accent-secondary,#F7B733));transform-origin:left center;"></div></div><div><div style="font-size:14px;opacity:0.85;margin-bottom:4px;">{{row_2}}</div><div class="hbr-fill" style="height:10px;width:64%;border-radius:999px;background:rgba(247,245,239,0.38);transform-origin:left center;"></div></div><div><div style="font-size:14px;opacity:0.85;margin-bottom:4px;">{{row_3}}</div><div class="hbr-fill" style="height:10px;width:44%;border-radius:999px;background:rgba(247,245,239,0.22);transform-origin:left center;"></div></div></div></div></div><script>(function(){if(!window.gsap)return;var card=document.querySelector('.hbr-card');var fills=document.querySelectorAll('.hbr-fill');var tl=gsap.timeline({paused:true});tl.fromTo(card,{opacity:0,y:14},{opacity:1,y:0,duration:0.35,ease:'power3.out'}).fromTo(fills,{scaleX:0.06},{scaleX:1,duration:0.75,stagger:0.1,ease:'expo.out'},0.18).to(card,{opacity:1,duration:1.55}).to(card,{opacity:0,y:-10,duration:0.3,ease:'power2.in'});window.__timelines=window.__timelines||{};window.__timelines.main=tl;})();</script>"#,
            default_duration_sec: 3.0,
            created_at: now,
        }),
        asset(StarterAssetSpec {
            id: "donut-progress-ring",
            name: "Donut Progress Ring",
            category: "charts",
            tags: &["chart", "graph", "donut", "ring", "percent"],
            props_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "percent": { "type": "number" },
                    "label": { "type": "string" }
                }
            }),
            default_props: serde_json::json!({
                "percent": 84,
                "label": "COMPLETION"
            }),
            html_source: r#"<div class="clip" data-start="0" data-duration="2.8" style="display:grid;place-items:center;font-family:var(--brand-font-display,Sora);color:var(--brand-ink,#F7F5EF);"><div class="dpr-card" style="display:flex;align-items:center;gap:16px;padding:16px 22px;border-radius:18px;background:var(--brand-surface,#1A0E0E);border:1px solid rgba(247,245,239,0.18);box-shadow:0 18px 40px rgba(0,0,0,0.52);max-width:min(90vw,380px);"><svg width="68" height="68" viewBox="0 0 68 68"><circle cx="34" cy="34" r="26" fill="none" stroke="rgba(247,245,239,0.14)" stroke-width="8"/><circle class="dpr-ring" cx="34" cy="34" r="26" fill="none" stroke="var(--brand-accent,#F05A00)" stroke-width="8" stroke-linecap="round" stroke-dasharray="163" stroke-dashoffset="163" transform="rotate(-90 34 34)"/></svg><div><div style="font-size:28px;font-weight:700;color:var(--brand-accent-secondary,#F7B733);">{{percent}}%</div><div style="font-size:14px;font-weight:600;letter-spacing:0.12em;opacity:0.85;">{{label}}</div></div></div></div><script>(function(){if(!window.gsap)return;var card=document.querySelector('.dpr-card');var ring=document.querySelector('.dpr-ring');var tl=gsap.timeline({paused:true});tl.fromTo(card,{opacity:0,scale:0.92},{opacity:1,scale:1,duration:0.35,ease:'power3.out'}).to(ring,{strokeDashoffset:26,duration:0.9,ease:'expo.out'},0.15).to(card,{opacity:1,duration:1.4}).to(card,{opacity:0,y:-10,duration:0.3,ease:'power2.in'});window.__timelines=window.__timelines||{};window.__timelines.main=tl;})();</script>"#,
            default_duration_sec: 2.8,
            created_at: now,
        }),
        asset(StarterAssetSpec {
            id: "sparkline-trend-card",
            name: "Sparkline Trend Card",
            category: "charts",
            tags: &["chart", "graph", "sparkline", "trend", "line"],
            props_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "title": { "type": "string" },
                    "delta": { "type": "string" }
                }
            }),
            default_props: serde_json::json!({
                "title": "ENGAGEMENT",
                "delta": "+68%"
            }),
            html_source: r#"<div class="clip" data-start="0" data-duration="2.8" style="display:grid;place-items:center;font-family:var(--brand-font-display,Sora);color:var(--brand-ink,#F7F5EF);"><div class="stc-card" style="max-width:min(90vw,400px);width:100%;padding:16px 22px;border-radius:18px;background:rgba(16,9,9,0.92);border:1px solid rgba(247,245,239,0.16);box-shadow:0 18px 40px rgba(0,0,0,0.52);"><div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:10px;"><span style="font-size:14px;font-weight:600;letter-spacing:0.12em;opacity:0.85;">{{title}}</span><span style="font-size:18px;font-weight:700;color:#2BD67B;">{{delta}}</span></div><svg viewBox="0 0 240 64" width="100%" height="64"><polyline class="stc-line" fill="none" stroke="var(--brand-accent-secondary,#F7B733)" stroke-width="4" stroke-linecap="round" stroke-linejoin="round" stroke-dasharray="320" stroke-dashoffset="320" points="8,54 52,44 96,48 140,26 184,30 232,8"/></svg></div></div><script>(function(){if(!window.gsap)return;var card=document.querySelector('.stc-card');var line=document.querySelector('.stc-line');var tl=gsap.timeline({paused:true});tl.fromTo(card,{opacity:0,y:14},{opacity:1,y:0,duration:0.35,ease:'power3.out'}).to(line,{strokeDashoffset:0,duration:0.95,ease:'expo.out'},0.18).to(card,{opacity:1,duration:1.35}).to(card,{opacity:0,y:-10,duration:0.3,ease:'power2.in'});window.__timelines=window.__timelines||{};window.__timelines.main=tl;})();</script>"#,
            default_duration_sec: 2.8,
            created_at: now,
        }),
        asset(StarterAssetSpec {
            id: "code-diff-card",
            name: "Code Diff Card",
            category: "code",
            tags: &["code", "diff", "git", "dev", "patch"],
            props_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "filename": { "type": "string" },
                    "removed": { "type": "string" },
                    "added": { "type": "string" }
                }
            }),
            default_props: serde_json::json!({
                "filename": "pipeline.ts",
                "removed": "- const mode = 'manual';",
                "added": "+ const mode = 'auto';"
            }),
            html_source: r#"<div class="clip" data-start="0" data-duration="3.0" style="display:grid;place-items:center;font-family:'JetBrains Mono',monospace;color:var(--brand-ink,#F7F5EF);"><div class="cdc-card" style="max-width:min(90vw,480px);width:100%;border-radius:16px;overflow:hidden;background:var(--brand-bg,#080404);border:1px solid rgba(247,245,239,0.18);box-shadow:0 18px 42px rgba(0,0,0,0.58);font-family:'JetBrains Mono',monospace;"><div style="padding:10px 16px;background:var(--brand-surface,#1A0E0E);font-size:14px;font-weight:600;color:var(--brand-accent-secondary,#F7B733);border-bottom:1px solid rgba(247,245,239,0.12);">{{filename}}</div><div style="padding:14px 16px;font-size:14px;line-height:1.6;"><div class="cdc-rem" style="padding:4px 10px;border-radius:6px;background:rgba(255,90,95,0.16);color:#FF5A5F;">{{removed}}</div><div class="cdc-add" style="margin-top:6px;padding:4px 10px;border-radius:6px;background:rgba(43,214,123,0.16);color:#2BD67B;">{{added}}</div></div></div></div><script>(function(){if(!window.gsap)return;var card=document.querySelector('.cdc-card');var rem=document.querySelector('.cdc-rem');var add=document.querySelector('.cdc-add');var tl=gsap.timeline({paused:true});tl.fromTo(card,{opacity:0,y:16},{opacity:1,y:0,duration:0.35,ease:'power3.out'}).fromTo(rem,{opacity:0,x:-12},{opacity:1,x:0,duration:0.3,ease:'power2.out'},0.18).fromTo(add,{opacity:0,x:-12},{opacity:1,x:0,duration:0.3,ease:'power2.out'},0.35).to(card,{opacity:1,duration:1.8}).to(card,{opacity:0,y:-10,duration:0.3,ease:'power2.in'});window.__timelines=window.__timelines||{};window.__timelines.main=tl;})();</script>"#,
            default_duration_sec: 3.0,
            created_at: now,
        }),
        asset(StarterAssetSpec {
            id: "terminal-command-card",
            name: "Terminal Command Card",
            category: "code",
            tags: &["code", "terminal", "cli", "command", "shell"],
            props_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "command": { "type": "string" },
                    "output": { "type": "string" }
                }
            }),
            default_props: serde_json::json!({
                "command": "$ solaris render --fast",
                "output": "Done in 1.4s"
            }),
            html_source: r#"<div class="clip" data-start="0" data-duration="2.8" style="display:grid;place-items:center;font-family:'JetBrains Mono',monospace;color:var(--brand-ink,#F7F5EF);"><div class="tcc-card" style="max-width:min(90vw,460px);width:100%;border-radius:16px;overflow:hidden;background:var(--brand-bg,#080404);border:1px solid rgba(240,90,0,0.45);box-shadow:0 18px 42px rgba(0,0,0,0.58);font-family:'JetBrains Mono',monospace;"><div style="display:flex;gap:6px;padding:10px 14px;background:var(--brand-surface,#1A0E0E);border-bottom:1px solid rgba(247,245,239,0.12);"><span style="width:9px;height:9px;border-radius:999px;background:#FF5A5F;"></span><span style="width:9px;height:9px;border-radius:999px;background:#F7B733;"></span><span style="width:9px;height:9px;border-radius:999px;background:#2BD67B;"></span></div><div style="padding:14px 18px;font-size:15px;line-height:1.5;"><div style="font-weight:600;color:var(--brand-accent-secondary,#F7B733);">{{command}}</div><div class="tcc-out" style="margin-top:6px;font-size:14px;color:#2BD67B;">{{output}}</div></div></div></div><script>(function(){if(!window.gsap)return;var card=document.querySelector('.tcc-card');var out=document.querySelector('.tcc-out');var tl=gsap.timeline({paused:true});tl.fromTo(card,{opacity:0,y:14},{opacity:1,y:0,duration:0.35,ease:'power3.out'}).fromTo(out,{opacity:0,y:6},{opacity:1,y:0,duration:0.3,ease:'power2.out'},0.32).to(card,{opacity:1,duration:1.8}).to(card,{opacity:0,y:-10,duration:0.3,ease:'power2.in'});window.__timelines=window.__timelines||{};window.__timelines.main=tl;})();</script>"#,
            default_duration_sec: 2.8,
            created_at: now,
        }),
        asset(StarterAssetSpec {
            id: "checklist-steps-card",
            name: "Checklist Steps Card",
            category: "callouts",
            tags: &["checklist", "steps", "list", "callout", "tutorial"],
            props_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "step_1": { "type": "string" },
                    "step_2": { "type": "string" },
                    "step_3": { "type": "string" }
                }
            }),
            default_props: serde_json::json!({
                "step_1": "Import footage",
                "step_2": "Sync captions",
                "step_3": "Export 4K"
            }),
            html_source: r#"<div class="clip" data-start="0" data-duration="3.0" style="display:grid;place-items:center;font-family:var(--brand-font-body,Sora);color:var(--brand-ink,#F7F5EF);"><div class="csc-card" style="max-width:min(90vw,420px);width:100%;padding:18px 22px;border-radius:18px;background:var(--brand-surface,#1A0E0E);border:1px solid rgba(247,245,239,0.16);box-shadow:0 18px 40px rgba(0,0,0,0.52);display:flex;flex-direction:column;gap:10px;"><div class="csc-row" style="display:flex;align-items:center;gap:10px;font-size:15px;font-weight:600;"><span style="width:22px;height:22px;flex-shrink:0;border-radius:999px;background:#2BD67B;display:inline-grid;place-items:center;font-size:14px;font-weight:700;line-height:1;color:#080404;">1</span><span>{{step_1}}</span></div><div class="csc-row" style="display:flex;align-items:center;gap:10px;font-size:15px;font-weight:600;"><span style="width:22px;height:22px;flex-shrink:0;border-radius:999px;background:#2BD67B;display:inline-grid;place-items:center;font-size:14px;font-weight:700;line-height:1;color:#080404;">2</span><span>{{step_2}}</span></div><div class="csc-row" style="display:flex;align-items:center;gap:10px;font-size:15px;font-weight:600;"><span style="width:22px;height:22px;flex-shrink:0;border-radius:999px;background:var(--brand-accent,#F05A00);display:inline-grid;place-items:center;font-size:14px;font-weight:700;line-height:1;color:#F7F5EF;">3</span><span>{{step_3}}</span></div></div></div><script>(function(){if(!window.gsap)return;var card=document.querySelector('.csc-card');var rows=document.querySelectorAll('.csc-row');var tl=gsap.timeline({paused:true});tl.fromTo(card,{opacity:0,y:14},{opacity:1,y:0,duration:0.32,ease:'power3.out'}).fromTo(rows,{opacity:0,x:-14},{opacity:1,x:0,duration:0.32,stagger:0.14,ease:'power2.out'},0.14).to(card,{opacity:1,duration:1.75}).to(card,{opacity:0,y:-10,duration:0.3,ease:'power2.in'});window.__timelines=window.__timelines||{};window.__timelines.main=tl;})();</script>"#,
            default_duration_sec: 3.0,
            created_at: now,
        }),
        asset(StarterAssetSpec {
            id: "toast-notification-pill",
            name: "Toast Notification Pill",
            category: "social",
            tags: &["toast", "notification", "social", "alert", "pill"],
            props_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "app": { "type": "string" },
                    "message": { "type": "string" }
                }
            }),
            default_props: serde_json::json!({
                "app": "SOLARIS",
                "message": "Render finished in 1.2s"
            }),
            html_source: r#"<div class="clip" data-start="0" data-duration="2.6" style="display:grid;place-items:center;font-family:var(--brand-font-body,Sora);color:var(--brand-ink,#F7F5EF);"><div class="tnp-pill" style="display:flex;align-items:center;gap:12px;padding:12px 20px;border-radius:999px;background:rgba(16,9,9,0.92);border:1px solid rgba(247,183,51,0.45);box-shadow:0 16px 36px rgba(0,0,0,0.5);max-width:min(92vw,480px);"><span style="width:10px;height:10px;flex-shrink:0;border-radius:999px;background:#2BD67B;"></span><span style="font-size:14px;font-weight:700;letter-spacing:0.10em;color:var(--brand-accent-secondary,#F7B733);">{{app}}</span><span style="font-size:15px;font-weight:600;">{{message}}</span></div></div><script>(function(){if(!window.gsap)return;var el=document.querySelector('.tnp-pill');var tl=gsap.timeline({paused:true});tl.fromTo(el,{opacity:0,y:-16,scale:0.94},{opacity:1,y:0,scale:1,duration:0.36,ease:'back.out(1.4)'}).to(el,{opacity:1,duration:1.9}).to(el,{opacity:0,y:-12,duration:0.3,ease:'power2.in'});window.__timelines=window.__timelines||{};window.__timelines.main=tl;})();</script>"#,
            default_duration_sec: 2.6,
            created_at: now,
        }),
        asset(StarterAssetSpec {
            id: "cta-subscribe-badge",
            name: "CTA Subscribe Badge",
            category: "social",
            tags: &["cta", "subscribe", "social", "follow", "badge"],
            props_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string" },
                    "handle": { "type": "string" }
                }
            }),
            default_props: serde_json::json!({
                "action": "SUBSCRIBE",
                "handle": "@solarisstudio"
            }),
            html_source: r#"<div class="clip" data-start="0" data-duration="2.6" style="display:grid;place-items:center;font-family:var(--brand-font-display,Sora);color:var(--brand-ink,#F7F5EF);"><div class="csb-badge" style="display:flex;align-items:center;gap:12px;padding:10px 18px;border-radius:999px;background:var(--brand-surface,#1A0E0E);border:1px solid rgba(247,245,239,0.2);box-shadow:0 16px 36px rgba(0,0,0,0.52);max-width:min(92vw,460px);"><span style="padding:6px 14px;border-radius:999px;background:var(--brand-accent,#F05A00);font-size:14px;font-weight:700;letter-spacing:0.10em;">{{action}}</span><span style="font-size:15px;font-weight:600;color:var(--brand-accent-secondary,#F7B733);">{{handle}}</span></div></div><script>(function(){if(!window.gsap)return;var el=document.querySelector('.csb-badge');var tl=gsap.timeline({paused:true});tl.fromTo(el,{opacity:0,scale:0.88},{opacity:1,scale:1,duration:0.38,ease:'back.out(1.6)'}).to(el,{opacity:1,duration:1.9}).to(el,{opacity:0,scale:0.92,duration:0.3,ease:'power2.in'});window.__timelines=window.__timelines||{};window.__timelines.main=tl;})();</script>"#,
            default_duration_sec: 2.6,
            created_at: now,
        }),
        asset(StarterAssetSpec {
            id: "callout-arrow-tag",
            name: "Callout Arrow Tag",
            category: "callouts",
            tags: &["callout", "arrow", "tag", "pointer", "annotation"],
            props_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "label": { "type": "string" }
                }
            }),
            default_props: serde_json::json!({
                "label": "LOOK HERE"
            }),
            html_source: r#"<div class="clip" data-start="0" data-duration="2.5" style="display:grid;place-items:center;font-family:var(--brand-font-display,Sora);color:var(--brand-ink,#F7F5EF);"><div class="cat-wrap" style="display:flex;align-items:center;gap:10px;padding:10px 18px;border-radius:12px;background:var(--brand-accent,#F05A00);box-shadow:0 14px 32px rgba(0,0,0,0.48);"><svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round"><path d="M5 12h14"/><path d="m12 5 7 7-7 7"/></svg><span style="font-size:15px;font-weight:700;letter-spacing:0.12em;">{{label}}</span></div></div><script>(function(){if(!window.gsap)return;var el=document.querySelector('.cat-wrap');var tl=gsap.timeline({paused:true});tl.fromTo(el,{opacity:0,x:-18,scale:0.92},{opacity:1,x:0,scale:1,duration:0.35,ease:'back.out(1.5)'}).to(el,{opacity:1,duration:1.85}).to(el,{opacity:0,x:12,duration:0.28,ease:'power2.in'});window.__timelines=window.__timelines||{};window.__timelines.main=tl;})();</script>"#,
            default_duration_sec: 2.5,
            created_at: now,
        }),
        asset(StarterAssetSpec {
            id: "spotlight-highlight-box",
            name: "Spotlight Highlight Box",
            category: "overlays",
            tags: &["spotlight", "highlight", "focus", "box", "overlay"],
            props_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "caption": { "type": "string" }
                }
            }),
            default_props: serde_json::json!({
                "caption": "KEY DETAIL"
            }),
            html_source: r#"<div class="clip" data-start="0" data-duration="2.8" style="display:grid;place-items:center;font-family:var(--brand-font-display,Sora);color:var(--brand-ink,#F7F5EF);"><div class="shb-box" style="position:relative;width:min(82vw,340px);height:140px;border-radius:16px;border:2px solid var(--brand-accent-secondary,#F7B733);box-shadow:0 0 28px rgba(247,183,51,0.28);background:rgba(247,183,51,0.06);"><div style="position:absolute;top:-14px;left:16px;padding:3px 12px;border-radius:999px;background:var(--brand-accent-secondary,#F7B733);color:#080404;font-size:14px;font-weight:700;line-height:1.2;letter-spacing:0.12em;">{{caption}}</div></div></div><script>(function(){if(!window.gsap)return;var el=document.querySelector('.shb-box');var tl=gsap.timeline({paused:true});tl.fromTo(el,{opacity:0,scale:0.94},{opacity:1,scale:1,duration:0.38,ease:'expo.out'}).to(el,{opacity:1,duration:2.1}).to(el,{opacity:0,scale:0.97,duration:0.3,ease:'power2.in'});window.__timelines=window.__timelines||{};window.__timelines.main=tl;})();</script>"#,
            default_duration_sec: 2.8,
            created_at: now,
        }),
        asset(StarterAssetSpec {
            id: "timeline-milestone-strip",
            name: "Timeline Milestone Strip",
            category: "overlays",
            tags: &["timeline", "milestone", "roadmap", "steps", "overlay"],
            props_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "m1": { "type": "string" },
                    "m2": { "type": "string" },
                    "m3": { "type": "string" }
                }
            }),
            default_props: serde_json::json!({
                "m1": "Q1",
                "m2": "Q2",
                "m3": "Q3"
            }),
            html_source: r#"<div class="clip" data-start="0" data-duration="3.0" style="display:grid;place-items:center;font-family:var(--brand-font-display,Sora);color:var(--brand-ink,#F7F5EF);"><div class="tms-strip" style="display:flex;align-items:center;gap:18px;padding:14px 24px;border-radius:999px;background:var(--brand-surface,#1A0E0E);border:1px solid rgba(247,245,239,0.18);box-shadow:0 16px 36px rgba(0,0,0,0.5);"><div class="tms-node" style="display:flex;align-items:center;gap:8px;"><span style="width:10px;height:10px;border-radius:999px;background:var(--brand-accent,#F05A00);"></span><span style="font-size:14px;font-weight:700;">{{m1}}</span></div><div style="width:28px;height:2px;background:rgba(247,245,239,0.24);"></div><div class="tms-node" style="display:flex;align-items:center;gap:8px;"><span style="width:10px;height:10px;border-radius:999px;background:var(--brand-accent-secondary,#F7B733);"></span><span style="font-size:14px;font-weight:700;">{{m2}}</span></div><div style="width:28px;height:2px;background:rgba(247,245,239,0.24);"></div><div class="tms-node" style="display:flex;align-items:center;gap:8px;"><span style="width:10px;height:10px;border-radius:999px;background:#2BD67B;"></span><span style="font-size:14px;font-weight:700;">{{m3}}</span></div></div></div><script>(function(){if(!window.gsap)return;var strip=document.querySelector('.tms-strip');var nodes=document.querySelectorAll('.tms-node');var tl=gsap.timeline({paused:true});tl.fromTo(strip,{opacity:0,y:14},{opacity:1,y:0,duration:0.35,ease:'power3.out'}).fromTo(nodes,{opacity:0,scale:0.8},{opacity:1,scale:1,duration:0.3,stagger:0.15,ease:'back.out(1.4)'},0.15).to(strip,{opacity:1,duration:1.9}).to(strip,{opacity:0,y:-10,duration:0.3,ease:'power2.in'});window.__timelines=window.__timelines||{};window.__timelines.main=tl;})();</script>"#,
            default_duration_sec: 3.0,
            created_at: now,
        }),
        asset(StarterAssetSpec {
            id: "subtle-grid-backdrop",
            name: "Subtle Grid Backdrop",
            category: "textures",
            tags: &["bg", "backdrop", "texture", "grid", "background"],
            props_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "opacity": { "type": "number" }
                }
            }),
            default_props: serde_json::json!({
                "opacity": 0.22
            }),
            html_source: r#"<div class="clip" data-start="0" data-duration="3.0" style="position:fixed;inset:0;width:100vw;height:100vh;background-color:var(--brand-bg,#080404);overflow:hidden;"><div class="sgb-grid" style="position:absolute;inset:0;opacity:{{opacity}};background-image:linear-gradient(rgba(247,245,239,0.14) 1px,transparent 1px),linear-gradient(90deg,rgba(247,245,239,0.14) 1px,transparent 1px);background-size:48px 48px;"></div></div><script>(function(){if(!window.gsap)return;var g=document.querySelector('.sgb-grid');var tl=gsap.timeline({paused:true});tl.fromTo(g,{scale:1.06},{scale:1,duration:3.0,ease:'none'});window.__timelines=window.__timelines||{};window.__timelines.main=tl;})();</script>"#,
            default_duration_sec: 3.0,
            created_at: now,
        }),
        asset(StarterAssetSpec {
            id: "ambient-glow-backdrop",
            name: "Ambient Glow Backdrop",
            category: "textures",
            tags: &["bg", "backdrop", "texture", "glow", "ambient"],
            props_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "intensity": { "type": "number" }
                }
            }),
            default_props: serde_json::json!({
                "intensity": 0.35
            }),
            html_source: r#"<div class="clip" data-start="0" data-duration="3.0" style="position:fixed;inset:0;width:100vw;height:100vh;background-color:var(--brand-bg,#080404);overflow:hidden;"><div class="agb-orb" style="position:absolute;inset:-20%;opacity:{{intensity}};background:radial-gradient(circle at 35% 35%,var(--brand-accent,#F05A00) 0%,transparent 52%),radial-gradient(circle at 70% 65%,var(--brand-accent-secondary,#F7B733) 0%,transparent 48%);"></div></div><script>(function(){if(!window.gsap)return;var o=document.querySelector('.agb-orb');var tl=gsap.timeline({paused:true});tl.fromTo(o,{scale:0.95,rotation:0},{scale:1.05,rotation:6,duration:3.0,ease:'sine.inOut'});window.__timelines=window.__timelines||{};window.__timelines.main=tl;})();</script>"#,
            default_duration_sec: 3.0,
            created_at: now,
        }),
        asset(StarterAssetSpec {
            id: "film-vignette-frame",
            name: "Film Vignette Frame",
            category: "textures",
            tags: &["bg", "backdrop", "texture", "vignette", "frame"],
            props_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "strength": { "type": "number" }
                }
            }),
            default_props: serde_json::json!({
                "strength": 0.65
            }),
            html_source: r#"<div class="clip" data-start="0" data-duration="3.0" style="position:fixed;inset:0;width:100vw;height:100vh;pointer-events:none;color:var(--brand-ink,#F7F5EF);"><div class="fvf-ring" style="position:absolute;inset:0;opacity:{{strength}};background:radial-gradient(circle at 50% 50%,transparent 52%,rgba(8,4,4,0.88) 100%);"></div></div><script>(function(){if(!window.gsap)return;var r=document.querySelector('.fvf-ring');var tl=gsap.timeline({paused:true});tl.fromTo(r,{scale:1.03},{scale:1,duration:3.0,ease:'power1.out'});window.__timelines=window.__timelines||{};window.__timelines.main=tl;})();</script>"#,
            default_duration_sec: 3.0,
            created_at: now,
        }),
        // --- 4 Editorial & Magazine Starter Assets ---
        asset(StarterAssetSpec {
            id: "editorial-headline-split",
            name: "Editorial Headline Split",
            category: "titles",
            tags: &[
                "editorial",
                "serif",
                "headline",
                "title",
                "hook",
                "kinetic",
                "t2",
            ],
            props_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "eyebrow": { "type": "string" },
                    "serif_line": { "type": "string" },
                    "italic_accent": { "type": "string" },
                    "sans_punch": { "type": "string" }
                }
            }),
            default_props: serde_json::json!({
                "eyebrow": "ISSUE 01 // FIELD NOTES",
                "serif_line": "Design that speaks",
                "italic_accent": "without noise",
                "sans_punch": "BUILT FOR CLARITY"
            }),
            html_source: r#"<div class="clip" data-start="0" data-duration="2.6" style="display:grid;place-items:center;font-family:'Instrument Serif',var(--brand-font-display,Sora),serif;color:var(--brand-ink,#F7F5EF);"><div class="ehs-wrap" style="text-align:center;max-width:min(92vw,620px);padding:8px 12px;"><div class="ehs-eyebrow" style="font-family:'JetBrains Mono',monospace;font-size:15px;font-weight:600;letter-spacing:0.16em;text-transform:uppercase;color:var(--brand-accent-secondary,#F7B733);text-shadow:0 2px 10px rgba(0,0,0,0.72);">{{eyebrow}}</div><div class="ehs-serif" style="font-family:'Instrument Serif',Georgia,serif;font-size:52px;font-weight:400;line-height:1.0;letter-spacing:-0.015em;margin-top:8px;color:var(--brand-ink,#F7F5EF);text-shadow:0 4px 22px rgba(0,0,0,0.72),0 1px 4px rgba(0,0,0,0.85);">{{serif_line}} <em style="font-style:italic;color:var(--brand-accent-secondary,#F7B733);">{{italic_accent}}</em></div><div class="ehs-punch" style="font-family:'Inter','Sora',sans-serif;font-size:15px;font-weight:800;letter-spacing:0.16em;text-transform:uppercase;margin-top:12px;color:var(--brand-ink,#F7F5EF);text-shadow:0 2px 14px rgba(0,0,0,0.78);">{{sans_punch}}</div></div></div><script>(function(){if(!window.gsap)return;var w=document.querySelector('.ehs-wrap');var e=document.querySelector('.ehs-eyebrow');var s=document.querySelector('.ehs-serif');var p=document.querySelector('.ehs-punch');var tl=gsap.timeline({paused:true});tl.fromTo(w,{opacity:0},{opacity:1,duration:0.25,ease:'power2.out'}).fromTo(e,{opacity:0,y:8},{opacity:1,y:0,duration:0.26,ease:'power3.out'},0.04).fromTo(s,{opacity:0,y:16},{opacity:1,y:0,duration:0.38,ease:'expo.out'},0.10).fromTo(p,{opacity:0,y:10},{opacity:1,y:0,duration:0.3,ease:'power3.out'},0.22).to(w,{opacity:1,duration:1.75}).to(w,{opacity:0,y:-10,duration:0.3,ease:'power2.in'});window.__timelines=window.__timelines||{};window.__timelines.main=tl;})();</script>"#,
            default_duration_sec: 2.6,
            created_at: now,
        }),
        asset(StarterAssetSpec {
            id: "magazine-frame-border",
            name: "Magazine Frame Border",
            category: "overlays",
            tags: &[
                "magazine",
                "editorial",
                "border",
                "frame",
                "hairline",
                "masthead",
                "perimeter",
            ],
            props_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "masthead": { "type": "string" },
                    "issue_meta": { "type": "string" },
                    "accent_color": { "type": "string", "format": "color" }
                }
            }),
            default_props: serde_json::json!({
                "masthead": "SOLARIS JOURNAL",
                "issue_meta": "NO. 01 • OCT 2026",
                "accent_color": "#F7F5EF"
            }),
            html_source: r#"<div class="clip" data-start="0" data-duration="3.4" style="position:fixed;inset:6vh 5vw;pointer-events:none;background:transparent;font-family:var(--brand-font-display,'Instrument Serif',serif);color:{{accent_color}};"><div class="mfb-frame" style="position:absolute;inset:0;border:1px solid {{accent_color}};border-radius:2px;background:transparent;"><div style="display:flex;align-items:baseline;justify-content:space-between;gap:12px;padding:12px 16px;"><div class="mfb-head" style="font-family:'Instrument Serif',Georgia,serif;font-size:20px;font-weight:400;letter-spacing:0.04em;color:{{accent_color}};text-shadow:0 1px 10px rgba(0,0,0,0.75);">{{masthead}}</div><div class="mfb-meta" style="font-family:'JetBrains Mono',monospace;font-size:15px;font-weight:600;letter-spacing:0.12em;text-transform:uppercase;color:{{accent_color}};opacity:0.90;text-shadow:0 1px 10px rgba(0,0,0,0.75);">{{issue_meta}}</div></div></div></div><script>(function(){if(!window.gsap)return;var frame=document.querySelector('.mfb-frame');var head=document.querySelector('.mfb-head');var meta=document.querySelector('.mfb-meta');var tl=gsap.timeline({paused:true});tl.fromTo(frame,{opacity:0,scale:0.985},{opacity:1,scale:1,duration:0.45,ease:'expo.out'}).fromTo(head,{opacity:0,y:-6},{opacity:1,y:0,duration:0.35,ease:'power3.out'},0.10).fromTo(meta,{opacity:0,y:-6},{opacity:1,y:0,duration:0.35,ease:'power3.out'},0.16).to(frame,{opacity:1,duration:2.5}).to(frame,{opacity:0,duration:0.35,ease:'power2.in'});window.__timelines=window.__timelines||{};window.__timelines.main=tl;})();</script>"#,
            default_duration_sec: 3.4,
            created_at: now,
        }),
        asset(StarterAssetSpec {
            id: "prompt-composer-card",
            name: "Prompt Composer Card",
            category: "cards",
            tags: &["prompt", "ai", "claude", "card", "editorial", "cream", "ui"],
            props_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "recipient": { "type": "string" },
                    "prompt_text": { "type": "string" },
                    "status_label": { "type": "string" }
                }
            }),
            default_props: serde_json::json!({
                "recipient": "CLAUDE // COMPOSER",
                "prompt_text": "Cut the dead air, pace the B-roll to the beat, and grade for film contrast.",
                "status_label": "DONE"
            }),
            html_source: r#"<div class="clip" data-start="0" data-duration="3.0" style="display:grid;place-items:center;font-family:'Inter',var(--brand-font-body,Sora),sans-serif;color:#141915;"><div class="pcc-card" style="max-width:min(90vw,460px);width:100%;border-radius:14px;background:#F4F1EA;color:#141915;border:1px solid rgba(20,25,21,0.16);box-shadow:0 20px 48px rgba(8,4,4,0.34);overflow:hidden;"><div style="display:flex;align-items:center;justify-content:space-between;gap:12px;padding:11px 16px;border-bottom:1px solid rgba(20,25,21,0.10);background:rgba(20,25,21,0.03);"><span style="font-family:'JetBrains Mono',monospace;font-size:15px;font-weight:600;letter-spacing:0.08em;text-transform:uppercase;color:#3A423C;">{{recipient}}</span><span class="pcc-pill" style="display:inline-flex;align-items:center;gap:6px;padding:3px 10px;border-radius:999px;background:rgba(21,128,61,0.12);border:1px solid rgba(21,128,61,0.32);font-family:'JetBrains Mono',monospace;font-size:15px;font-weight:700;letter-spacing:0.08em;color:#14532D;"><span style="width:6px;height:6px;border-radius:999px;background:#16A34A;"></span><span>{{status_label}}</span></span></div><div style="padding:16px 18px 18px;"><div class="pcc-text" style="font-family:'Inter','Sora',sans-serif;font-size:16px;font-weight:500;line-height:1.42;letter-spacing:-0.01em;color:#141915;">{{prompt_text}}</div><div style="margin-top:12px;height:2px;width:42px;border-radius:999px;background:var(--brand-accent,#F05A00);"></div></div></div></div><script>(function(){if(!window.gsap)return;var card=document.querySelector('.pcc-card');var text=document.querySelector('.pcc-text');var pill=document.querySelector('.pcc-pill');var tl=gsap.timeline({paused:true});tl.fromTo(card,{opacity:0,y:16,scale:0.96},{opacity:1,y:0,scale:1,duration:0.4,ease:'expo.out'}).fromTo(text,{opacity:0,y:8},{opacity:1,y:0,duration:0.32,ease:'power3.out'},0.12).fromTo(pill,{opacity:0,scale:0.88},{opacity:1,scale:1,duration:0.28,ease:'back.out(1.6)'},0.20).to(card,{opacity:1,duration:2.15}).to(card,{opacity:0,y:-10,duration:0.32,ease:'power2.in'});window.__timelines=window.__timelines||{};window.__timelines.main=tl;})();</script>"#,
            default_duration_sec: 3.0,
            created_at: now,
        }),
        asset(StarterAssetSpec {
            id: "editorial-profile-pill",
            name: "Editorial Profile Pill",
            category: "social",
            tags: &[
                "profile",
                "handle",
                "pill",
                "following",
                "creator",
                "badge",
                "editorial",
            ],
            props_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "handle": { "type": "string" },
                    "status_text": { "type": "string" },
                    "caption": { "type": "string" }
                }
            }),
            default_props: serde_json::json!({
                "handle": "@solarisstudio",
                "status_text": "Following",
                "caption": "CREATOR NOTES"
            }),
            html_source: r#"<div class="clip" data-start="0" data-duration="2.8" style="display:grid;place-items:center;font-family:'Inter',var(--brand-font-body,Sora),sans-serif;color:#F4F1EA;"><div class="epp-pill" style="display:inline-flex;align-items:center;gap:12px;padding:8px 16px 8px 10px;border-radius:999px;background:#141915;border:1px solid rgba(244,241,234,0.22);box-shadow:0 16px 36px rgba(0,0,0,0.44);color:#F4F1EA;max-width:min(90vw,460px);"><span class="epp-status" style="display:inline-flex;align-items:center;gap:6px;padding:5px 12px;border-radius:999px;background:#F4F1EA;color:#141915;font-family:'Inter','Sora',sans-serif;font-size:15px;font-weight:700;letter-spacing:-0.01em;white-space:nowrap;"><svg width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="M3.5 8.5l3 3 6-7"/></svg><span>{{status_text}}</span></span><div><div style="font-family:'Inter','Sora',sans-serif;font-size:16px;font-weight:600;color:#F4F1EA;line-height:1.15;">{{handle}}</div><div style="font-family:'JetBrains Mono',monospace;font-size:15px;font-weight:500;letter-spacing:0.10em;text-transform:uppercase;color:var(--brand-accent-secondary,#F7B733);margin-top:2px;">{{caption}}</div></div></div></div><script>(function(){if(!window.gsap)return;var pill=document.querySelector('.epp-pill');var status=document.querySelector('.epp-status');var tl=gsap.timeline({paused:true});tl.fromTo(pill,{opacity:0,y:12,scale:0.92},{opacity:1,y:0,scale:1,duration:0.38,ease:'back.out(1.4)'}).fromTo(status,{opacity:0,scale:0.88},{opacity:1,scale:1,duration:0.28,ease:'power3.out'},0.10).to(pill,{opacity:1,duration:2.1}).to(pill,{opacity:0,y:-10,duration:0.3,ease:'power2.in'});window.__timelines=window.__timelines||{};window.__timelines.main=tl;})();</script>"#,
            default_duration_sec: 2.8,
            created_at: now,
        }),
    ]
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::registry::validate_single_asset;

    #[test]
    fn starter_code_assets_contains_30_valid_unique_assets() {
        let assets = starter_code_assets();
        assert_eq!(assets.len(), 30);

        let mut ids = HashSet::new();
        for asset in &assets {
            assert!(
                ids.insert(asset.id.as_str()),
                "duplicate starter asset id '{}'",
                asset.id
            );
            validate_single_asset(asset)
                .unwrap_or_else(|e| panic!("starter asset '{}' invalid: {e}", asset.id));
            assert!(
                asset.html_source.contains("data-start")
                    && asset.html_source.contains("data-duration"),
                "starter asset '{}' missing timing attributes",
                asset.id
            );
            assert!(
                asset.html_source.contains("--brand-"),
                "starter asset '{}' missing --brand- CSS variable",
                asset.id
            );
        }

        for expected_id in [
            "editorial-headline-split",
            "magazine-frame-border",
            "prompt-composer-card",
            "editorial-profile-pill",
        ] {
            assert!(
                ids.contains(expected_id),
                "missing new editorial starter asset '{expected_id}'"
            );
        }
    }
}
