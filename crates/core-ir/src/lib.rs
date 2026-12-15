pub mod commands;
pub mod engine;
pub mod error;
pub mod grade;
pub mod model;
pub mod registry;
pub mod starter_assets;
pub mod templates;

pub use commands::{
    AgentRole, CommandMeta, EngineEvent, EngineEventEnvelope, OpResult, ProjectDelta,
    TimelineCommand,
};
pub use engine::{MAX_BATCH_COMMANDS, ProjectEngine, TrackLock, load_project, save_project_atomic};
pub use error::CoreError;
pub use grade::{
    LookPresetSpec, NAMED_LOOK_PRESETS, compose_effective_grade, resolve_effective_color_grade,
};
pub use model::{
    AspectPreset, AudioSettings, BrandPlaybook, BrandReferenceAsset, BrandReferenceKind,
    BrandTokens, CanvasConfig, CaptionBlock, CaptionPreset, CaptionWord, Clip, ClipKind,
    ColorGrade, ExportFormat, ExportJobStatus, ExportQuality, ExportRequest, ExportState,
    GfxInstance, LogEntry, LogLevel, MediaAsset, MediaIntelligenceManifest, MediaKind,
    MotionAssertion, OpLogEntry, Project, QaCheckItem, QaReport, QaSeverity, RgbTriplet,
    SavedCodeAsset, SmartReframeBox, SpeedRampPreset, SwarmRunState, SwarmRunStatus, TimeSpan,
    Track, TrackKind, TranscriptWord, Transform2D, TransitionKind, TransitionSpec,
    canonical_t2_track,
};
pub use registry::{
    CodeAssetPackManifest, MAX_GFX_HTML_BYTES, SOLARIS_ASSET_PACK_SCHEMA_VERSION,
    build_asset_pack_manifest, validate_asset_pack_manifest, validate_single_asset,
};
pub use starter_assets::starter_code_assets;
pub use templates::{ProjectTemplateInfo, builtin_templates, get_template, instantiate_template};
