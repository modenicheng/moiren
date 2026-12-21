//! Shared WASAPI negotiation kernel.
//!
//! Single source for the pieces the retired dual stacks had duplicated:
//! PCM/floating-point sub-format GUIDs, WAVEFORMATEX descriptor parsing, the
//! IAudioClient3 rejection matrix, endpoint friendly names, and the shared
//! and exclusive initialization sequences.

use windows::{
    Win32::{
        Devices::FunctionDiscovery::PKEY_Device_FriendlyName,
        Foundation::{E_NOINTERFACE, E_NOTIMPL, E_UNEXPECTED, S_OK},
        Media::Audio::{
            AUDCLNT_E_UNSUPPORTED_FORMAT, AUDCLNT_SHAREMODE_EXCLUSIVE, AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
            AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, DEVICE_STATE_ACTIVE, EDataFlow, IAudioClient,
            IAudioClient3, IAudioSessionControl2, IAudioSessionEnumerator, IAudioSessionManager2,
            IMMDevice, IMMDeviceEnumerator, IMMEndpoint, MMDeviceEnumerator, WAVEFORMATEX,
            WAVEFORMATEXTENSIBLE, WAVEFORMATEXTENSIBLE_0,
        },
        System::{
            Com::{CLSCTX_ALL, CoCreateInstance, STGM_READ},
            Variant::VT_LPWSTR,
        },
    },
    core::{GUID, HRESULT, HSTRING, Interface},
};

/// KSDATAFORMAT_SUBTYPE_PCM: integer samples in the container.
pub(crate) const SUBFORMAT_PCM: GUID = GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);
/// KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: floating-point samples in the container.
pub(crate) const SUBFORMAT_FLOAT: GUID = GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

/// WAVE_FORMAT_EXTENSIBLE tag.
pub(crate) const EXTENSIBLE_TAG: u16 = 0xfffe;
/// Mandatory EXTENSIBLE extension bytes after the WAVEFORMATEX header.
pub(crate) const EXTENSION_BYTES: usize =
    size_of::<WAVEFORMATEXTENSIBLE>() - size_of::<WAVEFORMATEX>();

/// Request bounds for wasapi.rs's open path; out-of-range requests are
/// rejected before any COM call. The bridge's demand ring capacity is
/// bounded; larger buffer requests are a bug.
pub(crate) const MIN_SAMPLE_RATE_HZ: u32 = 8_000;
pub(crate) const MAX_SAMPLE_RATE_HZ: u32 = 384_000;
pub(crate) const MAX_BUFFER_FRAMES: u32 = 65_536;
pub(crate) const MAX_CHANNELS: usize = 32;

/// One failed WASAPI COM stage: the call-site label and its raw HRESULT.
///
/// The stage text is observable in per-stack reports; every stack converts
/// this into its own error type without rewriting the label.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StageError {
    pub stage: &'static str,
    pub hresult: i32,
}

impl StageError {
    pub(crate) fn new(stage: &'static str, error: windows::core::Error) -> Self {
        Self {
            stage,
            hresult: error.code().0,
        }
    }
}

/// Label a COM result with its stage: the shared shape behind every stack's
/// `api()` wrapper.
pub(crate) fn stage<T>(
    label: &'static str,
    result: windows::core::Result<T>,
) -> Result<T, StageError> {
    result.map_err(|error| StageError::new(label, error))
}

/// Create the in-process `MMDeviceEnumerator` on the caller's initialized
/// apartment. Every endpoint lookup path starts from this same activation.
pub(crate) fn device_enumerator() -> windows::core::Result<IMMDeviceEnumerator> {
    // SAFETY: in-process COM activation on the caller's initialized apartment.
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

/// Look up one endpoint through an existing enumerator. Callers keep their
/// own stage labels and error mapping.
pub(crate) fn get_device(
    enumerator: &IMMDeviceEnumerator,
    endpoint_id: &str,
) -> windows::core::Result<IMMDevice> {
    // SAFETY: the enumerator belongs to the caller's initialized apartment;
    // the temporary HSTRING outlives the call.
    unsafe { enumerator.GetDevice(&HSTRING::from(endpoint_id)) }
}

/// Project a device onto its endpoint data flow. Callers map the two calls
/// through their own stage reporting; this only shares the projection.
pub(crate) fn endpoint_data_flow(device: &IMMDevice) -> windows::core::Result<EDataFlow> {
    let endpoint: IMMEndpoint = device.cast()?;
    // SAFETY: endpoint is the live interface just cast from the caller's device.
    unsafe { endpoint.GetDataFlow() }
}

/// Open a pinned endpoint by ID on the calling thread's apartment: the
/// `MMDeviceEnumerator` creation and `GetDevice` pair shared by production
/// and probe stacks. Callers keep their own stage labels and error mapping.
pub(crate) fn open_endpoint_device(
    endpoint_id: &str,
) -> windows::core::Result<windows::Win32::Media::Audio::IMMDevice> {
    get_device(&device_enumerator()?, endpoint_id)
}

/// Activate an endpoint service (`IAudioClient`, session manager, topology)
/// with the crate's single in-process activation context.
pub(crate) fn activate<T: Interface>(device: &IMMDevice) -> windows::core::Result<T> {
    // SAFETY: the caller owns the COM apartment and the live endpoint.
    unsafe { device.Activate(CLSCTX_ALL, None) }
}

/// Read an endpoint's MMDevice identifier, taking ownership of the
/// task-allocated string.
pub(crate) fn device_id(device: &IMMDevice) -> windows::core::Result<String> {
    // SAFETY: GetId returns an owned task-memory string on success.
    let id = unsafe { device.GetId()? };
    crate::win32_raii::take_string(id)
}

/// Whether the endpoint currently reports `DEVICE_STATE_ACTIVE`.
pub(crate) fn device_is_active(device: &IMMDevice) -> windows::core::Result<bool> {
    // SAFETY: device is live on the caller's apartment thread.
    Ok(unsafe { device.GetState()? } == DEVICE_STATE_ACTIVE)
}

/// Activate the per-endpoint session manager shared by the catalog and the
/// session mixer.
pub(crate) fn session_manager(device: &IMMDevice) -> windows::core::Result<IAudioSessionManager2> {
    activate(device)
}

/// Open a session manager's enumerator.
pub(crate) fn session_enumerator(
    manager: &IAudioSessionManager2,
) -> windows::core::Result<IAudioSessionEnumerator> {
    // SAFETY: manager is live on the caller's apartment thread.
    unsafe { manager.GetSessionEnumerator() }
}

/// Raw `IAudioSessionControl2::GetProcessId` keeping the HRESULT status beside
/// the PID: success statuses (`S_OK`, `AUDCLNT_S_NO_SINGLE_PROCESS`) must stay
/// distinguishable, while the convenience binding discards them.
pub(crate) fn session_process_id(control: &IAudioSessionControl2) -> (HRESULT, u32) {
    let mut process_id = 0;
    // SAFETY: control is live on the caller's apartment thread and
    // process_id is a valid writable u32 slot for the vtable call.
    let status = unsafe {
        (Interface::vtable(control).GetProcessId)(Interface::as_raw(control), &mut process_id)
    };
    (status, process_id)
}

/// GetMixFormat with the shared null-descriptor guard: the audio engine must
/// always hand back a format, so a null pointer is an unexpected failure.
/// The returned allocation stays owned by the caller until its TaskMemory drop.
pub(crate) fn mix_format(
    client: &IAudioClient,
) -> windows::core::Result<crate::win32_raii::TaskMemory<WAVEFORMATEX>> {
    use windows::Win32::Foundation::E_UNEXPECTED;
    // SAFETY: COM call on a live client; the returned pointer is owned.
    let memory = crate::win32_raii::TaskMemory(unsafe { client.GetMixFormat()? });
    if memory.0.is_null() {
        return Err(windows::core::Error::from_hresult(E_UNEXPECTED));
    }
    Ok(memory)
}

/// A tag-dispatched parse of one owned WAVEFORMATEX allocation.
#[derive(Clone)]
pub(crate) enum ParsedDescriptor {
    /// WAVE_FORMAT_PCM: no extension; the sub-format resolves to PCM.
    Pcm { base: WAVEFORMATEX },
    /// WAVE_FORMAT_IEEE_FLOAT: no extension; the sub-format resolves to FLOAT.
    Float { base: WAVEFORMATEX },
    /// WAVE_FORMAT_EXTENSIBLE with at least the mandatory extension bytes.
    Extensible(WAVEFORMATEXTENSIBLE),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DescriptorError {
    /// Unknown format tag, or EXTENSIBLE with a truncated extension.
    UnsupportedTag,
}

impl ParsedDescriptor {
    /// The packed base header, copied by value.
    #[cfg(test)]
    pub(crate) fn base(&self) -> WAVEFORMATEX {
        match self {
            Self::Pcm { base } | Self::Float { base } => *base,
            Self::Extensible(extended) => extended.Format,
        }
    }

    /// Valid bits per sample; present for EXTENSIBLE only.
    #[cfg(test)]
    pub(crate) fn valid_bits(&self) -> Option<u16> {
        match self {
            Self::Extensible(extended) => {
                // SAFETY: reading the only Windows-initialized member of the
                // by-value extension copy; no native reference escapes.
                Some(unsafe { extended.Samples.wValidBitsPerSample })
            }
            Self::Pcm { .. } | Self::Float { .. } => None,
        }
    }

    /// Channel mask; present for EXTENSIBLE only.
    #[cfg(test)]
    pub(crate) fn channel_mask(&self) -> Option<u32> {
        match self {
            Self::Extensible(extended) => Some(extended.dwChannelMask),
            Self::Pcm { .. } | Self::Float { .. } => None,
        }
    }

    /// The resolved sub-format GUID.
    #[cfg(test)]
    pub(crate) fn sub_format(&self) -> GUID {
        match self {
            Self::Pcm { .. } => SUBFORMAT_PCM,
            Self::Float { .. } => SUBFORMAT_FLOAT,
            Self::Extensible(extended) => extended.SubFormat,
        }
    }

    /// Materialize the descriptor as WAVEFORMATEXTENSIBLE, synthesizing the
    /// extension for the bare PCM/IEEE-float tags.
    pub(crate) fn into_extensible(self) -> WAVEFORMATEXTENSIBLE {
        match self {
            Self::Extensible(extended) => extended,
            Self::Pcm { base } => synthesize_extensible(base, SUBFORMAT_PCM),
            Self::Float { base } => synthesize_extensible(base, SUBFORMAT_FLOAT),
        }
    }
}

fn synthesize_extensible(base: WAVEFORMATEX, sub_format: GUID) -> WAVEFORMATEXTENSIBLE {
    WAVEFORMATEXTENSIBLE {
        Format: base,
        Samples: WAVEFORMATEXTENSIBLE_0 {
            wValidBitsPerSample: base.wBitsPerSample,
        },
        dwChannelMask: 0,
        SubFormat: sub_format,
    }
}

/// Parse the format-tag dispatch of an owned descriptor allocation.
///
/// # Safety
///
/// `pointer` must be valid for reads of `size_of::<WAVEFORMATEX>()` and,
/// when the tag is EXTENSIBLE with sufficient `cbSize`, of the extension
/// bytes. Callers only pass GetMixFormat-owned or test-owned complete
/// allocations; fields are read packed by value so no reference to an
/// unaligned native field escapes.
pub(crate) unsafe fn parse_descriptor(
    pointer: *const WAVEFORMATEX,
) -> Result<ParsedDescriptor, DescriptorError> {
    // SAFETY: caller guarantees the complete allocation (see above).
    let base = unsafe { pointer.read_unaligned() };
    match base.wFormatTag {
        1 => Ok(ParsedDescriptor::Pcm { base }),
        3 => Ok(ParsedDescriptor::Float { base }),
        EXTENSIBLE_TAG if usize::from(base.cbSize) >= EXTENSION_BYTES => {
            // SAFETY: the EXTENSIBLE branch requires the extension bytes.
            Ok(ParsedDescriptor::Extensible(unsafe {
                pointer.cast::<WAVEFORMATEXTENSIBLE>().read_unaligned()
            }))
        }
        _ => Err(DescriptorError::UnsupportedTag),
    }
}

/// HRESULTs that abandon the IAudioClient3 path in favor of the legacy
/// shared initialization at either the interface query or the capability
/// query: the endpoint does not implement, or rejects the format for, the
/// Client3 negotiation.
///
/// The open path maps both rejections to the same legacy-compatibility
/// fallback; stage strictness stays at its call site.
pub(crate) fn client3_rejects_format(code: windows::core::HRESULT) -> bool {
    matches!(
        code,
        E_NOINTERFACE | E_NOTIMPL | AUDCLNT_E_UNSUPPORTED_FORMAT
    )
}

/// GetSharedModeEnginePeriod frame bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct EnginePeriods {
    pub default_frames: u32,
    pub fundamental_frames: u32,
    pub min_frames: u32,
    pub max_frames: u32,
}

/// Query the shared-mode engine period capabilities for one client format.
///
/// # Safety
///
/// `format` must be valid for reads of the complete base+cbSize allocation
/// for the duration of the call.
pub(crate) unsafe fn shared_engine_periods(
    client3: &IAudioClient3,
    format: *const WAVEFORMATEX,
) -> windows::core::Result<EnginePeriods> {
    let mut periods = EnginePeriods {
        default_frames: 0,
        fundamental_frames: 0,
        min_frames: 0,
        max_frames: 0,
    };
    // SAFETY: caller guarantees the descriptor (see above); the owner
    // retains its validated client through preparation, and this query
    // follows SetClientProperties for each stream.
    unsafe {
        client3.GetSharedModeEnginePeriod(
            format,
            &mut periods.default_frames,
            &mut periods.fundamental_frames,
            &mut periods.min_frames,
            &mut periods.max_frames,
        )?;
    }
    Ok(periods)
}

/// Legacy shared (`IAudioClient::Initialize`) flags: event-driven, with
/// AUTOCONVERTPCM | SRC_DEFAULT_QUALITY so Windows converts between the
/// client format and the endpoint mix. Session persistence keeps the
/// Windows default (no NOPERSIST).
pub(crate) const fn legacy_shared_flags() -> u32 {
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK
        | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
        | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY
}

/// The exclusive event-callback flag used by both the diagnostic probe and
/// the professional WASAPI owner.
pub(crate) const fn exclusive_stream_flags() -> u32 {
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK
}

/// Convert an exclusive buffer size to the WASAPI 100-ns duration unit.
/// Callers validate that the negotiated sample rate is non-zero.
pub(crate) fn exclusive_frames_duration(frames: u32, rate: u32) -> i64 {
    ((u64::from(frames) * 10_000_000 + u64::from(rate) / 2) / u64::from(rate)) as i64
}

/// Probe exclusive support while preserving non-format HRESULT failures for
/// the caller's own error/reporting policy.
pub(crate) fn exclusive_format_supported(
    client: &IAudioClient,
    format: *const WAVEFORMATEX,
) -> windows::core::Result<bool> {
    let result = unsafe { client.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, format, None) };
    if result == AUDCLNT_E_UNSUPPORTED_FORMAT {
        return Ok(false);
    }
    result.ok()?;
    Ok(result == S_OK)
}

/// Initialize an exclusive event-driven client. The caller keeps the format
/// descriptor alive and maps the returned HRESULT to its own error type.
///
/// # Safety
///
/// `format` must point to a valid WAVEFORMATEX descriptor for the duration of
/// the COM call.
pub(crate) unsafe fn initialize_exclusive(
    client: &IAudioClient,
    format: *const WAVEFORMATEX,
    duration: i64,
) -> windows::core::Result<()> {
    // SAFETY: upheld by the function contract.
    unsafe {
        client.Initialize(
            AUDCLNT_SHAREMODE_EXCLUSIVE,
            exclusive_stream_flags(),
            duration,
            duration,
            format,
            None,
        )
    }
}

/// Legacy shared initialization through `IAudioClient::Initialize`.
///
/// IsFormatSupported does not account for AUTOCONVERTPCM; Initialize is
/// authoritative. The stage label and error mapping stay with the caller.
///
/// # Safety
///
/// `format` must be valid for reads of the complete base+cbSize allocation
/// for the duration of the call.
pub(crate) unsafe fn initialize_legacy_shared(
    client: &IAudioClient,
    format: *const WAVEFORMATEX,
    session_guid: Option<&GUID>,
) -> windows::core::Result<()> {
    // SAFETY: caller guarantees the descriptor (see above).
    unsafe {
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            legacy_shared_flags(),
            0,
            0,
            format,
            session_guid.map(std::ptr::from_ref),
        )
    }
}

/// Read `PKEY_Device_FriendlyName` from an endpoint.
pub(crate) fn friendly_name(device: &IMMDevice) -> windows::core::Result<String> {
    unsafe {
        let store = device.OpenPropertyStore(STGM_READ)?;
        // windows 0.62 owns this returned PROPVARIANT and clears it on Drop.
        let property = store.GetValue(&PKEY_Device_FriendlyName)?;
        let value = &property.Anonymous.Anonymous;
        if value.vt != VT_LPWSTR {
            return Err(windows::core::Error::from_hresult(E_UNEXPECTED));
        }
        Ok(value.Anonymous.pwszVal.to_string()?)
    }
}

#[cfg(test)]
mod tests {
    use super::{EXTENSION_BYTES, SUBFORMAT_FLOAT, SUBFORMAT_PCM};
    use windows::{
        Win32::{
            Foundation::{E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL},
            Media::Audio::{
                AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_E_ENGINE_PERIODICITY_LOCKED,
                AUDCLNT_E_UNSUPPORTED_FORMAT, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
                AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVEFORMATEXTENSIBLE_0,
            },
            System::Com::CoTaskMemAlloc,
        },
        core::GUID,
    };

    fn owned(format: WAVEFORMATEXTENSIBLE) -> crate::win32_raii::TaskMemory<WAVEFORMATEX> {
        let memory = crate::win32_raii::TaskMemory(
            unsafe { CoTaskMemAlloc(size_of::<WAVEFORMATEXTENSIBLE>()) }.cast::<WAVEFORMATEX>(),
        );
        assert!(!memory.0.is_null());
        // SAFETY: this test owns the complete extended allocation.
        unsafe {
            memory
                .0
                .cast::<WAVEFORMATEXTENSIBLE>()
                .write_unaligned(format)
        };
        memory
    }

    fn extensible(sub_format: GUID, cb_size: u16) -> WAVEFORMATEXTENSIBLE {
        WAVEFORMATEXTENSIBLE {
            Format: WAVEFORMATEX {
                wFormatTag: super::EXTENSIBLE_TAG,
                nChannels: 2,
                nSamplesPerSec: 48_000,
                nAvgBytesPerSec: 384_000,
                nBlockAlign: 8,
                wBitsPerSample: 32,
                cbSize: cb_size,
            },
            Samples: WAVEFORMATEXTENSIBLE_0 {
                wValidBitsPerSample: 24,
            },
            dwChannelMask: 3,
            SubFormat: sub_format,
        }
    }

    #[test]
    fn subformat_guids_match_the_ksdataformat_subtypes() {
        assert_eq!(
            SUBFORMAT_PCM,
            GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71)
        );
        assert_eq!(
            SUBFORMAT_FLOAT,
            GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71)
        );
        assert_ne!(SUBFORMAT_PCM, SUBFORMAT_FLOAT);
    }

    #[test]
    fn parse_dispatches_bare_and_extensible_tags() {
        let memory = owned(extensible(SUBFORMAT_PCM, EXTENSION_BYTES as u16));
        // SAFETY: the allocation above is complete and test-owned.
        let parsed = unsafe { super::parse_descriptor(memory.0) }.unwrap();
        assert_eq!(parsed.sub_format(), SUBFORMAT_PCM);
        assert_eq!(parsed.valid_bits(), Some(24));
        assert_eq!(parsed.channel_mask(), Some(3));
        let base = parsed.base();
        assert_eq!({ base.nSamplesPerSec }, 48_000);

        let mut bare = extensible(SUBFORMAT_PCM, 0);
        bare.Format.wFormatTag = 1;
        let memory = owned(bare);
        // SAFETY: test-owned allocation.
        let parsed = unsafe { super::parse_descriptor(memory.0) }.unwrap();
        assert_eq!(parsed.sub_format(), SUBFORMAT_PCM);
        assert_eq!(parsed.valid_bits(), None);
        assert_eq!(parsed.channel_mask(), None);
        let extended = parsed.into_extensible();
        assert_eq!({ extended.SubFormat }, SUBFORMAT_PCM);
        assert_eq!({ extended.dwChannelMask }, 0);
        assert_eq!({ unsafe { extended.Samples.wValidBitsPerSample } }, 32);

        let mut floating = extensible(SUBFORMAT_FLOAT, 0);
        floating.Format.wFormatTag = 3;
        let memory = owned(floating);
        // SAFETY: test-owned allocation.
        let parsed = unsafe { super::parse_descriptor(memory.0) }.unwrap();
        assert_eq!(parsed.sub_format(), SUBFORMAT_FLOAT);
        let extended = parsed.into_extensible();
        assert_eq!({ extended.SubFormat }, SUBFORMAT_FLOAT);
    }

    #[test]
    fn parse_rejects_unknown_tags_and_truncated_extensions() {
        for (tag, cb_size) in [
            (0u16, 0u16),
            (super::EXTENSIBLE_TAG, 0),
            (super::EXTENSIBLE_TAG, 21),
        ] {
            let mut format = extensible(SUBFORMAT_PCM, cb_size);
            format.Format.wFormatTag = tag;
            let memory = owned(format);
            // SAFETY: test-owned allocation.
            assert!(unsafe { super::parse_descriptor(memory.0) }.is_err());
        }
    }

    #[test]
    fn client3_rejection_covers_missing_and_unsupported_queries() {
        for code in [E_NOINTERFACE, E_NOTIMPL, AUDCLNT_E_UNSUPPORTED_FORMAT] {
            assert!(super::client3_rejects_format(code));
        }
        for code in [
            AUDCLNT_E_DEVICE_INVALIDATED,
            E_INVALIDARG,
            AUDCLNT_E_ENGINE_PERIODICITY_LOCKED,
        ] {
            assert!(!super::client3_rejects_format(code));
        }
    }

    #[test]
    fn legacy_flags_select_conversion_and_default_persistence() {
        assert_eq!(
            super::legacy_shared_flags(),
            AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY
        );
    }

    #[test]
    fn exclusive_helpers_keep_event_mode_and_round_frame_duration() {
        assert_eq!(
            super::exclusive_stream_flags(),
            AUDCLNT_STREAMFLAGS_EVENTCALLBACK
        );
        assert_eq!(super::exclusive_frames_duration(480, 48_000), 100_000);
        assert_eq!(super::exclusive_frames_duration(1, 44_100), 227);
    }
}
