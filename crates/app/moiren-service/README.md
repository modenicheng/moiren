# moiren-service

The application control service. Submit an `AppRequest` through the runtime's
`AppHandle` and read published `AppSnapshot` values. Native device startup is
Windows-only; the control loop and fake-backend contracts run without a window
or audio hardware on either CI platform.

See the [crate guide](../../../docs/development/crates/moiren-service.md) for
ownership, test support and platform boundaries.
