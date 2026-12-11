Functional icons are sourced from Tabler Icons (MIT), primarily via Iconify, plus a few files taken directly from the tabler-icons repository.
See LICENSE.tabler.txt for the complete collection license. manifest.json is the provenance ledger for every embedded SVG in this directory, and tests/icons_ledger.rs guards it against drift:

- every svg on disk has exactly one manifest entry;
- each sha256 is computed over the on-disk file bytes after CRLF→LF normalization, so it holds on any checkout regardless of core.autocrlf; an entry without a sha256 carries a note explaining why (today only hand-drawn glyphs, which have no upstream source);
- a per-icon collection_version is recorded when the import evidence pins it (the release tag in a tabler-icons repository url, or a recorded download session); Tabler entries without one carry a note and inherit the top-level collection_version by fallback;
- url records the import-time source; repository files carry a leading metadata comment that is stripped from the embedded asset, and some pre-ledger imports re-serialized content before hashing — the sha256 is always the on-disk record, and a note flags entries known to differ from their source serialization.

Assets are embedded SVGs for offline use; there is no runtime network dependency. Brand assets have separate user-provided Figma provenance in assets/logos/README.md.
