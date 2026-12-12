#!/usr/bin/env bash
# Map a pull-request diff (or --all for pushes to main) to the CI surfaces
# that must run for it.
#
# Surfaces (consumed by .github/workflows/runtime-foundation.yml):
#   pkgs             workspace crates to test on Windows (with downstream closure)
#   linux_pkgs       portable subset of pkgs tested on Linux (excludes moiren-app
#                    Windows desktop GPUI shell)
#   lint_pkgs        crates whose own code changed (clippy on Windows)
#   linux_lint_pkgs  portable subset of lint_pkgs (clippy on Linux)
#   miri_pkgs        pkgs minus moiren-app, moiren-plugins, and moiren-core
#                    (moiren-core forbids unsafe_code at compile time); gates Miri
#   miri_matrix      compact JSON array of only the Miri suites needed for miri_pkgs
#   rtcheck          the standalone rt-check harness (path-depends on core/engine/audio)
#   vad              the C++ VAD driver host suites
#   app              true when moiren-app is in the closure (runs test-windows-app)
#   any              true when any Windows test surface applies
#   linux_any        true when any Linux test surface applies
#
# Unknown paths conservatively select the full suite, as do root manifest,
# lockfile, toolchain and workflow/script changes. Documentation, assets and
# audio-hack-lab match current CI coverage: nothing runs for them.
#
# Usage:
#   detect-changes.sh --base <rev> --output <file>   # diff merge-base(rev, HEAD)..HEAD
#   detect-changes.sh --files <list> --output <file> # list = newline-separated paths
#   detect-changes.sh --all --output <file>          # select all surfaces (push to main)
# key=value lines are appended to --output ($GITHUB_OUTPUT format); a short
# human summary goes to stderr. --output defaults to stdout.
set -euo pipefail

base=""
files=""
all_mode=false
output="/dev/stdout"
while [ $# -gt 0 ]; do
  case "$1" in
    --base) base="$2"; shift 2 ;;
    --files) files="$2"; shift 2 ;;
    --all) all_mode=true; shift ;;
    --output) output="$2"; shift 2 ;;
    *) echo "detect-changes: unknown argument: $1" >&2; exit 2 ;;
  esac
done

mode_count=0
[ -n "$base" ] && mode_count=$((mode_count + 1))
[ -n "$files" ] && mode_count=$((mode_count + 1))
$all_mode && mode_count=$((mode_count + 1))
if [ "$mode_count" -ne 1 ]; then
  echo "detect-changes: exactly one of --base, --files, or --all is required" >&2
  exit 2
fi

# Canonical workspace order; the dependency closure below walks it so every
# crate is resolved before its dependents.
ORDER=(moiren-core moiren-signal moiren-plugins moiren-engine moiren-windows-audio moiren-app)
declare -A direct=(
  [moiren-core]=false
  [moiren-signal]=false
  [moiren-plugins]=false
  [moiren-engine]=false
  [moiren-windows-audio]=false
  [moiren-app]=false
)
full=false
vad=false
rtcheck=false

if $all_mode; then
  full=true
else
  list=$(mktemp)
  trap 'rm -f "$list"' EXIT
  if [ -n "$base" ]; then
    git diff --name-only -M "${base}...HEAD" > "$list"
  else
    cp "$files" "$list"
  fi

  while IFS= read -r f; do
    [ -n "$f" ] || continue
    case "$f" in
      # Crate directories must match before the inert *.md pattern so in-crate
      # docs keep testing the crate they document.
      crates/moiren-core/*) direct[moiren-core]=true ;;
      crates/moiren-signal/*) direct[moiren-signal]=true ;;
      crates/moiren-plugins/*) direct[moiren-plugins]=true ;;
      crates/moiren-engine/*) direct[moiren-engine]=true ;;
      crates/moiren-windows-audio/*) direct[moiren-windows-audio]=true ;;
      crates/moiren-app/*) direct[moiren-app]=true ;;
      # The C++ driver shares the VAD ABI contract with moiren-windows-audio,
      # so driver edits also run its Rust-side contract tests.
      driver/vad/*) vad=true; direct[moiren-windows-audio]=true ;;
      tools/rt-check/*) rtcheck=true ;;
      # Root manifest, lockfile, toolchain pin and workflow/script changes re-run everything.
      Cargo.toml|Cargo.lock|rust-toolchain.toml|rust-toolchain|.github/workflows/*|.github/scripts/*) full=true ;;
      # Documentation and non-build assets keep today's CI coverage: nothing.
      *.md|docs/*|assets/*|tools/audio-hack-lab/*|.gitignore|.gitattributes|LICENSE*|PROVENANCE*) ;;
      # Anything unrecognized is treated as build-relevant: better a full run
      # than a silently skipped one.
      *) full=true ;;
    esac
  done < "$list"
fi

if $full; then
  for p in "${ORDER[@]}"; do direct[$p]=true; done
  vad=true
  rtcheck=true
fi

# true when any argument is the string "true"
any_true() {
  local v
  for v in "$@"; do
    [ "$v" = true ] && return 0
  done
  return 1
}

# Transitive dependents in dependency order: engine pulls core+signal+plugins,
# windows-audio pulls engine, app pulls windows-audio (which transitively
# covers its core/signal/engine dependencies).
declare -A closure
closure[moiren-core]=${direct[moiren-core]}
closure[moiren-signal]=${direct[moiren-signal]}
closure[moiren-plugins]=${direct[moiren-plugins]}
if any_true "${direct[moiren-engine]}" "${closure[moiren-core]}" "${closure[moiren-signal]}" "${closure[moiren-plugins]}"; then
  closure[moiren-engine]=true; else closure[moiren-engine]=false; fi
if any_true "${direct[moiren-windows-audio]}" "${closure[moiren-engine]}"; then
  closure[moiren-windows-audio]=true; else closure[moiren-windows-audio]=false; fi
if any_true "${direct[moiren-app]}" "${closure[moiren-windows-audio]}"; then
  closure[moiren-app]=true; else closure[moiren-app]=false; fi
# rt-check path-depends on core, engine and windows-audio; closure of
# windows-audio transitively covers the other two.
if any_true "$rtcheck" "${closure[moiren-windows-audio]}"; then
  rtcheck=true; else rtcheck=false; fi

pkgs=()
linux_pkgs=()
lint_pkgs=()
linux_lint_pkgs=()
miri_pkgs=()
for p in "${ORDER[@]}"; do
  if [ "${direct[$p]}" = true ]; then
    lint_pkgs+=("$p")
    # Linux CI covers portable crates; the Windows GPUI desktop shell stays on Windows.
    if [ "$p" != moiren-app ]; then linux_lint_pkgs+=("$p"); fi
  fi
  if [ "${closure[$p]}" = true ]; then
    pkgs+=("$p")
    if [ "$p" != moiren-app ]; then linux_pkgs+=("$p"); fi
    # moiren-app needs the desktop stack Miri cannot run; moiren-plugins tests
    # spawn rustc and load real dylibs (which aborts Miri); moiren-core enforces
    # #![forbid(unsafe_code)] at compile time.
    if [ "$p" != moiren-app ] && [ "$p" != moiren-plugins ] && [ "$p" != moiren-core ]; then
      miri_pkgs+=("$p")
    fi
  fi
done

# Build dynamic Miri matrix JSON containing only suites for selected miri_pkgs,
# scoped to the contracts that exercise portable unsafe code.
miri_entries=()
for p in "${miri_pkgs[@]}"; do
  case "$p" in
    moiren-signal)
      miri_entries+=('{"package":"moiren-signal","suite":"shard-1","model":"stacked","targets":"","filter":"","partition":"hash:1/2"}')
      miri_entries+=('{"package":"moiren-signal","suite":"shard-2","model":"stacked","targets":"","filter":"","partition":"hash:2/2"}')
      miri_entries+=('{"package":"moiren-signal","suite":"shard-1","model":"tree","targets":"","filter":"","partition":"hash:1/2"}')
      miri_entries+=('{"package":"moiren-signal","suite":"shard-2","model":"tree","targets":"","filter":"","partition":"hash:2/2"}')
      ;;
    moiren-engine)
      # Integration tests merged into one binary (tests/tests.rs, binary name
      # "tests"). Miri keeps the portable-unsafe contracts: the buffer arena
      # views, the RT allocation contract, and the synchronous plan-swap/plugin
      # staging suites whose module docs commit them to Miri coverage. The
      # pure-safe state-machine suites (signals, swap, update, automation,
      # graph, io, sidechain_reuse) leave the Miri scope; host plugin tests
      # load real dylibs and stay out regardless.
      miri_entries+=('{"package":"moiren-engine","suite":"unsafe-contracts","model":"stacked","targets":"--test tests","filter":"binary(=tests) & (test(buffer::) | test(runtime::allocation::) | test(runtime::plugin_reuse::) | test(runtime::plugin_sidechain::) | test(runtime::sidechain_alloc::))","partition":""}')
      miri_entries+=('{"package":"moiren-engine","suite":"unsafe-contracts","model":"tree","targets":"--test tests","filter":"binary(=tests) & (test(buffer::) | test(runtime::allocation::) | test(runtime::plugin_reuse::) | test(runtime::plugin_sidechain::) | test(runtime::sidechain_alloc::))","partition":""}')
      ;;
    moiren-windows-audio)
      miri_entries+=('{"package":"moiren-windows-audio","suite":"vad-pcm","model":"stacked","targets":"--lib --test tests","filter":"(kind(lib) & test(vad::pcm)) | (binary(=tests) & test(vad_pcm_bridge::))","partition":""}')
      miri_entries+=('{"package":"moiren-windows-audio","suite":"vad-pcm","model":"tree","targets":"--lib --test tests","filter":"(kind(lib) & test(vad::pcm)) | (binary(=tests) & test(vad_pcm_bridge::))","partition":""}')
      ;;
  esac
done

miri_matrix="["
for i in "${!miri_entries[@]}"; do
  [ "$i" -gt 0 ] && miri_matrix+=","
  miri_matrix+="${miri_entries[$i]}"
done
miri_matrix+="]"

any=false
if [ "${#pkgs[@]}" -gt 0 ] || [ "$rtcheck" = true ]; then any=true; fi
linux_any=false
if [ "${#linux_pkgs[@]}" -gt 0 ] || [ "$rtcheck" = true ]; then linux_any=true; fi
app=${closure[moiren-app]}

join() { local IFS=' '; echo "$*"; }
{
  echo "pkgs=$(join "${pkgs[@]}")"
  echo "linux_pkgs=$(join "${linux_pkgs[@]}")"
  echo "lint_pkgs=$(join "${lint_pkgs[@]}")"
  echo "linux_lint_pkgs=$(join "${linux_lint_pkgs[@]}")"
  echo "miri_pkgs=$(join "${miri_pkgs[@]}")"
  echo "miri_matrix=$miri_matrix"
  echo "rtcheck=$rtcheck"
  echo "vad=$vad"
  echo "app=$app"
  echo "any=$any"
  echo "linux_any=$linux_any"
} >> "$output"

echo "detect-changes: full=$full pkgs=[$(join "${pkgs[@]}")] linux_pkgs=[$(join "${linux_pkgs[@]}")] lint=[$(join "${lint_pkgs[@]}")] linux_lint=[$(join "${linux_lint_pkgs[@]}")] miri=[$(join "${miri_pkgs[@]}")] miri_jobs=${#miri_entries[@]} rtcheck=$rtcheck vad=$vad app=$app any=$any linux_any=$linux_any" >&2
