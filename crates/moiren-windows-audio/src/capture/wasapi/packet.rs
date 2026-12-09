//! A packet stays borrowed only until its complete owner-thread ReleaseBuffer.
use super::api;
use crate::{
    capture::CaptureError,
    capture_packet::borrow_capture_packet,
    clock_bridge::{CaptureIngress, CapturePacket},
    stats::SILENT,
    win32_raii::{LeaseFallback, PacketLease},
};
use windows::Win32::Media::Audio::IAudioCaptureClient;

#[derive(Default)]
pub(super) struct CaptureTransfer {
    pub native_frames: u32,
    pub accepted_frames: usize,
    #[cfg(debug_assertions)]
    pub flags: u32,
    #[cfg(debug_assertions)]
    pub qpc_100ns: u64,
}

pub(super) fn transfer_packet(
    client: &IAudioCaptureClient,
    capacity: u32,
    ingress: &mut CaptureIngress,
) -> Result<CaptureTransfer, CaptureError> {
    let frame_bytes = ingress
        .input_channels()
        .checked_mul(4)
        .ok_or(CaptureError::InvalidPacket)?;
    let Some((packet, accepted_frames)) =
        with_capture_packet(client, capacity, frame_bytes, |bytes, packet| {
            ingress
                .push_packet(bytes, packet)
                .map_err(CaptureError::from)
        })?
    else {
        return Ok(CaptureTransfer::default());
    };
    Ok(CaptureTransfer {
        native_frames: packet.frames as u32,
        accepted_frames,
        #[cfg(debug_assertions)]
        flags: packet.flags,
        #[cfg(debug_assertions)]
        qpc_100ns: packet.qpc_100ns,
    })
}

/// Borrows one validated native packet only for the owner-thread callback.
/// The caller owns the capture client and must finish consuming the data before
/// the callback returns. Even an error releases the full native packet.
pub(crate) fn with_capture_packet<T>(
    client: &IAudioCaptureClient,
    capacity: u32,
    frame_bytes: usize,
    consume: impl FnOnce(&[u8], CapturePacket) -> Result<T, CaptureError>,
) -> Result<Option<(CapturePacket, T)>, CaptureError> {
    let (mut data, mut frames, mut flags, mut position, mut qpc) =
        (std::ptr::null_mut(), 0, 0, 0, 0);
    api("GetBuffer(capture)", unsafe {
        client.GetBuffer(
            &mut data,
            &mut frames,
            &mut flags,
            Some(&mut position),
            Some(&mut qpc),
        )
    })?;
    // AUDCLNT_S_BUFFER_EMPTY has no lease; outputs other than frames are undefined.
    if frames == 0 {
        return Ok(None);
    }
    let lease = PacketLease::new(client, frames, LeaseFallback::CapturePacket);
    // SAFETY: data is borrowed from this live GetBuffer lease until the
    // ReleaseBuffer call below.
    let bytes =
        unsafe { borrow_capture_packet(data, frames, capacity, flags & SILENT != 0, frame_bytes) }
            .map_err(|_| CaptureError::InvalidPacket)?;
    let packet = CapturePacket {
        frames: frames as usize,
        flags,
        device_position_frames: position,
        qpc_100ns: qpc,
    };
    let result = consume(bytes, packet)?;
    api("ReleaseBuffer(capture)", lease.release())?;
    Ok(Some((packet, result)))
}
