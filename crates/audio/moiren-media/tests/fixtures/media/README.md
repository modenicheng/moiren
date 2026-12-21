# Media decode fixtures

Tiny synthetic audio files for the media playlist's probe and decode tests.
Every file is a pure sine tone rendered by FFmpeg's `sine` lavfi source, so
the set carries no third-party content: only the container/encoder output of a
mathematical signal. They exist so the default `cargo test -p moiren-media`
covers all five playlist formats offline and without building an encoder; the
service and app tests read the same files through relative paths.

| File | Signal | Container / codec | Bytes | SHA-256 |
|---|---|---|---|---|
| `tone-440-8k-2s.wav` | 440 Hz, 8 kHz, mono, 2.0 s, peak 0.0625 | RIFF / PCM s16le | 32078 | `85021f20181ca565fe8b89ba11d7bedd3d0e448df8c386fb3ba5979e19b01465` |
| `tone-440-8k-2s.flac` | same | FLAC | 15916 | `8622cb7c0dabb03984167d1ae43e842eae8846c311e89fd87f5cecb85a67b8e3` |
| `tone-440-8k-2s.mp3` | same | MP3, 64 kbps CBR, Xing header | 17900 | `6986849c8187a823b518a5771d51a581be7faf12b65abee5b0dc4f9535a5af54` |
| `tone-440-8k-2s.ogg` | same | Ogg / Vorbis q2 | 3922 | `1d1493bf4cd76dac1e75cea6b8a7b12d82e96613ddc9b9dc38665482bffa72f7` |
| `tone-440-8k-2s.m4a` | same | MP4 / AAC-LC 64 kbps | 8261 | `34b32eaa04d11dee0d2f8b54e02049a73b3f965336d3580a5bbe775722659ab4` |
| `truncated-440-8k.mp3` | first 40% of the MP3 above | MP3 | 7160 | `e342728335c79ea7c2666dc2c1aea3f7817526bf02f212fbcb45ce6688946820` |

`truncated-440-8k.mp3` exercises the corrupt/truncated path: its Xing header
still advertises the full length while the stream ends early.

The peak is 0.0625 (s16 peak 2048): the lavfi `sine` source's own default
level times the `volume=0.5` filter below, not 0.5. Decoded output keeps 440 Hz
at that amplitude in all five formats; wav/flac/mp3/ogg run exactly 16 000
frames, while the m4a container advertises 17 024 (one 1024-frame AAC priming
frame the reader cannot trim) and decodes to 17 408.

## Regenerating

Built with FFmpeg 8.0.1 (`ffmpeg -version`). Run from the repository root:

```sh
FF=ffmpeg
OUT=crates/audio/moiren-media/tests/fixtures/media
tone() { "$FF" -hide_banner -loglevel error -y -f lavfi \
  -i "sine=frequency=440:sample_rate=8000:duration=2" -af volume=0.5 \
  -ac 1 -ar 8000 "$@"; }
tone -c:a pcm_s16le            $OUT/tone-440-8k-2s.wav
tone -c:a flac                 $OUT/tone-440-8k-2s.flac
tone -c:a libmp3lame -b:a 64k  $OUT/tone-440-8k-2s.mp3
tone -c:a libvorbis   -q:a 2   $OUT/tone-440-8k-2s.ogg
tone -c:a aac         -b:a 64k $OUT/tone-440-8k-2s.m4a
head -c 7160 $OUT/tone-440-8k-2s.mp3 > $OUT/truncated-440-8k.mp3
```

A different FFmpeg build can produce different bytes for the lossy formats;
if a regeneration changes a checksum, update this table and re-run the decode
tests rather than loosening their tolerances.
