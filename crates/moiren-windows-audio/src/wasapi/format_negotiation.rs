//! The WASAPI format-negotiation phases: phase 1 selects the client format
//! descriptor from the request and the device mix (including the Exclusive
//! fallback matrix); phase 2 initializes the audio client for Exclusive or
//! exact-period Shared.
use super::{
    WasapiOptions, api, codec_for, device_periods, exact_shared_periods, initialize_shared_legacy,
    minimum_exclusive_frames, next_exclusive_preset, shared_support,
};
use crate::bridge::unsupported;
use crate::codec::SampleCodec;
use crate::negotiation::{
    EnginePeriods, MAX_CHANNELS, SUBFORMAT_FLOAT, SUBFORMAT_PCM, exclusive_format_supported,
    exclusive_frames_duration, initialize_exclusive,
};
use moiren_engine::{
    audio_config::SampleFormat,
    host::{BackendError, UnsupportedKind},
    node::DeviceMode,
};
use windows::Win32::Media::Audio::{
    AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, IAudioClient, IMMDevice,
    WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVEFORMATEXTENSIBLE_0,
};
use windows::Win32::System::Com::CLSCTX_ALL;

pub(super) struct SelectedFormat {
    pub(super) format: WAVEFORMATEXTENSIBLE,
    pub(super) sample_format: SampleFormat,
    pub(super) codec: SampleCodec,
    pub(super) shared_conversion: bool,
}

/// Phase 1: choose the client format descriptor from the requested options
/// and the device's mix format, including the Exclusive fallback matrix.
pub(super) fn select_format(
    options: &WasapiOptions,
    client: &IAudioClient,
    mix: WAVEFORMATEXTENSIBLE,
    mix_channels: u16,
    endpoint_name: &str,
    exclusive: bool,
) -> Result<SelectedFormat, BackendError> {
    let channels = if options.device.mode == DeviceMode::Shared {
        usize::from(mix_channels)
    } else {
        2
    };
    let mut format = if options.device.sample_format == SampleFormat::Native {
        let mut mix = mix;
        mix.Format.nSamplesPerSec = options.sample_rate;
        mix.Format.nAvgBytesPerSec = options
            .sample_rate
            .checked_mul(u32::from(mix.Format.nBlockAlign))
            .ok_or_else(|| {
                unsupported(UnsupportedKind::SampleFormat, "native format size overflow")
            })?;
        mix
    } else {
        wave_format(options.device.sample_format, options.sample_rate, channels)?
    };
    let shared_conversion =
        options.device.mode == DeviceMode::Shared && !same_format(&format, &mix);
    if shared_conversion {
        let mix_rate = mix.Format.nSamplesPerSec;
        let client_rate = format.Format.nSamplesPerSec;
        log::info!(
            target: "moiren::audio::wasapi",
            "WASAPI Shared format conversion selected: endpoint={:?} name={:?} mix_rate={} mix_format={:?} client_rate={} client_format={:?}",
            options.endpoint_id,
            endpoint_name,
            mix_rate,
            codec_for(&mix)?.0,
            client_rate,
            codec_for(&format)?.0,
        );
    }
    if exclusive && !supported(client, &format.Format)? {
        if options.device.sample_format != SampleFormat::Native {
            return Err(BackendError::ExclusiveFormatUnsupported {
                sample_rate: options.sample_rate,
            });
        }
        let mut selected = None;
        for candidate in [
            SampleFormat::Float32,
            SampleFormat::Pcm32,
            SampleFormat::Pcm24,
            SampleFormat::Pcm16,
            SampleFormat::Float64,
        ] {
            let candidate = wave_format(candidate, options.sample_rate, 2)?;
            if supported(client, &candidate.Format)? {
                selected = Some(candidate);
                break;
            }
        }
        format = selected.ok_or(BackendError::ExclusiveFormatUnsupported {
            sample_rate: options.sample_rate,
        })?;
    }
    let (sample_format, codec) = codec_for(&format)?;
    Ok(SelectedFormat {
        format,
        sample_format,
        codec,
        shared_conversion,
    })
}

/// Phase 2 (Exclusive): device-period precheck and Initialize with the
/// alignment retry. Consumes the audio client because a
/// BUFFER_SIZE_NOT_ALIGNED failure requires activating a fresh one; the
/// (possibly realigned) client is returned for service setup.
pub(super) fn negotiate_exclusive(
    options: &WasapiOptions,
    device: &IMMDevice,
    mut client: IAudioClient,
    selected: &SelectedFormat,
    endpoint_name: &str,
) -> Result<IAudioClient, BackendError> {
    let format = &selected.format;
    let sample_format = selected.sample_format;
    let rate = format.Format.nSamplesPerSec;
    let (default_period, minimum_period) = device_periods(&client)?;
    let duration = options
        .device
        .period_frames
        .map_or(default_period, |frames| {
            exclusive_frames_duration(frames as u32, rate)
        });
    if let Some(requested_frames) = options.device.period_frames
        && let Some(minimum_frames) = minimum_exclusive_frames(minimum_period, rate)
        && u64::try_from(requested_frames)
            .is_ok_and(|requested| requested < u64::from(minimum_frames))
    {
        let next_preset = next_exclusive_preset(minimum_frames);
        log::warn!(
            target: "moiren::audio::wasapi",
            "WASAPI exclusive period rejected before Initialize: endpoint={:?} name={:?} rate={} requested_frames={} minimum_frames={} next_preset={:?}",
            options.endpoint_id,
            endpoint_name,
            rate,
            requested_frames,
            minimum_frames,
            next_preset,
        );
        return Err(BackendError::ExclusiveBufferBelowMinimum {
            requested_frames,
            minimum_frames,
            sample_rate: rate,
            next_preset,
        });
    }
    let selected_channels = format.Format.nChannels;
    let selected_bits = format.Format.wBitsPerSample;
    log::debug!(
        target: "moiren::audio::wasapi",
        "WASAPI initialize request: endpoint={:?} name={:?} direction={} requested_rate={} selected_format={:?} channels={} bits={} period_frames={:?} duration_100ns={} device_default_period_100ns={} device_minimum_period_100ns={}",
        options.endpoint_id,
        endpoint_name,
        if options.input { "input" } else { "output" },
        rate,
        sample_format,
        selected_channels,
        selected_bits,
        options.device.period_frames,
        duration,
        default_period,
        minimum_period,
    );
    // SAFETY: `format.Format` remains part of `selected` for this call.
    let initialized = unsafe { initialize_exclusive(&client, &format.Format, duration) };
    if initialized
        .as_ref()
        .is_err_and(|e| e.code() == AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED)
    {
        let aligned = api("GetBufferSize(alignment)", unsafe {
            client.GetBufferSize()
        })?;
        if options
            .device
            .period_frames
            .is_some_and(|requested| requested != aligned as usize)
        {
            return Err(unsupported(
                UnsupportedKind::BufferShape,
                format!("requested Exclusive buffer requires {aligned} aligned frames"),
            ));
        }
        // Failed initialization requires a fresh audio client.
        drop(client);
        client = api("Activate(aligned client)", unsafe {
            device.Activate(CLSCTX_ALL, None)
        })?;
        api(
            "Initialize(Exclusive aligned)",
            // The shared negotiation helper owns the raw COM call; this map
            // keeps the professional BackendError stage and policy.
            unsafe {
                initialize_exclusive(
                    &client,
                    &format.Format,
                    exclusive_frames_duration(aligned, rate),
                )
            },
        )?;
    } else {
        api("Initialize(Exclusive)", initialized)?;
    }
    Ok(client)
}

/// Phase 2 (Shared, explicit period): exact Client3 initialization, or legacy
/// compatibility when the requested format cannot use Client3.
pub(super) fn negotiate_shared_exact(
    options: &WasapiOptions,
    client: &IAudioClient,
    selected: &SelectedFormat,
    endpoint_name: &str,
    period_frames: usize,
) -> Result<(), BackendError> {
    let format = &selected.format;
    let sample_format = selected.sample_format;
    let rate = format.Format.nSamplesPerSec;
    let period = period_frames as u32;
    let Some((client3, periods)) = exact_shared_periods(client, selected)? else {
        log::warn!(
            target: "moiren::audio::wasapi",
            "WASAPI Shared exact period unavailable; using compatibility initialization: endpoint={:?} requested_rate={} requested_format={:?} requested_frames={}",
            options.endpoint_id,
            rate,
            sample_format,
            period,
        );
        return initialize_shared_legacy(
            client,
            &format.Format,
            "Initialize(Shared compatibility)",
        );
    };
    let EnginePeriods {
        default_frames: default,
        fundamental_frames: fundamental,
        min_frames: minimum,
        max_frames: maximum,
    } = periods;
    log::info!(
        target: "moiren::audio::wasapi",
        "WASAPI shared period capabilities: endpoint={:?} name={:?} direction={} rate={} default_frames={} fundamental_frames={} minimum_frames={} maximum_frames={} requested_frames={}",
        options.endpoint_id,
        endpoint_name,
        if options.input { "input" } else { "output" },
        rate,
        default,
        fundamental,
        minimum,
        maximum,
        period,
    );
    if !shared_support(periods)?.supports(period) {
        return Err(unsupported(
            UnsupportedKind::BufferShape,
            format!(
                "requested Shared period {period} is outside {minimum}..={maximum} or not a multiple of {fundamental}"
            ),
        ));
    }
    // An explicit Client3 period is exact: PERIODICITY_LOCKED surfaces
    // instead of retrying with the engine's current period.
    // SAFETY: the live selected format owns the full descriptor.
    api("InitializeSharedAudioStream", unsafe {
        client3.InitializeSharedAudioStream(
            AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
            period,
            &format.Format,
            None,
        )
    })
}

fn same_format(left: &WAVEFORMATEXTENSIBLE, right: &WAVEFORMATEXTENSIBLE) -> bool {
    let left_base = left.Format;
    let right_base = right.Format;
    let left_valid = unsafe { left.Samples.wValidBitsPerSample };
    let right_valid = unsafe { right.Samples.wValidBitsPerSample };
    let left_mask = left.dwChannelMask;
    let right_mask = right.dwChannelMask;
    let left_sub_format = left.SubFormat;
    let right_sub_format = right.SubFormat;
    left_base.wFormatTag == right_base.wFormatTag
        && left_base.nChannels == right_base.nChannels
        && left_base.nSamplesPerSec == right_base.nSamplesPerSec
        && left_base.nAvgBytesPerSec == right_base.nAvgBytesPerSec
        && left_base.nBlockAlign == right_base.nBlockAlign
        && left_base.wBitsPerSample == right_base.wBitsPerSample
        && left_base.cbSize == right_base.cbSize
        && left_valid == right_valid
        && left_mask == right_mask
        && left_sub_format == right_sub_format
}

fn supported(client: &IAudioClient, format: &WAVEFORMATEX) -> Result<bool, BackendError> {
    // Preserve the professional error mapping around the shared raw query.
    let result = exclusive_format_supported(client, std::ptr::from_ref(format));
    match result {
        Ok(supported) => Ok(supported),
        Err(error) => api("IsFormatSupported(Exclusive)", Err(error)),
    }
}
fn wave_format(
    format: SampleFormat,
    rate: u32,
    channels: usize,
) -> Result<WAVEFORMATEXTENSIBLE, BackendError> {
    let bits = match format {
        SampleFormat::Pcm16 => 16,
        SampleFormat::Pcm24 => 24,
        SampleFormat::Pcm32 | SampleFormat::Float32 => 32,
        SampleFormat::Float64 => 64,
        SampleFormat::Native => {
            return Err(unsupported(
                UnsupportedKind::InvalidRequest,
                "Native format needs a device descriptor",
            ));
        }
    };
    if !(1..=MAX_CHANNELS).contains(&channels) {
        return Err(unsupported(
            UnsupportedKind::InvalidRequest,
            "unsupported native channel layout",
        ));
    }
    let float = matches!(format, SampleFormat::Float32 | SampleFormat::Float64);
    let align = channels as u16 * (bits / 8);
    Ok(WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: 0xfffe,
            nChannels: channels as u16,
            nSamplesPerSec: rate,
            nAvgBytesPerSec: rate * u32::from(align),
            nBlockAlign: align,
            wBitsPerSample: bits,
            cbSize: (size_of::<WAVEFORMATEXTENSIBLE>() - size_of::<WAVEFORMATEX>()) as u16,
        },
        Samples: WAVEFORMATEXTENSIBLE_0 {
            wValidBitsPerSample: bits,
        },
        dwChannelMask: if channels == 1 {
            4
        } else if channels == 2 {
            3
        } else {
            0
        },
        SubFormat: if float {
            SUBFORMAT_FLOAT
        } else {
            SUBFORMAT_PCM
        },
    })
}
