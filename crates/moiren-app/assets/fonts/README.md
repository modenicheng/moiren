# Embedded fonts

The unmodified Inter and Cascadia Mono fonts are embedded and registered with the application text system in one `add_fonts` call, so component geometry and the mono digit columns do not depend on what the machine has installed (Cascadia Mono ships with Windows 11 but not Windows 10). Embedding does not install or alter system fonts.

The text roles (`moiren_ui_kit::theme::TextRole`) pick the family: the UI face (Inter, with the system Microsoft YaHei as the Chinese fallback) uses weights 400 and 700 only — YaHei has no 500 or 600 step — and the mono face uses 400 and 600.

## Inter

- Upstream: [Inter](https://github.com/rsms/inter).
- Version: 3.019, git-0a5106e0b, copied from the installed Inter distribution.
- File: `Inter.ttf`, 803,384 bytes, variable weight 100–900.
- SHA256: `b9a8e5e213977665be2a56db66945a16c686da3d9861af1e7851322cf15495ea`.
- License: SIL Open Font License 1.1, included in `OFL-Inter.txt` from the [Google Fonts Inter distribution](https://github.com/google/fonts/blob/main/ofl/inter/OFL.txt).

## Cascadia Mono

- Upstream: [Cascadia Code](https://github.com/microsoft/cascadia-code) (the mono variant of the family).
- Version: 2102.025, copied from the Windows 11 system font distribution (`CascadiaMono.ttf`).
- File: `CascadiaMono.ttf`, 371,352 bytes, variable weight 200–700.
- SHA256: `0e141cb99609f6f10ad05313fd1807d5cc9e28658dcbb35ab162e52ff67dc718`.
- License: SIL Open Font License 1.1, included verbatim in `OFL-CascadiaCode.txt` from the [upstream LICENSE](https://github.com/microsoft/cascadia-code/blob/main/LICENSE). Reserved Font Name "Cascadia Code"; the file is embedded unmodified and keeps its name.

Both fonts are listed in `THIRD-PARTY-LICENSES.txt` (Part 4, non-Cargo assets), which `scripts/generate-third-party-licenses.py` regenerates from this directory.
