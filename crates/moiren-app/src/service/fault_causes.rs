//! Service-side fault-cause catalog keys (issue #86, design 21 §4/§5).
//!
//! Convention: a user-visible fault cause raised by the service layer is a
//! stable English sentence that is itself a `locales/zh-CN.yml` catalog key.
//! The UI translates it at paint (`t!(fault.cause.as_str())` and
//! `t!(hint)` in shell/fault_popover.rs, `t!(snapshot.error.as_str())` for
//! the session error), so a locale switch re-renders stored faults without
//! service involvement and a catalog miss can only fall back to the key's
//! own English wording.
//!
//! Closed error enums from the layers below (`moiren_signal`'s registration
//! failures, `moiren_engine`'s [`Diagnostic`] kinds) map variant-by-variant
//! to their keys here and nowhere else; the exhaustive `match` arms make a
//! new variant without a key a compile error, and the ledger guards
//! (`DYNAMIC_KEY_EXCEPTIONS` in i18n_guards.rs, `ALLOWED_RUNTIME_KEYS` in
//! tests/i18n_ledger.rs) keep every key catalogued.
//!
//! A cause string with data baked in can never hit the catalog, so the
//! free-form payloads those types carry (backend HRESULT prose, compile
//! diagnostics) stay diagnostic data in the service log and never enter a
//! cause — the UI-facing "kind" is localized, the detail is not (the
//! `UiFailure::ExportInvalid` precedent for producer free text).

use moiren_core::graph::GraphError;
use moiren_engine::host::{AbsentKind, BackendError, Diagnostic, UnavailableKind, UnsupportedKind};
use moiren_signal::{RegisterError, UnregisterError};

pub(super) const PLUGIN_UNASSIGNED: &str = "No plugin is assigned to this channel";
pub(super) const PLUGIN_UNKNOWN: &str = "The assigned plugin has not been verified";
pub(super) const PLUGIN_OUT_OF_SCOPE: &str = "The assigned plugin is outside the scan locations";
pub(super) const PLUGIN_MISSING: &str = "The assigned plugin file is missing";
pub(super) const PLUGIN_QUARANTINED: &str = "The assigned plugin was quarantined during scanning";
pub(super) const PLUGIN_UNSUPPORTED: &str = "The assigned plugin has unsupported audio buses";
pub(super) const PLUGIN_PROBE_FAILED: &str =
    "The assigned plugin could not be verified during scanning";
pub(super) const PLUGIN_CHANNELS: &str = "The plugin and channel require the same channel count";
pub(super) const PLUGIN_BUSES: &str = "The plugin provides fewer sidechain inputs than this node has; choose the plugin again to update the node's ports";
pub(super) const PLUGIN_INIT_FAILED: &str = "The assigned plugin could not be opened for playback";

pub(super) fn is_plugin_preparation_cause(cause: &str) -> bool {
    matches!(
        cause,
        PLUGIN_UNASSIGNED
            | PLUGIN_UNKNOWN
            | PLUGIN_OUT_OF_SCOPE
            | PLUGIN_MISSING
            | PLUGIN_QUARANTINED
            | PLUGIN_UNSUPPORTED
            | PLUGIN_PROBE_FAILED
            | PLUGIN_CHANNELS
            | PLUGIN_BUSES
    )
}

pub(super) const PLUGIN_SCAN_INVALID_CONFIG: &str = "Plugin scan locations contain an invalid path";
pub(super) const PLUGIN_SCAN_INVALID_IMPORT: &str =
    "One or more selected paths cannot be imported as plugins";
pub(super) const PLUGIN_SCAN_RETRY_FAILED: &str = "The selected plugin module could not be retried";
pub(super) const PLUGIN_SCAN_FAILED: &str = "Plugin scanning could not be completed";
pub(super) const PLUGIN_SCAN_UNAVAILABLE: &str =
    "Plugin scanning requires the managed audio service";

/// The cause a waiting session reports when neither a blocked update nor a
/// stored fault names the diagnosis (the old code recorded the `Option`'s
/// Debug string `None` here).
pub(super) const RESOURCE_WAIT_CAUSE: &str =
    "The audio session is waiting for an audio device or resource";

/// Cause keys for the two payload-free engine project rejections that used
/// to fall through the managed driver's ack barrier as bare Display strings
/// (audit remediation: `ProjectError::InvalidProcessing` / `::Capacity`).
pub(super) const INVALID_PROCESSING: &str = "The audio processing configuration is invalid";
pub(super) const HOST_CAPACITY: &str = "The audio project exceeds the host's capacity";

/// The channel strip state is out of range for the node width (raised by
/// `candidate.rs validate_node_state`, the single node-state source).
pub(super) const MIXER_INVALID: &str = "Mixer gain or channel mode is invalid";
/// Mono/Swap switches applied to a node that is not a Balance node (the same
/// single source).
pub(super) const MONO_SWAP_ONLY_BALANCE: &str = "Mono and Swap only apply to Balance nodes";

/// The structured kind behind a rejected edit's cause (audit remediation):
/// the rejected-edit hint matches this instead of guessing from cause
/// substrings, and any cause without a kind carries no hint. Variants name
/// the production sites of the hint-carrying causes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EditFailureKind {
    /// A Source node has no input source bound (graph preparation).
    SourceUnbound,
    /// A Sink node has no output device bound (graph preparation).
    SinkUnbound,
    /// Two Source/Sink nodes claim the same physical device (preparation).
    SharedDevice,
    /// The channel strip state is out of range for the node (node-state
    /// validation).
    MixerStateInvalid,
    /// Mono/Swap requested on a non-Balance node (node-state validation).
    MonoSwapOnNonBalance,
}

/// Plain-language fixes for the common validation causes. Causes and hints
/// are English catalog keys; the UI translates them when rendering.
pub(crate) fn edit_hint(kind: EditFailureKind) -> &'static str {
    match kind {
        EditFailureKind::SourceUnbound => {
            "Choose an input source at the top of the channel, or delete the channel"
        }
        EditFailureKind::SinkUnbound => {
            "Choose an output device at the top of the channel, or delete the channel"
        }
        EditFailureKind::SharedDevice => {
            "Each device can feed one channel; unbind the other one first"
        }
        EditFailureKind::MixerStateInvalid => {
            "Faders cover −∞ to +24 dB; cycle the channel-mode button back to a valid setting"
        }
        EditFailureKind::MonoSwapOnNonBalance => {
            "These two switches only apply to Balance channels"
        }
    }
}

/// The category of an engine graph rejection (`ProjectError::Graph`). The
/// wrapped [`GraphError`] is closed and payload-free, so the variant-by-
/// variant mapping below is exhaustive — a new variant without a category is
/// a compile error — and the user-facing cause is the category key while the
/// specific variant stays diagnostic data in the service log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GraphRejection {
    /// The edit names a node, port or edge that is not in the graph.
    MissingReference,
    /// Node, port or edge identity capacity exhausted.
    GraphCapacity,
    /// A channel count is zero or unsupported, or a route's ends differ.
    ChannelMismatch,
    /// The route conflicts with the existing wiring (direction, occupied
    /// input, cycle).
    RouteConflict,
    /// The change needs the affected routes disconnected first.
    DisconnectFirst,
    /// Only Bus inputs can be added or removed independently.
    FixedPortLayout,
    /// The route's send gain or position is outside its valid range.
    InvalidSend,
    /// The layout violates the graph model contract (internal invariant).
    InvalidLayout,
}

impl GraphRejection {
    /// The stable cause key for this category.
    pub(crate) fn cause(self) -> &'static str {
        match self {
            Self::MissingReference => {
                "The edit names a node, port or route that is not in the graph"
            }
            Self::GraphCapacity => "The graph has reached its node, port or route limit",
            Self::ChannelMismatch => {
                "A channel count is zero or unsupported, or the route's ends differ"
            }
            Self::RouteConflict => "The route conflicts with the existing wiring",
            Self::DisconnectFirst => "Disconnect the affected routes before this change",
            Self::FixedPortLayout => "Only Bus inputs can be added or removed independently",
            Self::InvalidSend => "The route's send gain or position is outside its valid range",
            Self::InvalidLayout => "The graph layout violates the model contract",
        }
    }
}

/// One category per closed [`GraphError`] variant, here and nowhere else.
pub(crate) fn graph_rejection(error: &GraphError) -> GraphRejection {
    match error {
        GraphError::NodeNotFound | GraphError::PortNotFound | GraphError::EdgeNotFound => {
            GraphRejection::MissingReference
        }
        GraphError::TooManyNodes | GraphError::TooManyPorts | GraphError::TooManyEdges => {
            GraphRejection::GraphCapacity
        }
        GraphError::InvalidChannelCount | GraphError::ChannelMismatch => {
            GraphRejection::ChannelMismatch
        }
        GraphError::PortDirectionMismatch
        | GraphError::InputAlreadyConnected
        | GraphError::CycleDetected => GraphRejection::RouteConflict,
        GraphError::PortConnected | GraphError::StrandedEdges => GraphRejection::DisconnectFirst,
        GraphError::FixedPortLayout => GraphRejection::FixedPortLayout,
        GraphError::InvalidSendParameters => GraphRejection::InvalidSend,
        GraphError::InvalidNodeLayout => GraphRejection::InvalidLayout,
    }
}

/// One complete cause key per [`RegisterError`] variant: the spectrum relay
/// registers one application topic per analyzer node
/// (service/signals.rs `prepare_node_spectra`), and a failure surfaces as a
/// graph fault cause through `record_error`.
pub(super) fn spectrum_registration(error: &RegisterError) -> &'static str {
    match error {
        RegisterError::InvalidName => {
            "Spectrum analyzer streams could not be registered: invalid topic name"
        }
        RegisterError::InvalidCapacity => {
            "Spectrum analyzer streams could not be registered: invalid capacity or bus configuration"
        }
        RegisterError::SizeOverflow => {
            "Spectrum analyzer streams could not be registered: storage layout overflow"
        }
        RegisterError::BudgetExceeded => {
            "Spectrum analyzer streams could not be registered: bus byte budget exceeded"
        }
        RegisterError::TopicLimit => {
            "Spectrum analyzer streams could not be registered: topic limit reached"
        }
        RegisterError::DuplicateName => {
            "Spectrum analyzer streams could not be registered: duplicate topic name"
        }
        RegisterError::GenerationExhausted => {
            "Spectrum analyzer streams could not be registered: identity generation exhausted"
        }
        RegisterError::PayloadTooLarge => {
            "Spectrum analyzer streams could not be registered: publication payload too large"
        }
    }
}

/// One complete cause key per [`UnregisterError`] variant: the same relay
/// unregisters a stale analyzer topic before re-registering it at a new
/// shape, and that failure surfaces through the same fault channel.
pub(super) fn spectrum_unregistration(error: &UnregisterError) -> &'static str {
    match error {
        UnregisterError::Busy => {
            "Spectrum analyzer streams could not be re-registered: the previous topic still has a publisher binding or outstanding leases"
        }
        UnregisterError::Closed => {
            "Spectrum analyzer streams could not be re-registered: the previous topic is closed"
        }
        UnregisterError::ForeignTopic => {
            "Spectrum analyzer streams could not be re-registered: the previous topic belongs to another bus"
        }
    }
}

/// Media playlist playback and import causes. `MEDIA_PLAYER_UNAVAILABLE` is
/// raised by the engine wiring when the node has no live player (node gone
/// from the active graph, endpoint generation replaced); its consumer lands
/// with the wiring task, so the lib target may legitimately have no reference
/// yet — the catalog tests below keep it catalogued meanwhile.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) const MEDIA_PLAYER_UNAVAILABLE: &str = "The media player is not available";
pub(crate) const MEDIA_IMPORT_UNREADABLE: &str = "One or more selected paths could not be read";
/// Raised when an import request reaches a service that owns no worker pool
/// (the core driver) or cannot reserve a completion slot / scan-lane slot.
pub(crate) const MEDIA_IMPORT_UNAVAILABLE: &str = "Media import requires the managed audio service";
pub(crate) const MEDIA_FILE_UNREADABLE: &str = "The media file could not be opened";
/// Consumed by `media_error` below, whose production caller (the engine
/// wiring) arrives with the session task.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) const MEDIA_FORMAT_UNSUPPORTED: &str = "The media format is not supported";
pub(crate) const MEDIA_AUDIO_NOT_RUNNING: &str = "Start audio before playback";

/// One complete cause key per [`moiren_engine::media::MediaError`] variant:
/// the media transport wiring maps every engine media failure onto the
/// catalog exhaustively, so a new variant without a key is a compile error.
/// `NotFound`/`Io`/`Corrupt` all mean the file cannot be played as it exists
/// on disk; `Unsupported`/`Rate` mean the content is readable but the format
/// is not playable in this pipeline. The wiring (and with it the only
/// production caller) arrives with the session task, so the plain lib target
/// carries no reference yet — the catalog tests keep it catalogued meanwhile.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn media_error(error: &moiren_engine::media::MediaError) -> &'static str {
    use moiren_engine::media::MediaError;
    match error {
        MediaError::NotFound | MediaError::Io | MediaError::Corrupt => MEDIA_FILE_UNREADABLE,
        MediaError::Unsupported | MediaError::Rate => MEDIA_FORMAT_UNSUPPORTED,
    }
}

/// One cause key per engine [`Diagnostic`] kind — the blocked-update reason
/// and the session fault of a waiting engine. The payloads stay in the
/// service log; the user sees the localized kind. The closed kind enums
/// behind the three former String variants (audit remediation) are matched
/// exhaustively, so a new kind without a key decision is a compile error.
/// Every kind of a variant shares the variant's key: all of them describe a
/// resource the session waits on, and the per-kind detail never leaves the
/// service log.
pub(super) fn diagnostic_cause(diagnostic: &Diagnostic) -> &'static str {
    match diagnostic {
        Diagnostic::Backend(error) => match error {
            BackendError::ResourceUnavailable { kind, .. } => match kind {
                UnavailableKind::Busy
                | UnavailableKind::DriverUnavailable
                | UnavailableKind::DriverStateChanged
                | UnavailableKind::DirectionMissing
                | UnavailableKind::NotPresent
                | UnavailableKind::Pending
                | UnavailableKind::Timeout
                | UnavailableKind::OwnerStopped
                | UnavailableKind::PlatformFailure
                | UnavailableKind::Capacity
                | UnavailableKind::InvalidSequence => {
                    "An audio resource is temporarily unavailable"
                }
            },
            BackendError::ResourceAbsent { kind, .. } => match kind {
                AbsentKind::DeviceInvalidated
                | AbsentKind::EndpointInactive
                | AbsentKind::RemovedOrInactive => "An audio device is absent or was removed",
            },
            BackendError::Unsupported { kind, .. } => match kind {
                UnsupportedKind::SampleFormat
                | UnsupportedKind::SampleRate
                | UnsupportedKind::BufferShape
                | UnsupportedKind::DriverContract
                | UnsupportedKind::InvalidSelector
                | UnsupportedKind::InvalidRequest
                | UnsupportedKind::DeviceRejected
                | UnsupportedKind::PlatformLimit
                | UnsupportedKind::BoundaryLayout
                | UnsupportedKind::CapabilityMissing => {
                    "The audio backend does not support this configuration"
                }
            },
            BackendError::ExclusiveFormatUnsupported { .. }
            | BackendError::ExclusiveBufferBelowMinimum { .. } => {
                "The audio backend does not support this configuration"
            }
            BackendError::Failed(_) => "The audio backend failed",
            BackendError::Cancelled => "Audio preparation was cancelled",
            BackendError::WorkerPanicked => "The audio backend worker crashed",
        },
        Diagnostic::Compile(_) => "The audio engine rejected the routing plan",
        Diagnostic::Fault(_) => "The audio engine reported an internal fault",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The zh helper falls back to the English source on a catalog miss, so
    /// equality with the key means the zh-CN catalog has no entry for it.
    fn hits_catalog(key: &str) {
        assert!(!key.is_empty(), "empty cause key");
        assert_ne!(
            crate::i18n::zh(key),
            key,
            "no zh-CN catalog entry for cause key {key:?}"
        );
    }

    #[test]
    fn register_error_variants_map_to_catalog_keys() {
        let variants = [
            RegisterError::InvalidName,
            RegisterError::InvalidCapacity,
            RegisterError::SizeOverflow,
            RegisterError::BudgetExceeded,
            RegisterError::TopicLimit,
            RegisterError::DuplicateName,
            RegisterError::GenerationExhausted,
            RegisterError::PayloadTooLarge,
        ];
        for variant in variants {
            hits_catalog(spectrum_registration(&variant));
        }
    }

    #[test]
    fn unregister_error_variants_map_to_catalog_keys() {
        let variants = [
            UnregisterError::Busy,
            UnregisterError::Closed,
            UnregisterError::ForeignTopic,
        ];
        for variant in variants {
            hits_catalog(spectrum_unregistration(&variant));
        }
    }

    #[test]
    fn diagnostic_kinds_map_to_catalog_keys_without_payload_leakage() {
        let unavailable_kinds = [
            UnavailableKind::Busy,
            UnavailableKind::DriverUnavailable,
            UnavailableKind::DriverStateChanged,
            UnavailableKind::DirectionMissing,
            UnavailableKind::NotPresent,
            UnavailableKind::Pending,
            UnavailableKind::Timeout,
            UnavailableKind::OwnerStopped,
            UnavailableKind::PlatformFailure,
            UnavailableKind::Capacity,
            UnavailableKind::InvalidSequence,
        ];
        let absent_kinds = [
            AbsentKind::DeviceInvalidated,
            AbsentKind::EndpointInactive,
            AbsentKind::RemovedOrInactive,
        ];
        let unsupported_kinds = [
            UnsupportedKind::SampleFormat,
            UnsupportedKind::SampleRate,
            UnsupportedKind::BufferShape,
            UnsupportedKind::DriverContract,
            UnsupportedKind::InvalidSelector,
            UnsupportedKind::InvalidRequest,
            UnsupportedKind::DeviceRejected,
            UnsupportedKind::PlatformLimit,
            UnsupportedKind::BoundaryLayout,
            UnsupportedKind::CapabilityMissing,
        ];
        let mut diagnostics = Vec::new();
        for kind in unavailable_kinds {
            diagnostics.push(Diagnostic::Backend(BackendError::ResourceUnavailable {
                kind,
                detail: "probe detail".into(),
            }));
        }
        for kind in absent_kinds {
            diagnostics.push(Diagnostic::Backend(BackendError::ResourceAbsent {
                kind,
                detail: "probe detail".into(),
            }));
        }
        for kind in unsupported_kinds {
            diagnostics.push(Diagnostic::Backend(BackendError::Unsupported {
                kind,
                detail: "probe detail".into(),
            }));
        }
        diagnostics.extend([
            Diagnostic::Backend(BackendError::Failed("probe detail".into())),
            Diagnostic::Backend(BackendError::Cancelled),
            Diagnostic::Backend(BackendError::WorkerPanicked),
            Diagnostic::Compile("probe detail".into()),
            Diagnostic::Fault("probe detail".into()),
        ]);
        for diagnostic in &diagnostics {
            let key = diagnostic_cause(diagnostic);
            hits_catalog(key);
            assert!(
                !key.contains("probe"),
                "diagnostic payload leaked into the cause key: {key:?}"
            );
        }
        hits_catalog(RESOURCE_WAIT_CAUSE);
    }

    #[test]
    fn graph_rejections_map_to_catalog_keys() {
        let variants = [
            GraphError::NodeNotFound,
            GraphError::PortNotFound,
            GraphError::EdgeNotFound,
            GraphError::TooManyPorts,
            GraphError::TooManyNodes,
            GraphError::TooManyEdges,
            GraphError::InvalidChannelCount,
            GraphError::ChannelMismatch,
            GraphError::PortDirectionMismatch,
            GraphError::InputAlreadyConnected,
            GraphError::CycleDetected,
            GraphError::FixedPortLayout,
            GraphError::PortConnected,
            GraphError::StrandedEdges,
            GraphError::InvalidSendParameters,
            GraphError::InvalidNodeLayout,
        ];
        for variant in variants {
            hits_catalog(graph_rejection(&variant).cause());
        }
        hits_catalog(INVALID_PROCESSING);
        hits_catalog(HOST_CAPACITY);
    }

    #[test]
    fn edit_failure_kinds_map_to_catalog_hints() {
        let kinds = [
            EditFailureKind::SourceUnbound,
            EditFailureKind::SinkUnbound,
            EditFailureKind::SharedDevice,
            EditFailureKind::MixerStateInvalid,
            EditFailureKind::MonoSwapOnNonBalance,
        ];
        for kind in kinds {
            hits_catalog(edit_hint(kind));
        }
        hits_catalog(MIXER_INVALID);
        hits_catalog(MONO_SWAP_ONLY_BALANCE);
    }

    #[test]
    fn media_error_variants_and_media_cause_keys_hit_the_catalog() {
        let errors = [
            moiren_engine::media::MediaError::NotFound,
            moiren_engine::media::MediaError::Unsupported,
            moiren_engine::media::MediaError::Corrupt,
            moiren_engine::media::MediaError::Io,
            moiren_engine::media::MediaError::Rate,
        ];
        for error in errors {
            hits_catalog(media_error(&error));
        }
        for key in [
            MEDIA_FILE_UNREADABLE,
            MEDIA_FORMAT_UNSUPPORTED,
            MEDIA_AUDIO_NOT_RUNNING,
            MEDIA_PLAYER_UNAVAILABLE,
            MEDIA_IMPORT_UNREADABLE,
            MEDIA_IMPORT_UNAVAILABLE,
        ] {
            hits_catalog(key);
        }
    }

    #[test]
    fn media_error_maps_the_two_failure_classes_to_distinct_keys() {
        use moiren_engine::media::MediaError;
        for error in [MediaError::NotFound, MediaError::Io, MediaError::Corrupt] {
            assert_eq!(media_error(&error), MEDIA_FILE_UNREADABLE);
        }
        for error in [MediaError::Unsupported, MediaError::Rate] {
            assert_eq!(media_error(&error), MEDIA_FORMAT_UNSUPPORTED);
        }
    }
}
