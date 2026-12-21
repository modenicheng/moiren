//! Windows audio session view models shared by the service and the UI: the
//! session-mixer row models (`ApplicationSession`, `EndpointSessions`,
//! `SessionRowKind`, `MoveStatus`/`MoveFailure`, `SessionWrite`), executable
//! icon pixels, and the lock-free `ApplicationMeter` reading handle whose
//! window duration is derived from the native sample rate.
//!
//! The COM session worker that produces these rows (subscriptions, volume
//! writes, application move orchestration, per-application process-loopback
//! meters) stays in moiren-windows-audio; that crate is this crate's
//! dependent, so the row models can evolve without touching the transport
//! crate. The crate compiles on every platform: row models and meters are
//! portable, icon extraction is cfg(windows).

/// Native rate the application meter windows are expressed over. Single
/// source of truth stays [moiren-audio-clock]; this re-export keeps the
/// crate-internal `crate::NATIVE_SAMPLE_RATE` spelling the moved module uses.
pub(crate) use moiren_audio_clock::NATIVE_SAMPLE_RATE;

pub mod session_mixer;
