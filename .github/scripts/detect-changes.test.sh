#!/usr/bin/env bash
# Self-test for detect-changes.sh: feed synthetic file lists and assert the
# selected CI surfaces. Run: bash .github/scripts/detect-changes.test.sh
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
detect="$here/detect-changes.sh"

passed=0
failed=0

# surfaces <newline-separated-paths> -> key=value lines on stdout
surfaces() {
  local list_file out_file
  list_file=$(mktemp)
  out_file=$(mktemp)
  printf '%s\n' "$1" > "$list_file"
  bash "$detect" --files "$list_file" --output "$out_file" 2>/dev/null
  cat "$out_file"
  rm -f "$list_file" "$out_file"
}

surfaces_all() {
  local out_file
  out_file=$(mktemp)
  bash "$detect" --all --output "$out_file" 2>/dev/null
  cat "$out_file"
  rm -f "$out_file"
}

# value <key=value-lines> <key>
value() { printf '%s\n' "$1" | sed -n "s/^$2=//p"; }

# assert <case> <key> <expected> <actual>
assert() {
  if [ "$3" = "$4" ]; then
    passed=$((passed + 1))
  else
    failed=$((failed + 1))
    printf 'FAIL %s %s: expected [%s] got [%s]\n' "$1" "$2" "$3" "$4" >&2
  fi
}

ALL_PKGS='moiren-core moiren-i18n moiren-signal moiren-plugins moiren-threads moiren-engine moiren-recorder moiren-media moiren-app-model moiren-audio-clock moiren-project moiren-vad-protocol moiren-plugin-host moiren-windows-sessions moiren-windows-audio moiren-service moiren-ui-kit moiren-app'
ALL_LINUX_PKGS='moiren-core moiren-i18n moiren-signal moiren-plugins moiren-threads moiren-engine moiren-recorder moiren-media moiren-app-model moiren-audio-clock moiren-project moiren-vad-protocol moiren-plugin-host moiren-windows-sessions moiren-windows-audio moiren-service'
ALL_MIRI='moiren-signal moiren-engine moiren-vad-protocol'

# App-only change: Windows app surface only; Linux test/clippy, Miri, driver, rt-check all skip.
out=$(surfaces 'crates/moiren-app/src/ui/window/graph/tests.rs')
assert app-only pkgs 'moiren-app' "$(value "$out" pkgs)"
assert app-only linux_pkgs '' "$(value "$out" linux_pkgs)"
assert app-only lint_pkgs 'moiren-app' "$(value "$out" lint_pkgs)"
assert app-only linux_lint_pkgs '' "$(value "$out" linux_lint_pkgs)"
assert app-only miri_pkgs '' "$(value "$out" miri_pkgs)"
assert app-only miri_matrix '[]' "$(value "$out" miri_matrix)"
assert app-only rtcheck false "$(value "$out" rtcheck)"
assert app-only vad false "$(value "$out" vad)"
assert app-only app true "$(value "$out" app)"
assert app-only windows_pkgs 'moiren-app' "$(value "$out" windows_pkgs)"
assert app-only any true "$(value "$out" any)"
assert app-only linux_any false "$(value "$out" linux_any)"

# Engine change: dependents re-test (the audio crates depend on engine
# directly); Linux skips moiren-app; Miri covers engine and the vad contract.
out=$(surfaces 'crates/moiren-engine/src/lib.rs')
assert engine pkgs 'moiren-engine moiren-recorder moiren-media moiren-app-model moiren-audio-clock moiren-project moiren-vad-protocol moiren-plugin-host moiren-windows-sessions moiren-windows-audio moiren-service moiren-app' "$(value "$out" pkgs)"
assert engine linux_pkgs 'moiren-engine moiren-recorder moiren-media moiren-app-model moiren-audio-clock moiren-project moiren-vad-protocol moiren-plugin-host moiren-windows-sessions moiren-windows-audio moiren-service' "$(value "$out" linux_pkgs)"
assert engine lint_pkgs 'moiren-engine' "$(value "$out" lint_pkgs)"
assert engine linux_lint_pkgs 'moiren-engine' "$(value "$out" linux_lint_pkgs)"
assert engine miri_pkgs 'moiren-engine moiren-vad-protocol' "$(value "$out" miri_pkgs)"
engine_matrix=$(value "$out" miri_matrix)
assert engine engine-unsafe-stacked true "$(case "$engine_matrix" in *'{"package":"moiren-engine","suite":"unsafe-contracts","model":"stacked","targets":"--test tests","filter":"binary(=tests) & (test(buffer::) | test(runtime::allocation::) | test(runtime::plugin_reuse::) | test(runtime::plugin_sidechain::) | test(runtime::sidechain_alloc::))","partition":""}'* ) echo true ;; *) echo false ;; esac)"
assert engine engine-unsafe-tree true "$(case "$engine_matrix" in *'{"package":"moiren-engine","suite":"unsafe-contracts","model":"tree","targets":"--test tests","filter":"binary(=tests) & (test(buffer::) | test(runtime::allocation::) | test(runtime::plugin_reuse::) | test(runtime::plugin_sidechain::) | test(runtime::sidechain_alloc::))","partition":""}'* ) echo true ;; *) echo false ;; esac)"
assert engine vad-pcm-stacked true "$(case "$engine_matrix" in *'{"package":"moiren-vad-protocol","suite":"vad-pcm","model":"stacked","targets":"--lib --test tests","filter":"(kind(lib) & test(vad::pcm)) | (binary(=tests) & test(vad_pcm_bridge::))","partition":""}'* ) echo true ;; *) echo false ;; esac)"
assert engine vad-pcm-tree true "$(case "$engine_matrix" in *'{"package":"moiren-vad-protocol","suite":"vad-pcm","model":"tree","targets":"--lib --test tests","filter":"(kind(lib) & test(vad::pcm)) | (binary(=tests) & test(vad_pcm_bridge::))","partition":""}'* ) echo true ;; *) echo false ;; esac)"
assert engine rtcheck true "$(value "$out" rtcheck)"
assert engine vad false "$(value "$out" vad)"
assert engine app true "$(value "$out" app)"
assert engine windows_pkgs 'moiren-app' "$(value "$out" windows_pkgs)"
assert engine linux_any true "$(value "$out" linux_any)"

# Core and signal fan out to their dependents. moiren-signal does not depend
# on moiren-core, so a core change never pulls the signal crate in.
# moiren-core itself forbids unsafe_code, so Miri covers only its unsafe dependents.
out=$(surfaces 'crates/moiren-core/src/graph.rs')
assert core pkgs 'moiren-core moiren-engine moiren-recorder moiren-media moiren-app-model moiren-audio-clock moiren-project moiren-vad-protocol moiren-plugin-host moiren-windows-sessions moiren-windows-audio moiren-service moiren-app' "$(value "$out" pkgs)"
assert core linux_pkgs 'moiren-core moiren-engine moiren-recorder moiren-media moiren-app-model moiren-audio-clock moiren-project moiren-vad-protocol moiren-plugin-host moiren-windows-sessions moiren-windows-audio moiren-service' "$(value "$out" linux_pkgs)"
assert core lint_pkgs 'moiren-core' "$(value "$out" lint_pkgs)"
assert core miri_pkgs 'moiren-engine moiren-vad-protocol' "$(value "$out" miri_pkgs)"
out=$(surfaces 'crates/moiren-signal/src/transport/stream.rs')
assert signal pkgs 'moiren-signal moiren-engine moiren-recorder moiren-media moiren-app-model moiren-audio-clock moiren-project moiren-vad-protocol moiren-plugin-host moiren-windows-sessions moiren-windows-audio moiren-service moiren-app' "$(value "$out" pkgs)"
assert signal linux_pkgs 'moiren-signal moiren-engine moiren-recorder moiren-media moiren-app-model moiren-audio-clock moiren-project moiren-vad-protocol moiren-plugin-host moiren-windows-sessions moiren-windows-audio moiren-service' "$(value "$out" linux_pkgs)"
assert signal lint_pkgs 'moiren-signal' "$(value "$out" lint_pkgs)"
assert signal miri_pkgs 'moiren-signal moiren-engine moiren-vad-protocol' "$(value "$out" miri_pkgs)"
signal_matrix=$(value "$out" miri_matrix)
assert signal signal-stacked-1 true "$(case "$signal_matrix" in *'{"package":"moiren-signal","suite":"shard-1","model":"stacked","targets":"","filter":"","partition":"hash:1/2"}'* ) echo true ;; *) echo false ;; esac)"
assert signal signal-stacked-2 true "$(case "$signal_matrix" in *'{"package":"moiren-signal","suite":"shard-2","model":"stacked","targets":"","filter":"","partition":"hash:2/2"}'* ) echo true ;; *) echo false ;; esac)"
assert signal signal-tree-1 true "$(case "$signal_matrix" in *'{"package":"moiren-signal","suite":"shard-1","model":"tree","targets":"","filter":"","partition":"hash:1/2"}'* ) echo true ;; *) echo false ;; esac)"
assert signal signal-tree-2 true "$(case "$signal_matrix" in *'{"package":"moiren-signal","suite":"shard-2","model":"tree","targets":"","filter":"","partition":"hash:2/2"}'* ) echo true ;; *) echo false ;; esac)"

# Plugins change: the engine hosts plugins, so its dependents re-test; the
# plugin suites themselves never run under Miri.
out=$(surfaces 'crates/moiren-plugins/src/scan.rs')
assert plugins pkgs 'moiren-plugins moiren-threads moiren-engine moiren-recorder moiren-media moiren-app-model moiren-audio-clock moiren-project moiren-vad-protocol moiren-plugin-host moiren-windows-sessions moiren-windows-audio moiren-service moiren-app' "$(value "$out" pkgs)"
assert plugins linux_pkgs 'moiren-plugins moiren-threads moiren-engine moiren-recorder moiren-media moiren-app-model moiren-audio-clock moiren-project moiren-vad-protocol moiren-plugin-host moiren-windows-sessions moiren-windows-audio moiren-service' "$(value "$out" linux_pkgs)"
assert plugins lint_pkgs 'moiren-plugins' "$(value "$out" lint_pkgs)"
assert plugins miri_pkgs 'moiren-engine moiren-vad-protocol' "$(value "$out" miri_pkgs)"
assert plugins rtcheck true "$(value "$out" rtcheck)"

# windows-audio change: itself plus app and rt-check. The portable clock and
# VAD contracts are dependencies now, so a transport change re-runs neither
# their tests nor their Miri suites.
out=$(surfaces 'crates/moiren-windows-audio/src/vad/provider.rs')
assert audio pkgs 'moiren-windows-audio moiren-service moiren-app' "$(value "$out" pkgs)"
assert audio linux_pkgs 'moiren-windows-audio moiren-service' "$(value "$out" linux_pkgs)"
assert audio miri_pkgs '' "$(value "$out" miri_pkgs)"
assert audio miri_matrix '[]' "$(value "$out" miri_matrix)"
assert audio rtcheck true "$(value "$out" rtcheck)"

# moiren-windows-sessions change: the row-model leaf plus its dependents (the
# transport worker crate, service, app). Portable, so Linux lanes run it; the
# leaf carries no unsafe, so no Miri surface. rt-check follows because the
# transport crate is in the closure, as for any dependency-side edit.
out=$(surfaces 'crates/moiren-windows-sessions/src/session_mixer.rs')
assert sessions pkgs 'moiren-windows-sessions moiren-windows-audio moiren-service moiren-app' "$(value "$out" pkgs)"
assert sessions linux_pkgs 'moiren-windows-sessions moiren-windows-audio moiren-service' "$(value "$out" linux_pkgs)"
assert sessions lint_pkgs 'moiren-windows-sessions' "$(value "$out" lint_pkgs)"
assert sessions miri_pkgs '' "$(value "$out" miri_pkgs)"
assert sessions rtcheck true "$(value "$out" rtcheck)"

# moiren-threads change: the registry leaf (depends on plugins only) plus its
# dependents — the engine closure. Portable, so Linux lanes run it; the crate
# has no Miri surface of its own, and rt-check follows through windows-audio.
out=$(surfaces 'crates/foundation/moiren-threads/src/lib.rs')
assert threads pkgs 'moiren-threads moiren-engine moiren-recorder moiren-media moiren-app-model moiren-audio-clock moiren-project moiren-vad-protocol moiren-plugin-host moiren-windows-sessions moiren-windows-audio moiren-service moiren-app' "$(value "$out" pkgs)"
assert threads linux_pkgs 'moiren-threads moiren-engine moiren-recorder moiren-media moiren-app-model moiren-audio-clock moiren-project moiren-vad-protocol moiren-plugin-host moiren-windows-sessions moiren-windows-audio moiren-service' "$(value "$out" linux_pkgs)"
assert threads lint_pkgs 'moiren-threads' "$(value "$out" lint_pkgs)"
assert threads linux_lint_pkgs 'moiren-threads' "$(value "$out" linux_lint_pkgs)"
assert threads miri_pkgs 'moiren-engine moiren-vad-protocol' "$(value "$out" miri_pkgs)"
assert threads rtcheck true "$(value "$out" rtcheck)"

# moiren-recorder change: the recording pipeline crate over the engine
# recorder endpoints; its consumers are project, service and the app. The
# engine closure does not re-run (recorder depends on engine, not the
# reverse), and rt-check pins engine/windows-audio sources, not recorder.
out=$(surfaces 'crates/audio/moiren-recorder/src/session.rs')
assert recorder pkgs 'moiren-recorder moiren-project moiren-service moiren-app' "$(value "$out" pkgs)"
assert recorder linux_pkgs 'moiren-recorder moiren-project moiren-service' "$(value "$out" linux_pkgs)"
assert recorder lint_pkgs 'moiren-recorder' "$(value "$out" lint_pkgs)"
assert recorder linux_lint_pkgs 'moiren-recorder' "$(value "$out" linux_lint_pkgs)"
assert recorder miri_pkgs '' "$(value "$out" miri_pkgs)"
assert recorder rtcheck false "$(value "$out" rtcheck)"
assert recorder app true "$(value "$out" app)"

# moiren-media change: the playback pipeline crate over the engine media
# endpoints; its consumer is the service (the app rides along through it).
# The engine closure does not re-run (media depends on engine, not the
# reverse), and rt-check pins engine/windows-audio sources, not media.
out=$(surfaces 'crates/audio/moiren-media/src/session.rs')
assert media pkgs 'moiren-media moiren-service moiren-app' "$(value "$out" pkgs)"
assert media linux_pkgs 'moiren-media moiren-service' "$(value "$out" linux_pkgs)"
assert media lint_pkgs 'moiren-media' "$(value "$out" lint_pkgs)"
assert media linux_lint_pkgs 'moiren-media' "$(value "$out" linux_lint_pkgs)"
assert media miri_pkgs '' "$(value "$out" miri_pkgs)"
assert media rtcheck false "$(value "$out" rtcheck)"
assert media app true "$(value "$out" app)"
assert media linux_test_features 'moiren-service/vad-integration-probe' "$(value "$out" linux_test_features)"

# The audio crates live in a nested directory (crates/audio/<name>); their
# changes must select themselves plus their dependents. An audio-clock change
# fans out through the vad-protocol dev edge and windows-audio, and the Miri
# matrix now carries the vad-protocol vad-pcm suites instead of windows-audio's.
out=$(surfaces 'crates/audio/moiren-audio-clock/src/resample.rs')
assert audio-clock pkgs 'moiren-audio-clock moiren-vad-protocol moiren-windows-sessions moiren-windows-audio moiren-service moiren-app' "$(value "$out" pkgs)"
assert audio-clock linux_pkgs 'moiren-audio-clock moiren-vad-protocol moiren-windows-sessions moiren-windows-audio moiren-service' "$(value "$out" linux_pkgs)"
assert audio-clock lint_pkgs 'moiren-audio-clock' "$(value "$out" lint_pkgs)"
assert audio-clock linux_lint_pkgs 'moiren-audio-clock' "$(value "$out" linux_lint_pkgs)"
assert audio-clock miri_pkgs 'moiren-vad-protocol' "$(value "$out" miri_pkgs)"
audio_clock_matrix=$(value "$out" miri_matrix)
assert audio-clock vad-pcm-stacked true "$(case "$audio_clock_matrix" in *'{"package":"moiren-vad-protocol","suite":"vad-pcm","model":"stacked","targets":"--lib --test tests","filter":"(kind(lib) & test(vad::pcm)) | (binary(=tests) & test(vad_pcm_bridge::))","partition":""}'* ) echo true ;; *) echo false ;; esac)"
assert audio-clock vad-pcm-tree true "$(case "$audio_clock_matrix" in *'{"package":"moiren-vad-protocol","suite":"vad-pcm","model":"tree","targets":"--lib --test tests","filter":"(kind(lib) & test(vad::pcm)) | (binary(=tests) & test(vad_pcm_bridge::))","partition":""}'* ) echo true ;; *) echo false ;; esac)"
assert audio-clock rtcheck true "$(value "$out" rtcheck)"
out=$(surfaces 'crates/audio/moiren-vad-protocol/src/vad/protocol.rs')
assert vad-protocol pkgs 'moiren-vad-protocol moiren-windows-audio moiren-service moiren-app' "$(value "$out" pkgs)"
assert vad-protocol linux_pkgs 'moiren-vad-protocol moiren-windows-audio moiren-service' "$(value "$out" linux_pkgs)"
assert vad-protocol lint_pkgs 'moiren-vad-protocol' "$(value "$out" lint_pkgs)"
assert vad-protocol miri_pkgs 'moiren-vad-protocol' "$(value "$out" miri_pkgs)"
assert vad-protocol rtcheck true "$(value "$out" rtcheck)"

# A test-only vad-protocol change keeps its own Miri surface without fanning
# out to windows-audio or rt-check.
out=$(surfaces 'crates/audio/moiren-vad-protocol/tests/vad_pcm_bridge.rs')
assert vad-protocol-tests-only pkgs 'moiren-vad-protocol' "$(value "$out" pkgs)"
assert vad-protocol-tests-only lint_pkgs 'moiren-vad-protocol' "$(value "$out" lint_pkgs)"
assert vad-protocol-tests-only miri_pkgs 'moiren-vad-protocol' "$(value "$out" miri_pkgs)"
assert vad-protocol-tests-only app false "$(value "$out" app)"
assert vad-protocol-tests-only rtcheck false "$(value "$out" rtcheck)"

# Driver edit: C++ host suites plus the Rust-side VAD contract tests, which
# live in moiren-vad-protocol now (its includes registration).
out=$(surfaces 'driver/vad/src/Device.cpp')
assert driver vad true "$(value "$out" vad)"
assert driver pkgs 'moiren-vad-protocol moiren-windows-audio moiren-service moiren-app' "$(value "$out" pkgs)"
assert driver linux_pkgs 'moiren-vad-protocol moiren-windows-audio moiren-service' "$(value "$out" linux_pkgs)"
assert driver lint_pkgs 'moiren-vad-protocol' "$(value "$out" lint_pkgs)"
# Driver docs still exercise the ABI contract the tests pin against.
out=$(surfaces 'driver/vad/ABI.md')
assert driver-docs vad true "$(value "$out" vad)"

# Crates live in nested directories too (crates/foundation/<name>,
# crates/app/<name>): directory prefix matching must select them, a source
# change fans out over the real manifest edges (project depends on i18n and
# app-model; app depends on all three), and a test-only change stays pruned
# to the crate.
out=$(surfaces 'crates/foundation/moiren-i18n/src/lib.rs')
assert i18n pkgs 'moiren-i18n moiren-project moiren-service moiren-ui-kit moiren-app' "$(value "$out" pkgs)"
assert i18n linux_pkgs 'moiren-i18n moiren-project moiren-service' "$(value "$out" linux_pkgs)"
assert i18n lint_pkgs 'moiren-i18n' "$(value "$out" lint_pkgs)"
assert i18n miri_pkgs '' "$(value "$out" miri_pkgs)"
assert i18n app true "$(value "$out" app)"
assert i18n any true "$(value "$out" any)"
assert i18n linux_any true "$(value "$out" linux_any)"
out=$(surfaces 'crates/app/moiren-app-model/src/model.rs')
assert app-model pkgs 'moiren-app-model moiren-project moiren-service moiren-app' "$(value "$out" pkgs)"
assert app-model linux_pkgs 'moiren-app-model moiren-project moiren-service' "$(value "$out" linux_pkgs)"
assert app-model lint_pkgs 'moiren-app-model' "$(value "$out" lint_pkgs)"
out=$(surfaces 'crates/app/moiren-project/src/storage.rs')
assert project pkgs 'moiren-project moiren-service moiren-app' "$(value "$out" pkgs)"
assert project linux_pkgs 'moiren-project moiren-service' "$(value "$out" linux_pkgs)"
assert project lint_pkgs 'moiren-project' "$(value "$out" lint_pkgs)"
assert project app true "$(value "$out" app)"
out=$(surfaces 'crates/app/moiren-app-model/tests/tests.rs')
assert app-model-tests-only pkgs 'moiren-app-model' "$(value "$out" pkgs)"
assert app-model-tests-only lint_pkgs 'moiren-app-model' "$(value "$out" lint_pkgs)"
assert app-model-tests-only app false "$(value "$out" app)"
assert app-model-tests-only linux_any true "$(value "$out" linux_any)"

# The plugin UI host lives under crates/desktop/<name>: a nested directory
# like foundation/ and app/, resolved by the longest crate directory prefix.
out=$(surfaces 'crates/desktop/moiren-plugin-host/src/lib.rs')
assert desktop-plugin-host pkgs 'moiren-plugin-host moiren-service moiren-app' "$(value "$out" pkgs)"
assert desktop-plugin-host linux_pkgs 'moiren-plugin-host moiren-service' "$(value "$out" linux_pkgs)"
assert desktop-plugin-host lint_pkgs 'moiren-plugin-host' "$(value "$out" lint_pkgs)"
assert desktop-plugin-host miri_pkgs '' "$(value "$out" miri_pkgs)"
assert desktop-plugin-host app true "$(value "$out" app)"
assert desktop-plugin-host rtcheck false "$(value "$out" rtcheck)"
# The strip icons under assets/generated/plugin-host feed two crates; every
# registered consumer is selected, not just the first match.
out=$(surfaces 'assets/generated/plugin-host/plugin-pin-16.rgba')
assert shared-include pkgs 'moiren-plugin-host moiren-service moiren-app' "$(value "$out" pkgs)"
assert shared-include lint_pkgs 'moiren-plugin-host moiren-app' "$(value "$out" lint_pkgs)"
out=$(surfaces 'assets/generated/app/moiren.ico')
assert app-only-include pkgs 'moiren-app' "$(value "$out" pkgs)"

# The service and its public contract tests are portable. Only implementation
# changes need to exercise the desktop consumer as well.
out=$(surfaces 'crates/app/moiren-service/src/service/managed.rs')
assert service pkgs 'moiren-service moiren-app' "$(value "$out" pkgs)"
assert service linux_pkgs 'moiren-service' "$(value "$out" linux_pkgs)"
assert service windows_pkgs 'moiren-app' "$(value "$out" windows_pkgs)"
assert service linux_test_features 'moiren-service/vad-integration-probe' "$(value "$out" linux_test_features)"
assert service rtcheck false "$(value "$out" rtcheck)"
assert service miri_pkgs '' "$(value "$out" miri_pkgs)"
out=$(surfaces 'crates/app/moiren-service/tests/service.rs')
assert service-tests pkgs 'moiren-service' "$(value "$out" pkgs)"
assert service-tests app false "$(value "$out" app)"

# The kit runs on Windows without pulling in any portable tests. Its own
# public-contract tests must not start the app example or offline smoke run.
out=$(surfaces 'crates/desktop/moiren-ui-kit/src/widgets/fader.rs')
assert kit pkgs 'moiren-ui-kit moiren-app' "$(value "$out" pkgs)"
assert kit windows_pkgs 'moiren-ui-kit moiren-app' "$(value "$out" windows_pkgs)"
assert kit linux_pkgs '' "$(value "$out" linux_pkgs)"
assert kit lint_pkgs 'moiren-ui-kit' "$(value "$out" lint_pkgs)"
assert kit windows_lint_features 'moiren-ui-kit/gpui-test,moiren-ui-kit/component-gallery' "$(value "$out" windows_lint_features)"
assert kit windows_test_features 'moiren-ui-kit/gpui-test,moiren-app/gpui-test,moiren-app/vad-integration-probe' "$(value "$out" windows_test_features)"
assert kit miri_pkgs '' "$(value "$out" miri_pkgs)"
assert kit rtcheck false "$(value "$out" rtcheck)"
out=$(surfaces 'crates/desktop/moiren-ui-kit/tests/tests.rs')
assert kit-tests pkgs 'moiren-ui-kit' "$(value "$out" pkgs)"
assert kit-tests windows_pkgs 'moiren-ui-kit' "$(value "$out" windows_pkgs)"
assert kit-tests app true "$(value "$out" app)"
assert kit-tests linux_any false "$(value "$out" linux_any)"
assert kit-tests windows_test_features 'moiren-ui-kit/gpui-test' "$(value "$out" windows_test_features)"

# rt-check only: harness tests without dragging the workspace in.
out=$(surfaces 'tools/rt-check/src/main.rs')
assert rtcheck pkgs '' "$(value "$out" pkgs)"
assert rtcheck linux_pkgs '' "$(value "$out" linux_pkgs)"
assert rtcheck lint_pkgs '' "$(value "$out" lint_pkgs)"
assert rtcheck rtcheck true "$(value "$out" rtcheck)"
assert rtcheck app false "$(value "$out" app)"
assert rtcheck windows_pkgs '' "$(value "$out" windows_pkgs)"
assert rtcheck any true "$(value "$out" any)"
assert rtcheck linux_any true "$(value "$out" linux_any)"

# Documentation, unregistered assets and audio-hack-lab run nothing.
out=$(surfaces 'docs/plans/x.md
README.md
AGENTS.md
assets/other.txt
tools/audio-hack-lab/src/main.rs')
assert inert any false "$(value "$out" any)"
assert inert linux_any false "$(value "$out" linux_any)"
assert inert pkgs '' "$(value "$out" pkgs)"
assert inert miri_matrix '[]' "$(value "$out" miri_matrix)"
assert inert vad false "$(value "$out" vad)"
assert inert app false "$(value "$out" app)"
assert inert windows_pkgs '' "$(value "$out" windows_pkgs)"
assert inert rtcheck false "$(value "$out" rtcheck)"

# Registered includes: branding sources and pre-rendered icons route to the
# app surface (moiren-app embeds them via include_bytes!).
out=$(surfaces 'assets/logos/moiren-2c-mark-light.svg')
assert includes-logos pkgs 'moiren-app' "$(value "$out" pkgs)"
assert includes-logos app true "$(value "$out" app)"
out=$(surfaces 'assets/generated/app/moiren.ico')
assert includes-generated pkgs 'moiren-app' "$(value "$out" pkgs)"
assert includes-generated app true "$(value "$out" app)"
assert includes-generated linux_pkgs '' "$(value "$out" linux_pkgs)"

# Registered includes: the license texts moiren-app embeds via include_str!
# (the root LICENSE and the generated THIRD-PARTY-LICENSES.txt).
out=$(surfaces 'LICENSE')
assert includes-license pkgs 'moiren-app' "$(value "$out" pkgs)"
assert includes-license app true "$(value "$out" app)"
out=$(surfaces 'THIRD-PARTY-LICENSES.txt')
assert includes-third-party pkgs 'moiren-app' "$(value "$out" pkgs)"
assert includes-third-party app true "$(value "$out" app)"

# Root manifest, lockfile, toolchain and workflow/script edits run everything.
for trigger in Cargo.toml Cargo.lock rust-toolchain.toml .github/workflows/runtime-foundation.yml .github/scripts/detect-changes.sh; do
  out=$(surfaces "$trigger")
  assert "full($trigger)" pkgs "$ALL_PKGS" "$(value "$out" pkgs)"
  assert "full($trigger)" linux_pkgs "$ALL_LINUX_PKGS" "$(value "$out" linux_pkgs)"
  assert "full($trigger)" lint_pkgs "$ALL_PKGS" "$(value "$out" lint_pkgs)"
  assert "full($trigger)" linux_lint_pkgs "$ALL_LINUX_PKGS" "$(value "$out" linux_lint_pkgs)"
  assert "full($trigger)" miri_pkgs "$ALL_MIRI" "$(value "$out" miri_pkgs)"
  assert "full($trigger)" rtcheck true "$(value "$out" rtcheck)"
  assert "full($trigger)" vad true "$(value "$out" vad)"
  assert "full($trigger)" app true "$(value "$out" app)"
done

# --all mode matches full surface selection (used on push to main).
out=$(surfaces_all)
assert all-mode pkgs "$ALL_PKGS" "$(value "$out" pkgs)"
assert all-mode linux_pkgs "$ALL_LINUX_PKGS" "$(value "$out" linux_pkgs)"
assert all-mode lint_pkgs "$ALL_PKGS" "$(value "$out" lint_pkgs)"
assert all-mode linux_lint_pkgs "$ALL_LINUX_PKGS" "$(value "$out" linux_lint_pkgs)"
assert all-mode miri_pkgs "$ALL_MIRI" "$(value "$out" miri_pkgs)"
assert all-mode rtcheck true "$(value "$out" rtcheck)"
assert all-mode vad true "$(value "$out" vad)"
assert all-mode app true "$(value "$out" app)"
assert all-mode windows_pkgs 'moiren-ui-kit moiren-app' "$(value "$out" windows_pkgs)"
assert all-mode any true "$(value "$out" any)"
assert all-mode linux_any true "$(value "$out" linux_any)"

# An unrecognized path is conservative: full run.
out=$(surfaces 'some/new/tool.cpp')
assert unknown pkgs "$ALL_PKGS" "$(value "$out" pkgs)"
assert unknown any true "$(value "$out" any)"

# Mixed change: union of surfaces, docs add nothing.
out=$(surfaces 'crates/moiren-app/src/ui/shell.rs
crates/moiren-engine/src/buffer.rs
docs/notes.md')
assert mixed pkgs 'moiren-engine moiren-recorder moiren-media moiren-app-model moiren-audio-clock moiren-project moiren-vad-protocol moiren-plugin-host moiren-windows-sessions moiren-windows-audio moiren-service moiren-app' "$(value "$out" pkgs)"
assert mixed linux_pkgs 'moiren-engine moiren-recorder moiren-media moiren-app-model moiren-audio-clock moiren-project moiren-vad-protocol moiren-plugin-host moiren-windows-sessions moiren-windows-audio moiren-service' "$(value "$out" linux_pkgs)"
assert mixed lint_pkgs 'moiren-engine moiren-app' "$(value "$out" lint_pkgs)"
assert mixed linux_lint_pkgs 'moiren-engine' "$(value "$out" linux_lint_pkgs)"

# A rename reports old and new paths; both areas count.
out=$(surfaces 'crates/moiren-app/src/ui/old.rs
crates/moiren-engine/src/new.rs')
assert rename lint_pkgs 'moiren-engine moiren-app' "$(value "$out" lint_pkgs)"
assert rename linux_lint_pkgs 'moiren-engine' "$(value "$out" linux_lint_pkgs)"

# Docs inside a crate test only that crate: test-only changes do not fan out
# to dependents (see the engine-tests-only case below).
out=$(surfaces 'crates/moiren-core/README.md')
assert crate-doc pkgs 'moiren-core' "$(value "$out" pkgs)"
assert crate-doc lint_pkgs 'moiren-core' "$(value "$out" lint_pkgs)"
assert crate-doc app false "$(value "$out" app)"
assert crate-doc windows_pkgs '' "$(value "$out" windows_pkgs)"

# Test-only crate change: the crate keeps its own test, lint and Miri surface
# but dependents do not re-test, and rt-check — which pins engine source
# contracts — stays off.
out=$(surfaces 'crates/moiren-engine/tests/host/media.rs')
assert engine-tests-only pkgs 'moiren-engine' "$(value "$out" pkgs)"
assert engine-tests-only linux_pkgs 'moiren-engine' "$(value "$out" linux_pkgs)"
assert engine-tests-only lint_pkgs 'moiren-engine' "$(value "$out" lint_pkgs)"
assert engine-tests-only linux_lint_pkgs 'moiren-engine' "$(value "$out" linux_lint_pkgs)"
assert engine-tests-only miri_pkgs 'moiren-engine' "$(value "$out" miri_pkgs)"
assert engine-tests-only app false "$(value "$out" app)"
assert engine-tests-only windows_pkgs '' "$(value "$out" windows_pkgs)"
assert engine-tests-only rtcheck false "$(value "$out" rtcheck)"
assert engine-tests-only any true "$(value "$out" any)"
# The codec features moved to moiren-recorder, so engine test lanes carry none.
assert engine-tests-only linux_test_features '' "$(value "$out" linux_test_features)"

# A test-only recorder change keeps its own surface and its codec feature
# csv, with no Miri row (the crate is safe control-side code).
out=$(surfaces 'crates/audio/moiren-recorder/tests/host_recording.rs')
assert recorder-tests-only pkgs 'moiren-recorder' "$(value "$out" pkgs)"
assert recorder-tests-only lint_pkgs 'moiren-recorder' "$(value "$out" lint_pkgs)"
assert recorder-tests-only miri_pkgs '' "$(value "$out" miri_pkgs)"
assert recorder-tests-only app false "$(value "$out" app)"
assert recorder-tests-only rtcheck false "$(value "$out" rtcheck)"
assert recorder-tests-only linux_test_features 'moiren-recorder/mp3,moiren-recorder/flac' "$(value "$out" linux_test_features)"

# Test fixture data is consumed across crates (the service and app tests read
# the media crate's fixtures), so a fixture edit keeps the downstream closure.
out=$(surfaces 'crates/audio/moiren-media/tests/fixtures/media/sine.wav')
assert media-fixture pkgs 'moiren-media moiren-service moiren-app' "$(value "$out" pkgs)"
assert media-fixture rtcheck false "$(value "$out" rtcheck)"
assert media-fixture app true "$(value "$out" app)"

# An examples-only change prunes exactly like a tests-only change.
out=$(surfaces 'crates/moiren-app/examples/ui_capture.rs')
assert examples-only pkgs 'moiren-app' "$(value "$out" pkgs)"
assert examples-only app true "$(value "$out" app)"
assert examples-only windows_pkgs 'moiren-app' "$(value "$out" windows_pkgs)"

# Feature csv outputs follow the selected set; lint lanes carry the extra
# probe features.
out=$(surfaces 'crates/moiren-windows-audio/src/capture.rs')
assert features-audio linux_test_features 'moiren-windows-audio/vad-probe,moiren-service/vad-integration-probe' "$(value "$out" linux_test_features)"
assert features-audio windows_lint_features 'moiren-windows-audio/vad-probe,moiren-windows-audio/probe-tools' "$(value "$out" windows_lint_features)"
out=$(surfaces 'crates/moiren-app/src/lib.rs')
assert features-app windows_test_features 'moiren-app/gpui-test,moiren-app/vad-integration-probe' "$(value "$out" windows_test_features)"
assert features-app windows_lint_features 'moiren-app/vad-integration-probe,moiren-app/ui-profiler,moiren-app/component-gallery' "$(value "$out" windows_lint_features)"
assert features-app linux_test_features '' "$(value "$out" linux_test_features)"

# A mixed src+tests change still fans out.
out=$(surfaces 'crates/moiren-engine/src/buffer.rs
crates/moiren-engine/tests/host/media.rs')
assert mixed-src-tests pkgs 'moiren-engine moiren-recorder moiren-media moiren-app-model moiren-audio-clock moiren-project moiren-vad-protocol moiren-plugin-host moiren-windows-sessions moiren-windows-audio moiren-service moiren-app' "$(value "$out" pkgs)"

printf 'detect-changes self-test: %d passed, %d failed\n' "$passed" "$failed"
[ "$failed" -eq 0 ]
