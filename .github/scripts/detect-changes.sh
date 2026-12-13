#!/usr/bin/env bash
# Map a pull-request diff (or --all for pushes to main) to the CI surfaces
# that must run for it.
#
# The workspace is discovered from `cargo metadata --no-deps`; every crate
# declares its CI facts in [package.metadata.moiren.ci]:
#   tier          strict layer rank; increases along every dependency edge
#                 (asserted by crates/moiren-app/tests/architecture.rs)
#   platform      "portable" (Linux + Windows lanes) or "windows" (desktop only)
#   features-test features csv the test lanes pass for this crate
#   features-lint features csv the clippy lanes pass for this crate
#   miri          whether the crate participates in the Miri matrix
#   miri_suites   per-suite {suite, model, targets, filter, partition} rows
#   includes      repo-relative globs outside the crate dir that this crate
#                 consumes (e.g. the VAD driver ABI sources)
# The diff maps to crates by directory; the reverse dependency closure comes
# from the real manifest edges (normal + build + dev alike); crates whose
# changes are test-only (tests/*.rs, examples/*.rs, benches/*.rs, *.md — but
# not tests/fixtures/**) keep their own surface without fanning out to
# dependents.
#
# Surfaces (consumed by .github/workflows/runtime-foundation.yml):
#   pkgs                  workspace crates to test on Windows (closure plus
#                         test-only direct changes)
#   linux_pkgs            portable subset of pkgs
#   lint_pkgs             crates whose own code changed (clippy on Windows)
#   linux_lint_pkgs       portable subset of lint_pkgs (clippy on Linux)
#   miri_pkgs             pkgs with metadata miri = true; gates the matrix
#   miri_matrix           compact JSON array of only the needed Miri suites
#   rtcheck               the standalone rt-check harness (path-depends on
#                         core/engine/windows-audio source contracts)
#   vad                   the C++ VAD driver host suites
#   app                   true when a windows-platform crate is in the test set
#   windows_pkgs          the windows-platform crates in pkgs; the app job's
#                         `-p` list, so a new windows-only crate needs no
#                         workflow edit
#   any                   true when any Windows test surface applies
#   linux_any             true when any Linux test surface applies
#   linux_test_features   pkg/feature csv for the portable test lanes
#   linux_lint_features   pkg/feature csv for clippy-linux
#   windows_lint_features pkg/feature csv for clippy-windows
#   windows_test_features pkg/feature csv for windows-platform test lanes
#
# Unknown paths conservatively select the full suite, as do root manifest,
# lockfile, toolchain and workflow/script changes. Documentation, repo-level
# assets and audio-hack-lab match current CI coverage: nothing runs for them
# unless a crate registers the path via `includes`.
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

root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"

list=""
if ! $all_mode; then
  list=$(mktemp)
  trap 'rm -f "$list"' EXIT
  if [ -n "$base" ]; then
    git diff --name-only -M "${base}...HEAD" > "$list"
  else
    cp "$files" "$list"
  fi
fi

py=python3
command -v python3 >/dev/null 2>&1 || py=python

all_flag=false
$all_mode && all_flag=true
"$py" - "$list" "$all_flag" "$output" <<'PY'
import fnmatch
import json
import os
import shutil
import subprocess
import sys

list_path, all_mode, output_path = sys.argv[1], sys.argv[2] == "true", sys.argv[3]


def fail(msg):
    print(f"detect-changes: {msg}", file=sys.stderr)
    sys.exit(2)


def split_csv(raw):
    if not raw:
        return []
    return [part.strip() for part in str(raw).split(",") if part.strip()]


cargo = shutil.which("cargo")
if cargo is None:
    home_cargo = os.path.join(os.path.expanduser("~"), ".cargo", "bin", "cargo")
    if os.path.isfile(home_cargo) or os.path.isfile(home_cargo + ".exe"):
        cargo = home_cargo
if cargo is None:
    fail("cargo not found on PATH or ~/.cargo/bin")

# --no-deps keeps the package set to workspace members and skips dependency
# resolution, so the call is offline and stays in the milliseconds range.
try:
    proc = subprocess.run(
        [cargo, "metadata", "--no-deps", "--format-version", "1"],
        capture_output=True, text=True, check=True)
except (OSError, subprocess.CalledProcessError) as exc:
    fail(f"cargo metadata failed: {exc}")
meta = json.loads(proc.stdout)
root = meta["workspace_root"]

crates = {}
for pkg in meta["packages"]:
    name = pkg["name"]
    ci = ((pkg.get("metadata") or {}).get("moiren") or {}).get("ci")
    if not isinstance(ci, dict):
        fail(f"{name}: missing [package.metadata.moiren.ci]")
    tier = ci.get("tier")
    if not isinstance(tier, int) or isinstance(tier, bool):
        fail(f"{name}: metadata moiren.ci.tier must be an integer")
    platform = ci.get("platform")
    if platform not in ("portable", "windows"):
        fail(f'{name}: metadata moiren.ci.platform must be "portable" or "windows"')
    declared = set(pkg.get("features") or {})
    ftest = split_csv(ci.get("features-test"))
    flint = split_csv(ci.get("features-lint"))
    for feat in ftest + flint:
        if feat not in declared:
            fail(f"{name}: metadata feature {feat!r} is not declared in [features]")
    miri = bool(ci.get("miri"))
    suites = ci.get("miri_suites") or []
    if miri and not suites:
        fail(f"{name}: miri = true but no [[package.metadata.moiren.ci.miri_suites]]")
    if suites and not miri:
        fail(f"{name}: miri_suites present but miri = false")
    rows = []
    for suite in suites:
        model = suite.get("model")
        if model not in ("stacked", "tree") or not suite.get("suite"):
            fail(f"{name}: each miri suite needs a name and model stacked|tree")
        rows.append({
            "package": name,
            "suite": suite["suite"],
            "model": model,
            "targets": suite.get("targets", ""),
            "filter": suite.get("filter", ""),
            "partition": suite.get("partition", ""),
        })
    includes = (ci.get("includes") or {}).get("paths") or []
    if not isinstance(includes, list):
        fail(f"{name}: includes.paths must be a list of repo-relative globs")
    crate_dir = os.path.dirname(pkg["manifest_path"])
    crates[name] = {
        "tier": tier,
        "platform": platform,
        "ftest": ftest,
        "flint": flint,
        "miri": miri,
        "suites": rows,
        "includes": includes,
        # Workspace-relative posix dir; changed paths compare against it.
        "dir": os.path.relpath(crate_dir, root).replace(os.sep, "/"),
        "deps": [],
    }
order = sorted(crates, key=lambda n: (crates[n]["tier"], n))

# Workspace-internal edges from the real manifests (normal + build + dev all
# count: any of them makes the dependents rebuild and re-test).
for pkg in meta["packages"]:
    for dep in pkg["dependencies"]:
        if dep["name"] in crates and dep["name"] != pkg["name"]:
            crates[pkg["name"]]["deps"].append(dep["name"])

full = all_mode
vad = False
rtcheck_path = False
touched = set()
impure = set()


def crate_of(path):
    best = None
    for name in order:
        crate_dir = crates[name]["dir"]
        if path.startswith(crate_dir + "/") and (best is None or len(crate_dir) > len(crates[best]["dir"])):
            best = name
    return best


def include_crates(path):
    # Every crate that registers the path counts: one repo path can feed
    # more than one crate (the pre-rendered strip icons serve both the
    # plugin host and the desktop shell).
    return [name for name in order
            if any(fnmatch.fnmatchcase(path, pattern)
                   for pattern in crates[name]["includes"])]


if not full:
    with open(list_path) as handle:
        for line in handle:
            f = line.strip()
            if not f:
                continue
            # Root manifest, lockfile, toolchain pin and workflow/script
            # changes re-run everything.
            if f in ("Cargo.toml", "Cargo.lock") or f.startswith(
                    ("rust-toolchain", ".github/workflows/", ".github/scripts/")):
                full = True
                break
            changed = crate_of(f)
            if changed is not None:
                touched.add(changed)
                rel = f[len(crates[changed]["dir"]) + 1:]
                # Test-only files keep the crate's own surface but do not fan
                # out; fixture data is consumed across crates, so it counts as
                # a real change.
                prunable = (
                    not rel.startswith("tests/fixtures/")
                    and (
                        rel.endswith(".md")
                        or (rel.endswith(".rs") and rel.startswith(
                            ("tests/", "examples/", "benches/")))
                    )
                )
                if not prunable:
                    impure.add(changed)
                continue
            included = include_crates(f)
            if included:
                touched.update(included)
                impure.update(included)
                if f.startswith("driver/vad/"):
                    # The C++ driver host suites; the Rust-side contract link
                    # to moiren-windows-audio comes from its `includes` above.
                    vad = True
                continue
            if f.startswith("driver/vad/"):
                # Fallback if the windows-audio `includes` registration is
                # ever dropped: the host suites still run, and the self-test
                # catches the missing crate link.
                vad = True
                continue
            if f.startswith("tools/rt-check/"):
                rtcheck_path = True
                continue
            # Documentation and non-build assets keep today's CI coverage.
            if (f.endswith(".md")
                    or f.startswith(("docs/", "assets/", "tools/audio-hack-lab/"))
                    or f in (".gitignore", ".gitattributes")
                    or f.startswith(("LICENSE", "PROVENANCE"))):
                continue
            # Anything unrecognized is treated as build-relevant: better a
            # full run than a silently skipped one.
            full = True
            break

if full:
    touched = set(crates)
    vad = True
    rtcheck_path = True
    test_only = {n: False for n in crates}
else:
    test_only = {n: (n in touched and n not in impure) for n in crates}
direct = {n: n in touched for n in crates}

# Transitive dependents in tier order (tiers increase along edges, so every
# dependency is resolved before its dependents). Test-only changes lint and
# test the crate itself without propagating.
closure = {}
for name in order:
    closure[name] = (direct[name] and not test_only[name]) or any(
        closure[dep] for dep in crates[name]["deps"])

pkgs = [n for n in order if closure[n] or direct[n]]
linux_pkgs = [n for n in pkgs if crates[n]["platform"] == "portable"]
lint = [n for n in order if direct[n]]
linux_lint = [n for n in lint if crates[n]["platform"] == "portable"]
miri_pkgs = [n for n in pkgs if crates[n]["miri"]]
# rt-check path-depends on core, engine and windows-audio sources; the
# windows-audio closure transitively covers the other two. Test-only changes
# below windows-audio leave the harness alone.
rtcheck = rtcheck_path or bool(closure.get("moiren-windows-audio"))
# Windows-only crates (the desktop GPUI stack) have no Linux lane; the app
# job runs exactly this list, so adding one needs no workflow edit.
windows_pkgs = [n for n in pkgs if crates[n]["platform"] == "windows"]
app = bool(windows_pkgs)
any_flag = bool(pkgs) or rtcheck
linux_any = bool(linux_pkgs) or rtcheck


def feature_csv(names, key):
    parts = [f"{name}/{feat}" for name in names for feat in crates[name][key]]
    return ",".join(parts)


linux_test_features = feature_csv(linux_pkgs, "ftest")
linux_lint_features = feature_csv(linux_lint, "flint")
windows_lint_features = feature_csv(lint, "flint")
windows_test_features = feature_csv(windows_pkgs, "ftest")

entries = [
    json.dumps(row, separators=(",", ":"))
    for name in miri_pkgs
    for row in crates[name]["suites"]
]
miri_matrix = "[" + ",".join(entries) + "]"


def join(names):
    return " ".join(names)


def flag(value):
    return "true" if value else "false"


lines = [
    f"pkgs={join(pkgs)}",
    f"linux_pkgs={join(linux_pkgs)}",
    f"lint_pkgs={join(lint)}",
    f"linux_lint_pkgs={join(linux_lint)}",
    f"miri_pkgs={join(miri_pkgs)}",
    f"miri_matrix={miri_matrix}",
    f"rtcheck={flag(rtcheck)}",
    f"vad={flag(vad)}",
    f"app={flag(app)}",
    f"any={flag(any_flag)}",
    f"linux_any={flag(linux_any)}",
    f"windows_pkgs={join(windows_pkgs)}",
    f"linux_test_features={linux_test_features}",
    f"linux_lint_features={linux_lint_features}",
    f"windows_lint_features={windows_lint_features}",
    f"windows_test_features={windows_test_features}",
]
if output_path == "/dev/stdout":
    print("\n".join(lines))
else:
    # Append mode matches the script's $GITHUB_OUTPUT contract.
    with open(output_path, "a") as handle:
        handle.write("\n".join(lines) + "\n")

print(
    f"detect-changes: full={flag(full)} pkgs=[{join(pkgs)}] "
    f"linux_pkgs=[{join(linux_pkgs)}] lint=[{join(lint)}] "
    f"linux_lint=[{join(linux_lint)}] miri=[{join(miri_pkgs)}] "
    f"miri_jobs={len(entries)} rtcheck={flag(rtcheck)} vad={flag(vad)} "
    f"app={flag(app)} windows=[{join(windows_pkgs)}] "
    f"any={flag(any_flag)} linux_any={flag(linux_any)}",
    file=sys.stderr)
PY
