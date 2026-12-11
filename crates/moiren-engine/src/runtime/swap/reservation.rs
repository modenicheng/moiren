use super::*;
use crate::{
    buffer::ProcessIo,
    control::ProcessParameters,
    processor::{ProcessContext, builtin::MAX_CHANNELS},
};

struct ReservedProcessor {
    schema: ProcessorSchema,
}

impl<S: ProcessingSample> RtProcessor<S> for ReservedProcessor {
    fn state_type_id(&self) -> TypeId {
        self.schema.state_type
    }
    fn state_layout(&self) -> Box<[u8]> {
        self.schema.state_layout.clone()
    }
    fn role(&self) -> ProcessorRole {
        self.schema.role
    }
    fn latency_frames(&self) -> u32 {
        self.schema.latency
    }
    /// The reservation carries the basis kernel's schema verbatim, and the
    /// slot it reserves renders that same live kernel after the swap, so the
    /// opt-in transfers with it and both reuse gates see the same flag.
    fn supports_dynamic_sidechain_io(&self) -> bool {
        self.schema.dynamic_sidechain
    }
    fn validate_io(&self, io: &PreparedIo) -> Result<(), ProcessorError> {
        let candidate = IoSchema::from_io(io);
        let matches = if self.schema.dynamic_sidechain {
            // The reserved kernel opted into dynamic sidechain IO: only its
            // main port layout gates the candidate's prepared IO, and the
            // relaxation covers the presence and position of sidechain ports
            // — never their width. After the swap the live kernel's
            // validate_io does not see the candidate IO again, and the
            // staging layer slices by the wired width, so the reservation
            // must hold the live kernel's channel budget on its behalf.
            IoSchema::main_io_eq(self.schema.io.as_ref(), Some(&candidate))
                && candidate
                    .inputs
                    .iter()
                    .all(|&(port, channels)| port == 0 || (1..=MAX_CHANNELS).contains(&channels))
        } else {
            self.schema.io.as_ref() == Some(&candidate)
        };
        if matches {
            Ok(())
        } else {
            Err(ProcessorError::InvalidIo)
        }
    }
    fn signal_bindings(&self) -> &[moiren_signal::ErasedBinding] {
        &self.schema.signals
    }
    fn process(
        &mut self,
        _: &ProcessContext,
        _: ProcessIo<'_, S>,
        _: ProcessParameters<'_>,
        _: ProcessSignals<'_>,
    ) {
        unreachable!("unbound reservations cannot render")
    }
}

impl PlanSnapshot {
    /// Prepared sink identities, without inspecting or borrowing live IO.
    pub fn sink_processors(&self) -> impl Iterator<Item = ProcessorId> + '_ {
        self.0
            .processors
            .iter()
            .filter(|schema| schema.role == ProcessorRole::Sink)
            .map(|schema| schema.id)
    }

    pub(crate) fn processor_role(&self, processor: ProcessorId) -> Option<ProcessorRole> {
        self.0
            .processors
            .iter()
            .find(|schema| schema.id == processor)
            .map(|schema| schema.role)
    }

    /// The reservation owns only immutable metadata. The matching live
    /// processor transfers from the exact basis at the block boundary.
    pub(crate) fn reserve_processor<S: ProcessingSample>(
        &self,
        previous: ProcessorId,
        next: ProcessorId,
    ) -> Result<(ProcessorInstance<S>, Vec<ParamSpec>), PlanSwapError> {
        let schema = self
            .0
            .processors
            .iter()
            .find(|schema| schema.id == previous)
            .ok_or(PlanSwapError::MissingProcessor)?;
        let mut parameters: Vec<_> = self
            .0
            .parameters
            .iter()
            .copied()
            .filter(|parameter| parameter.key.processor == previous)
            .collect();
        for parameter in &mut parameters {
            parameter.key.processor = next;
        }
        Ok((
            ProcessorInstance {
                id: next,
                state_type: schema.state_type,
                processor: Box::new(ReservedProcessor {
                    schema: schema.clone(),
                }),
                reservation: Some((self.clone(), previous)),
            },
            parameters,
        ))
    }
}

#[cfg(test)]
mod io_tests {
    use super::*;
    use crate::buffer::{BufferArena, BufferSlotLayout, PortAccess};
    use std::any::TypeId;

    fn reserved(io: IoSchema, dynamic: bool) -> ReservedProcessor {
        ReservedProcessor {
            schema: ProcessorSchema {
                id: ProcessorId(1),
                state_type: TypeId::of::<u64>(),
                state_layout: Box::new([]),
                role: ProcessorRole::Transform,
                latency: 0,
                io: Some(io),
                dynamic_sidechain: dynamic,
                signals: Box::new([]),
            },
        }
    }

    /// Separate IO: input port 0 and output port 0 at `main` width, plus an
    /// auxiliary input port 1 when `side` is set. The byte budget covers the
    /// over-budget sidechain probes (257 channels at 8 frames of f64).
    fn prepared_io(main: usize, side: Option<usize>) -> PreparedIo {
        let slot = |channels| BufferSlotLayout {
            channels,
            capacity_frames: 8,
        };
        let mut layouts = vec![slot(main), slot(main)];
        if let Some(side) = side {
            layouts.push(slot(side));
        }
        let arena = BufferArena::<f64>::new(&layouts, 65536).unwrap();
        let mut access = vec![
            PortAccess::Read {
                port: 0,
                slot: arena.slot(0).unwrap(),
            },
            PortAccess::Write {
                port: 0,
                slot: arena.slot(1).unwrap(),
            },
        ];
        if layouts.len() > 2 {
            access.push(PortAccess::Read {
                port: 1,
                slot: arena.slot(2).unwrap(),
            });
        }
        arena.prepare_io(&access).unwrap()
    }

    /// In-place IO at `channels` width over one linked slot.
    fn in_place_io(channels: usize) -> PreparedIo {
        let arena = BufferArena::<f64>::new(
            &[BufferSlotLayout {
                channels,
                capacity_frames: 8,
            }],
            4096,
        )
        .unwrap();
        arena
            .prepare_io(&[PortAccess::InPlace {
                input: 0,
                output: 0,
                slot: arena.slot(0).unwrap(),
            }])
            .unwrap()
    }

    fn sidechain_schema(main: u16, side: u16) -> IoSchema {
        IoSchema {
            mode: IoMode::Separate,
            inputs: vec![(0, main as usize), (1, side as usize)].into_boxed_slice(),
            outputs: vec![(0, main as usize)].into_boxed_slice(),
        }
    }

    #[test]
    fn dynamic_reservation_relaxes_only_auxiliary_inputs() {
        let reserved = reserved(sidechain_schema(1, 2), true);
        // Same shape, wider sidechain, unplugged sidechain.
        RtProcessor::<f64>::validate_io(&reserved, &prepared_io(1, Some(2))).unwrap();
        RtProcessor::<f64>::validate_io(&reserved, &prepared_io(1, Some(4))).unwrap();
        RtProcessor::<f64>::validate_io(&reserved, &prepared_io(1, None)).unwrap();
        // Main input width, transport mode, and output width stay strict.
        assert_eq!(
            RtProcessor::<f64>::validate_io(&reserved, &prepared_io(2, Some(2))),
            Err(ProcessorError::InvalidIo)
        );
        assert_eq!(
            RtProcessor::<f64>::validate_io(&reserved, &in_place_io(1)),
            Err(ProcessorError::InvalidIo)
        );
    }

    /// The relaxation widens where auxiliary ports may appear, not how wide
    /// they may be: the live kernel's `validate_io` bound (and the staging
    /// gather's `MAX_CHANNELS` length) must hold on the reuse path too, where
    /// the reservation is the only gate that sees the candidate IO.
    #[test]
    fn dynamic_reservation_still_bounds_auxiliary_port_widths() {
        let dynamic_reserved = reserved(sidechain_schema(1, 2), true);
        RtProcessor::<f64>::validate_io(&dynamic_reserved, &prepared_io(1, Some(1))).unwrap();
        RtProcessor::<f64>::validate_io(&dynamic_reserved, &prepared_io(1, Some(MAX_CHANNELS)))
            .unwrap();
        assert_eq!(
            RtProcessor::<f64>::validate_io(
                &dynamic_reserved,
                &prepared_io(1, Some(MAX_CHANNELS + 1))
            ),
            Err(ProcessorError::InvalidIo)
        );
        // Static reservations never relaxed anything: the exact match passes
        // and every other shape, including in-budget feeds, stays refused.
        let static_reserved = reserved(sidechain_schema(1, 2), false);
        RtProcessor::<f64>::validate_io(&static_reserved, &prepared_io(1, Some(2))).unwrap();
        assert_eq!(
            RtProcessor::<f64>::validate_io(&static_reserved, &prepared_io(1, Some(MAX_CHANNELS))),
            Err(ProcessorError::InvalidIo)
        );
    }

    #[test]
    fn static_reservation_keeps_the_exact_schema_match() {
        let reserved = reserved(sidechain_schema(1, 2), false);
        RtProcessor::<f64>::validate_io(&reserved, &prepared_io(1, Some(2))).unwrap();
        assert_eq!(
            RtProcessor::<f64>::validate_io(&reserved, &prepared_io(1, Some(4))),
            Err(ProcessorError::InvalidIo)
        );
        assert_eq!(
            RtProcessor::<f64>::validate_io(&reserved, &prepared_io(1, None)),
            Err(ProcessorError::InvalidIo)
        );
        assert_eq!(
            RtProcessor::<f64>::validate_io(&reserved, &prepared_io(2, Some(2))),
            Err(ProcessorError::InvalidIo)
        );
    }

    /// The candidate snapshot captures its flag from the stand-in, so the
    /// override must echo the basis kernel's opt-in for both reuse gates to
    /// agree on the reserved path.
    #[test]
    fn reservation_reports_the_basis_kernel_dynamic_sidechain_flag() {
        assert!(RtProcessor::<f64>::supports_dynamic_sidechain_io(
            &reserved(sidechain_schema(1, 2), true)
        ));
        assert!(!RtProcessor::<f64>::supports_dynamic_sidechain_io(
            &reserved(sidechain_schema(1, 2), false)
        ));
    }
}
