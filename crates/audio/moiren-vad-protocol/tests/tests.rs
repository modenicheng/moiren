//! Single integration-test entry point: one binary declares one module per
//! former top-level test file, so CI compiles the suite once.

mod common;
mod vad_pcm_bridge;

#[test]
fn incomplete_stereo_input_does_not_partially_encode_a_packet() {
    use moiren_vad_protocol::vad::{Channels, PcmFormatError, SampleFormat, encode_interleaved};

    let mut output = [0x55; 4];
    let result = encode_interleaved(
        &[0.5, -0.5, 1.0],
        &mut output,
        SampleFormat::Pcm16,
        Channels::Stereo,
    );
    assert_eq!(
        result,
        Err(PcmFormatError::InputLength {
            expected: 2,
            actual: 3
        })
    );
    assert_eq!(output, [0x55; 4]);
}
