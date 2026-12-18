//! Hanzo Enso & Zen chat model catalog served by `api.hanzo.ai`.
//!
//! Provides context windows, vision capability, picker ordering, first-party
//! classification, and the `service_tier` strip rule (`api.hanzo.ai` prices
//! requests by model alone and rejects any `service_tier` field).

/// Canonical Hanzo API v1 base URL.
pub const API_BASE: &str = "https://api.hanzo.ai/v1";

/// Default model slug when no explicit model is selected.
pub const DEFAULT_MODEL: &str = "enso-auto";

/// `api.hanzo.ai` rejects `service_tier` fields with HTTP 400.
pub const SERVICE_TIERS: bool = false;

/// Metadata the coding agent needs for one served chat model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Model {
    pub slug: &'static str,
    pub name: &'static str,
    /// Context window in tokens.
    pub window: u64,
    /// Accepts image inputs as well as text.
    pub vision: bool,
    /// Listed directly in interactive model pickers (aliases remain `false`).
    pub listed: bool,
}

const MILLION: u64 = 1_000_000;

const fn model(slug: &'static str, name: &'static str, vision: bool) -> Model {
    Model {
        slug,
        name,
        window: MILLION,
        vision,
        listed: true,
    }
}

const fn alias(slug: &'static str, name: &'static str, vision: bool) -> Model {
    Model {
        slug,
        name,
        window: MILLION,
        vision,
        listed: false,
    }
}

/// Ordered Enso first, then Zen 7 -> Zen 6 -> Zen 5 -> Zen, followed by unlisted aliases.
pub const MODELS: &[Model] = &[
    // 1. Hanzo Enso (orchestrated & hybrid)
    model("enso-auto", "Enso Auto", true),
    model("enso", "Enso", true),
    model("enso-pro", "Enso Pro", false),
    model("enso-ultra", "Enso Ultra", true),
    model("enso-max", "Enso Max", true),
    model("enso-flash", "Enso Flash", true),
    model("enso-free", "Enso Free", true),
    model("hybrid/auto", "Hybrid Auto", true),
    // 2. Hanzo Zen 7
    model("zen7", "Zen 7", true),
    model("zen7-coder", "Zen 7 Coder", true),
    model("zen7-cyber", "Zen 7 Cyber", true),
    model("zen7-mini", "Zen 7 Mini", true),
    // 3. Hanzo Zen 6
    model("zen6", "Zen 6", true),
    model("zen6-max", "Zen 6 Max", true),
    model("zen6-coder", "Zen 6 Coder", true),
    model("zen6-flash", "Zen 6 Flash", true),
    Model {
        slug: "zen6-nano",
        name: "Zen 6 Nano",
        window: 32_768,
        vision: true,
        listed: true,
    },
    // 4. Hanzo Zen 5 & Zen specialized
    model("zen5", "Zen 5", true),
    model("zen5-pro", "Zen 5 Pro", false),
    model("zen5-coder", "Zen 5 Coder", false),
    model("zen5-flash", "Zen 5 Flash", true),
    model("zen5-mini", "Zen 5 Mini", false),
    model("zen5-spark", "Zen 5 Spark", true),
    model("zen5-evo", "Zen 5 Evo", true),
    model("zen-vl", "Zen VL", true),
    model("zen-free", "Zen Free", true),
    // 5. Unlisted aliases & non-coding modalities (kept for metadata/window lookup)
    alias("hanzo/enso", "Enso", true),
    alias("hanzo/hybrid", "Hybrid Auto", true),
    alias("hanzo/zen", "Zen", true),
    alias("zen-coder", "Zen Coder", true),
    alias("hybrid", "Hybrid Auto", true),
    alias("enso-hybrid", "Enso Hybrid", true),
    alias("zen-hybrid", "Zen Hybrid", true),
    alias("zen-ocr", "Zen OCR", true),
    alias("zen-relational", "Zen Relational", false),
    alias("zen-tabular", "Zen Tabular", false),
];

/// Whether `base_url` points at [`API_BASE`].
pub fn is_hanzo(base_url: Option<&str>) -> bool {
    base_url.is_some_and(|url| url.trim_end_matches('/') == API_BASE)
}

/// Returns the `service_tier` to send for `base_url`: always `None` for `api.hanzo.ai`.
pub fn service_tier_for(base_url: Option<&str>, tier: Option<String>) -> Option<String> {
    tier.filter(|_| SERVICE_TIERS || !is_hanzo(base_url))
}

/// Whether `slug` is an on-device local model served by `hanzo-engine` rather than `api.hanzo.ai`.
pub fn is_local_only(slug: &str) -> bool {
    matches!(
        slug.trim().to_ascii_lowercase().as_str(),
        "zen6-nano" | "zenlm/zen6-nano" | "hanzoai/zen6-nano"
    )
}

/// Whether `slug` is a chat/coding model rather than embedding, rerank, guard, audio, 3D, batch, or image/video.
pub fn is_chat_model(slug: &str) -> bool {
    let lower = slug.trim().to_ascii_lowercase();
    if lower.ends_with(":batch") {
        return false;
    }
    ![
        "embed",
        "rerank",
        "moderation",
        "guard",
        "whisper",
        "tts",
        "asr",
        "speech",
        "voice",
        "flux",
        "imagen",
        "image",
        "dall-e",
        "veo",
        "sora",
        "video",
        "music",
        "foley",
        "scribe",
        "director",
        "zen-3d",
        "zen-ocr",
        "zen-relational",
        "zen-tabular",
        "/wan-",
        "/happyhorse-",
    ]
    .iter()
    .any(|blocked| lower.contains(blocked))
}

/// Whether `slug` is a Hanzo Enso / Hybrid orchestrated model.
pub fn is_enso(slug: &str) -> bool {
    let lower = slug.trim().to_ascii_lowercase();
    lower == "enso"
        || lower.starts_with("enso-")
        || lower.starts_with("hanzo/enso")
        || lower == "hybrid"
        || lower.starts_with("hybrid/")
        || lower.starts_with("hanzo/hybrid")
}

/// Whether `slug` is a first-party Hanzo Enso or Zen chat model.
pub fn is_first_party(slug: &str) -> bool {
    let lower = slug.trim().to_ascii_lowercase();
    if !is_chat_model(&lower) {
        return false;
    }
    if find(&lower).is_some() {
        return true;
    }
    is_enso(&lower)
        || lower == "zen"
        || lower.starts_with("zen-")
        || lower.starts_with("zen5")
        || lower.starts_with("zen6")
        || lower.starts_with("zen7")
        || lower.starts_with("hanzo/zen")
        || lower.starts_with("zenlm/")
        || lower.starts_with("hanzoai/")
}

/// Deterministic picker sort priority: Enso (`0..9`) -> Zen (`10..49`) -> Third-party (`200+`).
pub fn picker_priority(slug: &str) -> i32 {
    let lower = slug.trim().to_ascii_lowercase();
    if let Some(index) = MODELS
        .iter()
        .filter(|m| m.listed)
        .position(|m| m.slug == lower)
    {
        return if is_enso(&lower) {
            index as i32
        } else {
            10 + index as i32
        };
    }
    if is_enso(&lower) {
        return 9;
    }
    if is_first_party(&lower) {
        return 45;
    }
    200
}

/// Looks up a served chat model by `slug` (case-insensitive, whitespace-trimmed).
pub fn find(slug: &str) -> Option<&'static Model> {
    let lower = slug.trim().to_ascii_lowercase();
    MODELS.iter().find(|model| model.slug == lower)
}

/// Context window in tokens for `slug`, falling back to `1_000_000` for unknown first-party
/// slugs or `272_000` for unrecognized external slugs.
pub fn context_window(slug: &str) -> u64 {
    if let Some(m) = find(slug) {
        return m.window;
    }
    if is_first_party(slug) {
        MILLION
    } else {
        272_000
    }
}

/// Short display label for status indicators (e.g., `"Enso"` for `"enso-auto"`).
pub fn compact_name<'a>(slug: &str, display_name: &'a str) -> &'a str {
    let trimmed_slug = slug.trim();
    if trimmed_slug.eq_ignore_ascii_case("enso-auto")
        || trimmed_slug.eq_ignore_ascii_case("enso")
        || display_name.trim().eq_ignore_ascii_case("Enso Auto")
    {
        return "Enso";
    }
    if let Some(stripped) = display_name.trim().strip_suffix(" Auto") {
        if !stripped.is_empty() {
            return stripped;
        }
    }
    if let Some(model) = find(trimmed_slug) {
        if let Some(stripped) = model.name.strip_suffix(" Auto") {
            return stripped;
        }
        return model.name;
    }
    display_name.trim()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_model_is_in_catalog() {
        let m = find(DEFAULT_MODEL).expect("default model must exist in catalog");
        assert_eq!(m.window, 1_000_000);
        assert!(m.listed);
    }

    #[test]
    fn every_slug_is_unique() {
        for (idx, m) in MODELS.iter().enumerate() {
            assert!(
                !MODELS[..idx].iter().any(|other| other.slug == m.slug),
                "duplicate model slug {}",
                m.slug
            );
        }
    }

    #[test]
    fn enso_sorts_before_zen7_before_zen6_before_zen5_before_third_party() {
        assert!(picker_priority("enso-auto") < picker_priority("enso"));
        assert!(picker_priority("enso-free") < picker_priority("zen7"));
        assert!(picker_priority("hybrid/auto") < picker_priority("zen7"));
        assert!(picker_priority("zen7") < picker_priority("zen7-coder"));
        assert!(picker_priority("zen7-mini") < picker_priority("zen6"));
        assert!(picker_priority("zen6") < picker_priority("zen6-nano"));
        assert!(picker_priority("zen6-nano") < picker_priority("zen5"));
        assert!(picker_priority("zen-free") < picker_priority("anthropic/claude-sonnet-4-6"));
        assert!(picker_priority("zen-free") < picker_priority("openai/gpt-5"));
        assert_eq!(find("zen7-coder").expect("zen7-coder").window, 1_000_000);
        assert_eq!(find("zen7-cyber").expect("zen7-cyber").window, 1_000_000);
        assert_eq!(
            find("zen-coder").expect("zen-coder alias").window,
            1_000_000
        );
    }

    #[test]
    fn first_party_distinguishes_hanzo_from_third_party_and_non_chat() {
        assert!(is_first_party("enso-auto"));
        assert!(is_first_party("zen7"));
        assert!(is_first_party("zen7-pro-preview"));
        assert!(is_first_party("zen6-flash"));
        assert!(is_first_party("zen6-nano"));
        assert!(is_first_party("zenlm/zen7-coder"));
        assert!(!is_first_party("anthropic/claude-sonnet-4-6"));
        assert!(!is_first_party("openai/gpt-5"));
        assert!(!is_first_party("zen-embedding"));
        assert!(!is_chat_model("text-embedding-3-large"));
        assert!(!is_chat_model("bge-reranker-v2"));
        assert!(!is_chat_model("zen7:batch"));
    }

    #[test]
    fn no_service_tier_goes_to_hanzo() {
        assert!(is_hanzo(Some(API_BASE)));
        assert!(is_hanzo(Some("https://api.hanzo.ai/v1/")));
        assert!(!is_hanzo(Some("https://api.openai.com/v1")));
        for tier in ["priority", "flex", "fast", "default"] {
            assert_eq!(service_tier_for(Some(API_BASE), Some(tier.into())), None);
        }
        assert_eq!(
            service_tier_for(Some("https://api.openai.com/v1"), Some("priority".into())),
            Some("priority".into())
        );
    }

    #[test]
    fn compact_names_shorten_auto_labels() {
        assert_eq!(compact_name("enso-auto", "Enso Auto"), "Enso");
        assert_eq!(compact_name("zen7-coder", "Zen 7 Coder"), "Zen 7 Coder");
        assert_eq!(compact_name("hybrid/auto", "Hybrid Auto"), "Hybrid");
    }
}
