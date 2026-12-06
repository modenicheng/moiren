use crate::{
    buffer::{IoMode, PreparedIo, ProcessIo},
    control::ProcessParameters,
    processor::{ProcessContext, ProcessorError, RtProcessor},
    sample::ProcessingSample,
    signal::ProcessSignals,
};

/// Copy channel N of one planar input to the independently routed mono port N.
pub(crate) struct ChannelSplitter {
    channels: usize,
}

impl ChannelSplitter {
    pub(crate) fn new(channels: usize) -> Option<Self> {
        (1..=super::MAX_CHANNELS)
            .contains(&channels)
            .then_some(Self { channels })
    }
}

impl<S: ProcessingSample> RtProcessor<S> for ChannelSplitter {
    fn validate_io(&self, io: &PreparedIo) -> Result<(), ProcessorError> {
        if io.mode() != IoMode::Separate
            || io.input_count() != 1
            || io.input_channels(0) != Some(self.channels)
            || io.output_count() != self.channels
            || (0..self.channels).any(|index| io.output_channels(index as u16) != Some(1))
        {
            return Err(ProcessorError::InvalidIo);
        }
        Ok(())
    }

    fn process(
        &mut self,
        _: &ProcessContext,
        io: ProcessIo<'_, S>,
        _: ProcessParameters<'_>,
        _: ProcessSignals<'_>,
    ) {
        let ProcessIo::Separate {
            inputs,
            mut outputs,
        } = io
        else {
            unreachable!("splitter requires separate IO")
        };
        let input = inputs.get(0).expect("validated splitter input");
        for (port, mut output) in outputs.iter_mut() {
            output
                .channel_mut(0)
                .copy_from_slice(input.channel(port as usize));
        }
    }
}
