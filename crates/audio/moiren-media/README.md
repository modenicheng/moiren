# Moiren media pipeline

Control-side media playback over the engine's media endpoints. The engine keeps
the bounded SPSC ring, its audio-thread source and the `media_source()` factory
(`moiren_engine::media`); this crate owns the pipeline that fills that ring:
container probing (`probe`), decoding (`decode`), resampling (`resample`),
channel mapping (`mix`), one-shot per-track analysis (`analyze`), and the
playback session (`session::PlaybackSession`) whose dedicated worker decodes,
resamples and feeds the ring while the public methods stay non-blocking.

```rust,ignore
let (source, feed) = moiren_engine::media::media_source(2, settings)?;
let session = moiren_media::PlaybackSession::spawn(feed, 48_000)?;
session.load("track.flac".into(), true);
```

Decode, file IO and analysis run on the worker or the caller's control thread;
nothing here ever runs on the audio thread. Extracted from the engine in audit
2026-12-21 (04-2 step 4); the engine keeps no decoder, session worker or
compatibility re-export of the moved paths.
