#!/usr/bin/env python3
"""Generate THIRD-PARTY-LICENSES.txt for the Moiren release binary.

The file is derived, never hand-edited::

    python scripts/generate-third-party-licenses.py            # regenerate
    python scripts/generate-third-party-licenses.py --check    # fail on drift

Standard library only. The dependency set comes from a read-only
``cargo metadata --locked --format-version 1 --filter-platform <platform>``
(no compilation): the transitive closure of ``moiren-app``'s normal and build
edges for the Windows x64 target, excluding the workspace's own crates.
Dev-only dependencies are not shipped and are not listed.

Each package's exact version, SPDX expression, repository and license texts
are read from the local Cargo registry / git checkouts and from the
repository's ``vendor/`` directory, so nothing is paraphrased or invented.
License bodies that repeat across packages (the standard MIT, Apache-2.0, ...
texts) are printed once, while every package keeps its own copyright lines;
a license text that differs in any other way is printed in full. Bundled
third-party sources inside a package (for example the LAME tree under
``mp3lame-sys``) contribute their own COPYING/LICENSE files. The non-Cargo
assets Moiren distributes (the embedded Inter and Cascadia Mono fonts, the
Tabler icons) are
read from the repository and go through the same pipeline; the plugin ABI
declarations carry no upstream text and are described in prose.

The output never contains a local absolute path: the script fails if one
would leak into the generated text.

Requires Python 3.10+ and a Cargo toolchain able to run ``cargo metadata``
against this checkout (the lockfile must be up to date: ``--locked``).
"""

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
from bisect import bisect_right
from collections import Counter
from dataclasses import dataclass, field
from pathlib import Path

ROOT_PACKAGE = "moiren-app"
DEFAULT_PLATFORM = "x86_64-pc-windows-msvc"
DEFAULT_OUTPUT = "THIRD-PARTY-LICENSES.txt"
LINE_WIDTH = 100

# File names (prefix match, case-insensitive) treated as license texts.
LICENSE_FILE_PREFIXES = (
    "license", "licence", "copying", "unlicense", "ofl", "patents",
)
# Notice files are package-specific (Apache-2.0 section 4(d)) and always print
# in full under the package instead of joining a deduplicated text.
NOTICE_FILE_PREFIXES = ("notice",)
# Crate directories that never hold distributable third-party notices.
SKIP_DIRECTORIES = {
    ".git", "benches", "examples", "node_modules", "src", "target", "test",
    "tests",
}
BUNDLED_SEARCH_DEPTH = 2

# First phrase of a license body. Everything before it is the package's own
# header (title, copyright lines) and stays out of the deduplicated text.
# A marker only counts at the start of a line, so the short Apache notice
# ("Licensed under the Apache License, Version 2.0 ...") and in-text mentions
# of the GPL inside the LGPL/MPL documents do not split the text.
BODY_MARKERS: tuple[str, ...] = (
    "permission is hereby granted, free of charge, to any person obtaining a copy",
    "apache license version 2.0",
    "redistribution and use in source and binary forms",
    "permission to use, copy, modify, and/or distribute this software for any",
    "mozilla public license version 2.0",
    "mozilla public license, version 2.0",
    "gnu lesser general public license",
    "gnu library general public license",
    "gnu general public license",
    "sil open font license version 1.1",
    "sil open font license, version 1.1",
    "boost software license - version 1.0",
    "this is free and unencumbered software released into the public domain",
    "unicode license v3",
    "unicode, inc. license agreement",
    "creative commons",
    "this software is provided 'as-is', without any express or implied warranty",
    "python software foundation license",
    "psf license agreement",
    "openssl license",
    "historical permission notice and disclaimer",
)
# A second GPL/LGPL section inside one document only counts when it is the
# full license text (the GPL is never shorter than this), not a mention.
FULL_GPL_MIN_CHARS = 8000

# SPDX ids grouped by obligation. Alternatives joined by OR are honoured: an
# expression is permissive when one of its alternatives is permissive.
PERMISSIVE = {
    "0BSD", "Apache-1.1", "Apache-2.0", "BSD-1-Clause", "BSD-2-Clause",
    "BSD-3-Clause", "BSD-4-Clause", "BSL-1.0", "BlueOak-1.0.0", "CC0-1.0",
    "CC-BY-4.0", "CDLA-Permissive-2.0", "HPND", "HPND-sell-variant", "ICU",
    "ISC", "MIT", "MIT-0", "MIT-advertising", "NCSA", "OFL-1.1", "OpenSSL",
    "PSF-2.0", "SSLeay", "Unicode-3.0", "Unicode-DFS-2016", "Unicode-DFS-2015",
    "Unlicense", "WTFPL", "X11", "Zlib", "libpng-1.6.0", "libpng-2.0",
}
WEAK_COPYLEFT = {
    "CDDL-1.0", "CDDL-1.1", "CPL-1.0", "EPL-1.0", "EPL-2.0", "EUPL-1.2",
    "LGPL-2.0", "LGPL-2.0-only", "LGPL-2.0-or-later", "LGPL-2.1",
    "LGPL-2.1-only", "LGPL-2.1-or-later", "LGPL-3.0", "LGPL-3.0-only",
    "LGPL-3.0-or-later", "MPL-1.0", "MPL-1.1", "MPL-2.0", "RPL-1.5",
}
COPYLEFT = {
    "AGPL-3.0", "AGPL-3.0-only", "AGPL-3.0-or-later", "CC-BY-SA-3.0",
    "CC-BY-SA-4.0", "GPL-2.0", "GPL-2.0-only", "GPL-2.0-or-later", "GPL-3.0",
    "GPL-3.0-only", "GPL-3.0-or-later", "OSL-3.0",
}
CATEGORY_ORDER = {"copyleft": 0, "weak-copyleft": 1, "other": 2, "permissive": 3}
CATEGORY_LABEL = {
    "copyleft": "copyleft",
    "weak-copyleft": "weak-copyleft",
    "other": "non-standard",
    "permissive": "permissive",
}

# A copyright notice: "Copyright (c) <holder>", "Copyright <year>", the ©
# sigil or a bracketed placeholder. A line-wrapped sentence that merely
# starts with the word ("COPYRIGHT HOLDERS BE LIABLE") stays part of the
# license.
COPYRIGHT_LINE = re.compile(
    r"^\W*(copyright\s*(\(c\)|©)\s*\S|copyright\s+(?:19|20)\d{2}"
    r"|©\s*(?:19|20)\d{2}|\(c\)\s*(?:19|20)\d{2}|copyright\s*[\[{])",
    re.IGNORECASE,
)
RULE_LINE = re.compile(r"^[\-\=_*~# ]*$")
APPENDIX_LINE = re.compile(r"^\W*appendix\b", re.IGNORECASE)

# Non-Cargo assets distributed with Moiren, read from the repository through
# the same pipeline as Cargo packages.
ASSET_PACKAGES = (
    {
        "name": "Inter (embedded font)",
        "version": "3.019",
        "license": "OFL-1.1",
        "repository": "https://github.com/rsms/inter",
        "directory": "crates/moiren-app/assets/fonts",
        "files": ("OFL-Inter.txt",),
        "notes": (
            "crates/moiren-app/assets/fonts/Inter.ttf, the unmodified Inter"
            " variable font (git-0a5106e0b; provenance in the README.md beside"
            " it) embedded in the application and registered with the text system."
        ),
    },
    {
        "name": "Cascadia Mono (embedded font)",
        "version": "2102.025",
        "license": "OFL-1.1",
        "repository": "https://github.com/microsoft/cascadia-code",
        "directory": "crates/moiren-app/assets/fonts",
        "files": ("OFL-CascadiaCode.txt",),
        "notes": (
            "crates/moiren-app/assets/fonts/CascadiaMono.ttf, the unmodified"
            " Cascadia Mono variable font from the Windows 11 font distribution"
            " (Reserved Font Name Cascadia Code; provenance in the README.md"
            " beside it), embedded for the mono readouts so their digit columns"
            " do not depend on the installed system fonts."
        ),
    },
    {
        "name": "Tabler Icons (embedded SVG icons)",
        "version": "3.49.0",
        "license": "MIT",
        "repository": "https://github.com/tabler/tabler-icons",
        "directory": "crates/moiren-app/assets/icons",
        "files": ("LICENSE.tabler.txt",),
        "notes": (
            "The functional SVG icons under crates/moiren-app/assets/icons"
            " (provenance ledger: manifest.json beside them)."
        ),
    },
)

# Prose for interfaces whose upstream text is not distributed with Moiren.
ABI_SECTION = """\
Plugin ABI declarations (crates/moiren-plugins)
------------------------------------------------------

Moiren loads CLAP, VST2 and VST3 plugins through their published binary
interfaces. Only interface constants, structure layouts and vtable
declarations are transcribed into Rust; no third-party SDK source code is
compiled into, or distributed with, Moiren. The licensing notes at the top of
crates/moiren-plugins/src/lib.rs are the authority for this section.

CLAP (CLear Audio Plugin) - https://github.com/free-audio/clap
  The interface headers (include/clap, mirrored by crates/moiren-plugins/src/clap)
  are published under the MIT License, Copyright (c) 2021 Alexandre BIQUE;
  the MIT text in Part 3 applies.

VST3 (Steinberg VST3 SDK pluginterfaces)
  - https://github.com/steinbergmedia/vst3sdk
  The pluginterfaces headers (mirrored by crates/moiren-plugins/src/vst3) are
  dual-licensed under GPLv3 and the Steinberg VST3 Proprietary Software
  License Agreement. Only the published binary interface constants and
  layouts are reproduced, which is the same approach as other independent
  hosts; none of the SDK ships with Moiren. VST is a trademark of Steinberg
  Media Technologies GmbH.

VST2 (legacy Steinberg VST2 interface)
  The VST2 SDK is no longer distributed by Steinberg. The AEffect structure
  and VSTPluginMain entry point mirrored in crates/moiren-plugins/src/vst2
  are the public, widely documented binary interface that existing plugins
  were built against, re-derived from the published specification; no SDK
  source code is included.
"""


# --- data model -------------------------------------------------------------


@dataclass
class LicenseFile:
    """One license file of a package, split into header copyright and body."""

    file_name: str
    label: str  # where the file sits, without any absolute path
    text: str
    copyright_lines: list[str]
    body: str | None  # None for notice files (printed whole)
    is_notice: bool


@dataclass
class Package:
    name: str
    version: str
    license: str
    repository: str
    authors: list[str]
    source: str
    scope: str
    directory: Path | None
    explicit_files: tuple[str, ...] = ()
    notes: str = ""
    lookup_parents: bool = False
    files: list[LicenseFile] = field(default_factory=list)

    @property
    def spdx_tokens(self) -> list[str]:
        return spdx_tokens(self.license)

    @property
    def category(self) -> str:
        return categorize(self.license)

    @property
    def display(self) -> str:
        return f"{self.name} {self.version}"


@dataclass
class LicenseText:
    """A deduplicated license body shared by one or more license files."""

    label: str
    body: str
    representative: str
    users: list[str] = field(default_factory=list)
    number: int = 0
    variant: int = 0


# --- SPDX helpers -----------------------------------------------------------


def normalize(text: str) -> str:
    text = text.replace("\ufeff", "")
    for curly, straight in (("’", "'"), ("‘", "'"), ("“", '"'), ("”", '"')):
        text = text.replace(curly, straight)
    return re.sub(r"\s+", " ", text).strip().lower()


def text_key(body: str) -> str:
    """Comparison key of a license body.

    Two files are the same license when they agree on everything except
    copyright-notice lines, decorative rules, bracket styles, the URL scheme,
    a trailing full stop and a trailing "how to apply" appendix.
    """
    kept = []
    for line in body.split("\n"):
        if APPENDIX_LINE.match(line):
            break
        if line.strip() and not COPYRIGHT_LINE.match(line) and not RULE_LINE.match(line):
            kept.append(line)
    key = normalize("\n".join(kept))
    key = re.sub(r"https?://", "http://", key)
    key = re.sub(r"licenses/license-2\.0\b", "licenses/", key)
    key = re.sub(r"\bend of terms and conditions\b", "", key)
    key = re.sub(r"[\[\]\(\)\{\},;:]", "", key)
    return key.rstrip(" .")


def spdx_tokens(expression: str) -> list[str]:
    """SPDX ids of an expression, without parentheses or WITH exceptions."""
    expression = re.sub(r"\bWITH\s+[A-Za-z0-9.\-]+", "", expression)
    expression = expression.replace("(", " ").replace(")", " ")
    # Older manifests spell "MIT OR Apache-2.0" as "MIT/Apache-2.0".
    expression = re.sub(r"\s*/\s*", " OR ", expression)
    return sorted({
        token for token in re.split(r"\s+(?:OR|AND)\s+", expression.strip())
        if token and token.upper() not in {"OR", "AND"}
    })


def categorize(expression: str) -> str:
    expression = expression.strip()
    if not expression or expression.upper() == "NONE":
        return "other"
    expression = re.sub(r"\s*/\s*", " OR ", expression.replace("(", " ").replace(")", " "))
    evaluated = []
    for alternative in re.split(r"\s+OR\s+", expression):
        tokens = spdx_tokens(alternative)
        if tokens and all(token in PERMISSIVE for token in tokens):
            evaluated.append("permissive")
        elif any(token in COPYLEFT for token in tokens):
            evaluated.append("copyleft")
        elif any(token in WEAK_COPYLEFT for token in tokens):
            evaluated.append("weak-copyleft")
        else:
            evaluated.append("other")
    if "permissive" in evaluated:
        return "permissive"
    return min(evaluated, key=lambda category: CATEGORY_ORDER[category])


def license_display(expression: str) -> str:
    category = categorize(expression)
    text = expression or "(none declared)"
    return text if category == "permissive" else f"{text} [{CATEGORY_LABEL[category]}]"


# --- license files ----------------------------------------------------------


def _scan(lines: list[str]) -> tuple[list[str], list[int], str]:
    """(normalized lines, start offset of each line, joined text)."""
    normalized = [normalize(line) for line in lines]
    offsets: list[int] = []
    position = 0
    for line in normalized:
        offsets.append(position)
        position += len(line) + 1
    return normalized, offsets, " ".join(normalized)


def _marker_positions(lines: list[str]) -> tuple[tuple[int, str], ...]:
    """(offset, marker) of every body marker that starts a line, in order."""
    _normalized, offsets, joined = _scan(lines)
    line_starts = set(offsets)
    positions = []
    for marker in BODY_MARKERS:
        positions.extend(
            (match.start(), marker) for match in re.finditer(re.escape(marker), joined)
            if match.start() in line_starts
        )
    return tuple(sorted(positions))


def body_start(lines: list[str]) -> int | None:
    """First license-body line, or None without a known marker."""
    _normalized, offsets, joined = _scan(lines)
    positions = _marker_positions(lines)
    if not positions:
        return None
    return bisect_right(offsets, positions[0][0]) - 1


def label_from_text(text: str) -> str:
    """SPDX-style names of the licenses a file contains, in order of appearance."""
    lines = text.split("\n")
    joined = " ".join(normalize(line) for line in lines)
    # Documents that embed an MIT-style grant or mention the GPL but are one
    # license throughout are named directly.
    if "unicode license v3" in joined:
        return "Unicode-3.0"
    if "unicode, inc. license agreement" in joined:
        return "Unicode-DFS-2016"
    if "sil open font license" in joined:
        return "OFL-1.1"
    if "this is free and unencumbered software released into the public domain" in joined:
        return "Unlicense"
    if "boost software license" in joined:
        return "BSL-1.0"
    if "python software foundation license" in joined or "psf license agreement" in joined:
        return "PSF-2.0"
    if "openssl license" in joined:
        return "OpenSSL"
    positions = _marker_positions(lines)
    if not positions:
        return ""
    labels: list[str] = []
    for index, (start, marker) in enumerate(positions):
        end = positions[index + 1][0] if index + 1 < len(positions) else len(joined)
        window = joined[start:end]
        if marker.startswith(("gnu lesser", "gnu library", "gnu general public")) and (
            index > 0 and len(window) < FULL_GPL_MIN_CHARS
        ):
            continue  # a mention of the GPL inside another document
        label = _classify_section(marker, window, joined)
        if label and label not in labels:
            labels.append(label)
    return " + ".join(labels)


def _classify_section(marker: str, window: str, whole: str) -> str:
    head = window[:700]
    if marker.startswith("permission is hereby granted"):
        return "MIT-0" if "subject to the following conditions" not in window else "MIT"
    if marker.startswith("apache license"):
        return "Apache-2.0" if "version 2.0" in head else "Apache-1.1"
    if marker.startswith("redistribution and use"):
        if "advertising materials" in head:
            return "BSD-4-Clause"
        return "BSD-3-Clause" if "neither the name" in window else "BSD-2-Clause"
    if marker.startswith("permission to use, copy, modify"):
        return "ISC" if "provided that the above copyright notice and this permission notice appear" in window else "0BSD"
    if marker.startswith("mozilla public license"):
        return "MPL-2.0" if "version 2.0" in head else "MPL-1.1"
    if marker.startswith(("gnu lesser", "gnu library")):
        if "version 3" in head:
            return "LGPL-3.0"
        return "LGPL-2.1" if "version 2.1" in head else "LGPL-2.0"
    if marker.startswith("gnu general public license"):
        if "version 3" in head:
            return "GPL-3.0"
        return "GPL-2.0" if "version 2" in head else "GPL-1.0"
    if marker.startswith("sil open font license"):
        return "OFL-1.1"
    if marker.startswith("boost software license"):
        return "BSL-1.0"
    if marker.startswith("this is free and unencumbered"):
        return "Unlicense"
    if marker.startswith("creative commons"):
        if "cc0 1.0" in whole or "commons zero" in whole:
            return "CC0-1.0"
        if "attribution-sharealike 4.0" in whole:
            return "CC-BY-SA-4.0"
        if "attribution-sharealike 3.0" in whole:
            return "CC-BY-SA-3.0"
        if "attribution 4.0" in whole:
            return "CC-BY-4.0"
        if "attribution 3.0" in whole:
            return "CC-BY-3.0"
        return "CC"
    if marker.startswith("this software is provided"):
        return "Zlib"
    if marker.startswith(("python software foundation", "psf license")):
        return "PSF-2.0"
    if marker.startswith("openssl license"):
        return "OpenSSL"
    if marker.startswith("historical permission notice"):
        return "HPND"
    return ""


def read_text(path: Path) -> str | None:
    """UTF-8 text with a binary-file guard; None for files that are not text."""
    try:
        raw = path.read_bytes()
    except OSError:
        return None
    if b"\x00" in raw[:4096]:
        return None
    return raw.decode("utf-8", errors="replace")


def load_license_file(path: Path, label: str, is_notice: bool) -> LicenseFile | None:
    text = read_text(path)
    if text is None:
        return None
    text = text.replace("\r\n", "\n").replace("\r", "\n")
    if is_notice:
        return LicenseFile(path.name, label, text.strip("\n"), [], None, True)
    lines = text.split("\n")
    start = body_start(lines)
    if start is not None and start > 0:
        # Keep a decorative rule line attached to the title it underlines.
        previous = lines[start - 1].strip()
        if previous and set(previous) <= set("-=_*~"):
            start -= 1
    header = lines if start is None else lines[:start]
    copyright_lines = [line.strip() for line in header if COPYRIGHT_LINE.match(line)]
    body = "\n".join(lines if start is None else lines[start:]).strip("\n").rstrip()
    return LicenseFile(path.name, label, text, copyright_lines, body, False)


def discover_license_files(package: Package) -> list[tuple[Path, str, bool]]:
    """(path, label, is_notice) for a package.

    The package directory is scanned for its own license files and, two levels
    deep, for COPYING/LICENSE files of third-party sources bundled inside it
    (``mp3lame-sys`` ships the LAME tree, for instance). Crate source, test
    and example directories are skipped. Registry and git packages with no
    license file at all fall back to the checkout root, which may sit above a
    workspace member; vendored and repository assets never leave their own
    directory, where a parent LICENSE would be Moiren's own.
    """
    directory = package.directory
    if directory is None or not directory.is_dir():
        return []
    found: dict[str, tuple[Path, int, bool]] = {}

    def scan(level: Path, prefix: str, depth: int) -> None:
        for entry in sorted(level.iterdir(), key=lambda item: item.name.lower()):
            lowered = entry.name.lower()
            if entry.is_file():
                is_notice = lowered.startswith(NOTICE_FILE_PREFIXES)
                if is_notice or lowered.startswith(LICENSE_FILE_PREFIXES):
                    found.setdefault(prefix + entry.name, (entry, depth, is_notice))
            elif (
                entry.is_dir()
                and depth < BUNDLED_SEARCH_DEPTH
                and lowered not in SKIP_DIRECTORIES
                and not lowered.startswith(".")
            ):
                scan(entry, f"{prefix}{entry.name}/", depth + 1)

    scan(directory, "", 0)
    if not found and package.lookup_parents:
        current = directory
        for depth in range(1, 4):
            if (current / ".git").exists() or (current / ".cargo-ok").exists():
                break
            if current.parent == current:
                break
            current = current.parent
            for entry in sorted(current.iterdir(), key=lambda item: item.name.lower()):
                lowered = entry.name.lower()
                is_notice = lowered.startswith(NOTICE_FILE_PREFIXES)
                if entry.is_file() and (is_notice or lowered.startswith(LICENSE_FILE_PREFIXES)):
                    found.setdefault(f"{'../' * depth}{entry.name} (checkout root)", (entry, depth, is_notice))
            if found:
                break
    for name in package.explicit_files:
        path = directory / name
        if path.is_file():
            found.setdefault(name, (path, 0, path.name.lower().startswith(NOTICE_FILE_PREFIXES)))
    return [
        (path, label, is_notice)
        for label, (path, _depth, is_notice) in sorted(
            found.items(), key=lambda item: (item[1][1], item[1][2], item[0].lower())
        )
    ]


# --- cargo metadata ---------------------------------------------------------


def run_metadata(root: Path, cargo: str, platform: str) -> dict:
    command = [
        cargo, "metadata", "--locked", "--format-version", "1",
        "--filter-platform", platform, "--manifest-path", str(root / "Cargo.toml"),
    ]
    try:
        completed = subprocess.run(
            command, capture_output=True, text=True, encoding="utf-8", check=False,
        )
    except OSError as error:
        raise SystemExit(f"cannot run {cargo}: {error}") from error
    if completed.returncode != 0:
        raise SystemExit(
            f"cargo metadata failed ({completed.returncode}):\n{completed.stderr.strip()}"
        )
    return json.loads(completed.stdout)


def dependency_closure(metadata: dict, root_name: str) -> tuple[dict[str, dict], dict[str, str]]:
    """(packages by id, non-member package id -> "runtime" | "build").

    Pass 1 follows normal edges only (what the binary links). Pass 2 follows
    build edges out of that set and every non-dev edge beyond it, so build
    scripts and proc-macro support are labelled as such. Dev edges are never
    followed.
    """
    members = set(metadata["workspace_members"])
    packages = {package["id"]: package for package in metadata["packages"]}
    nodes = {node["id"]: node for node in metadata["resolve"]["nodes"]}
    roots = [
        package_id for package_id, package in packages.items()
        if package_id in members and package["name"] == root_name
    ]
    if len(roots) != 1:
        raise SystemExit(
            f"expected exactly one workspace package named {root_name!r}, found {len(roots)}"
        )
    edges: dict[str, list[tuple[str, str | None]]] = {}
    for node_id, node in nodes.items():
        adjacency = []
        for dep in node["deps"]:
            for kind in dep.get("dep_kinds", []):
                if kind.get("kind") != "dev":
                    adjacency.append((dep["pkg"], kind.get("kind")))
        edges[node_id] = adjacency

    reached: dict[str, str] = {}
    stack, seen = [roots[0]], {roots[0]}
    while stack:
        for target, kind in edges.get(stack.pop(), []):
            if kind == "build" or target in seen:
                continue
            seen.add(target)
            stack.append(target)
            if target not in members:
                reached[target] = "runtime"
    pending = [
        target for seed in seen for target, kind in edges.get(seed, []) if kind == "build"
    ]
    while pending:
        current = pending.pop()
        if current in members or current in reached:
            continue
        reached[current] = "build"
        pending.extend(target for target, _ in edges.get(current, []))
    return packages, reached


def source_description(package_id: str, source: str | None, members: set[str], root: Path, directory: Path | None) -> str:
    """Human-readable provenance of a package without any local path."""
    if source is None:
        if package_id in members:
            return "workspace"
        if directory is not None:
            try:
                relative = directory.resolve().relative_to(root)
            except ValueError:
                return "path dependency outside this repository"
            return f"vendored: {relative.as_posix()}"
        return "path dependency"
    if source.startswith("registry+"):
        return "crates.io" if "crates.io" in source else source[len("registry+"):]
    if source.startswith("git+"):
        url, _, commit = source[len("git+"):].partition("#")
        url = url.split("?", 1)[0]
        return f"git+{url} ({commit[:12]})" if commit else f"git+{url}"
    return source


def collect_packages(metadata: dict, scopes: dict[str, str], root: Path) -> list[Package]:
    members = set(metadata["workspace_members"])
    by_id = {package["id"]: package for package in metadata["packages"]}
    result: list[Package] = []
    for package_id, scope in scopes.items():
        package = by_id[package_id]
        directory = Path(package["manifest_path"]).parent
        result.append(Package(
            name=package["name"],
            version=package["version"],
            license=package.get("license") or "",
            repository=package.get("repository") or "",
            authors=list(package.get("authors") or []),
            source=source_description(package_id, package.get("source"), members, root, directory),
            scope=scope,
            directory=directory,
            explicit_files=(package["license_file"],) if package.get("license_file") else (),
            lookup_parents=bool(package.get("source")),
        ))
    for asset in ASSET_PACKAGES:
        result.append(Package(
            name=asset["name"],
            version=asset["version"],
            license=asset["license"],
            repository=asset["repository"],
            authors=[],
            source=f"repository asset: {asset['directory']}",
            scope="runtime",
            directory=root / asset["directory"],
            explicit_files=asset["files"],
            notes=asset["notes"],
        ))
    result.sort(key=lambda package: (package.name.lower(), package.version))
    return result


# --- license texts ----------------------------------------------------------


def fallback_label(users: list[Package]) -> str:
    """Label for a text no marker recognizes: what the packages declare."""
    tokens: Counter[str] = Counter()
    for package in users:
        tokens.update(package.spdx_tokens)
    if not tokens:
        return "Undeclared"
    best = tokens.most_common()
    top = best[0][1]
    return " / ".join(sorted(token for token, count in best if count == top)) + " (declared)"


def assign_license_texts(packages: list[Package]) -> tuple[list[LicenseText], dict[int, LicenseText]]:
    """Deduplicate license bodies; returns (texts, id(license file) -> text)."""
    groups: dict[str, tuple[LicenseText, list[Package]]] = {}
    order: list[str] = []
    references: dict[int, LicenseText] = {}
    for package in packages:
        seen_keys: set[str] = set()
        for path, label, is_notice in discover_license_files(package):
            license_file = load_license_file(path, label, is_notice)
            if license_file is None:
                continue
            package.files.append(license_file)
            if license_file.is_notice:
                continue
            key = text_key(license_file.body or "")
            if not key or key in seen_keys:
                continue
            seen_keys.add(key)
            if key not in groups:
                groups[key] = (LicenseText("", license_file.body or "", ""), [])
                order.append(key)
            text, users = groups[key]
            users.append(package)
            # Prefer the most complete copy (appendix included) as the printed one.
            if len(license_file.body or "") > len(text.body):
                text.body = license_file.body or ""
                text.representative = f"{package.display} ({label})"
            elif not text.representative:
                text.representative = f"{package.display} ({label})"
            references[id(license_file)] = text
    texts: list[LicenseText] = []
    for key in order:
        text, users = groups[key]
        text.label = label_from_text(text.body) or fallback_label(users)
        text.users = [package.display for package in users]
        texts.append(text)
    texts.sort(key=lambda text: (text.label.lower(), -len(text.users), text.representative))
    seen: Counter[str] = Counter()
    for number, text in enumerate(texts, start=1):
        text.number = number
        seen[text.label] += 1
        text.variant = seen[text.label]
    return texts, references


# --- rendering --------------------------------------------------------------


def rule(char: str = "-", width: int = LINE_WIDTH) -> str:
    return char * width


def table(headers: list[str], rows: list[list[str]], cap: int = 72) -> str:
    widths = [
        min(max(len(row[index]) for row in rows + [headers]), cap)
        for index in range(len(headers))
    ]

    def fmt(cells: list[str]) -> str:
        return "  ".join(cell.ljust(width) for cell, width in zip(cells, widths)).rstrip()

    return "\n".join(
        [fmt(headers), rule("-", sum(widths) + 2 * (len(widths) - 1)), *(fmt(row) for row in rows)]
    )


def indent(text: str, prefix: str) -> str:
    return "\n".join(prefix + line if line else line for line in text.split("\n"))


def text_title(text: LicenseText) -> str:
    return text.label if text.variant == 1 else f"{text.label} (variant {text.variant})"


def render(packages: list[Package], texts: list[LicenseText], references: dict[int, LicenseText], platform: str) -> str:
    out: list[str] = []
    cargo_packages = [package for package in packages if not package.notes]
    runtime_count = sum(1 for package in cargo_packages if package.scope == "runtime")
    build_count = len(cargo_packages) - runtime_count
    without_files = [package for package in packages if not package.files]

    out += [
        "THIRD-PARTY LICENSES AND NOTICES for Moiren",
        rule("="),
        "",
        "Generated by scripts/generate-third-party-licenses.py from Cargo.lock through",
        f"`cargo metadata --locked --format-version 1 --filter-platform {platform}`.",
        "Do not edit by hand; regenerate with",
        "  python scripts/generate-third-party-licenses.py",
        "and verify with `--check`, which fails when the file drifts from the lockfile.",
        "",
        "Scope",
        rule(),
        "Parts 1-3 cover every third-party Cargo package in the transitive closure of the",
        f"`{ROOT_PACKAGE}` release binary's normal and build dependency edges for the",
        f"{platform} target: {runtime_count} packages reached through normal edges (linked",
        "into the application or run as proc macros) and",
        f"{build_count} build-only packages (build scripts and their support, compiled during",
        "the build and not linked into the binary).",
        "The workspace's own crates (the `moiren-*` packages, all MIT-licensed; see",
        "LICENSE.txt) are excluded. Dev-only dependencies are not shipped and not listed.",
        "Part 2 also carries the COPYING/LICENSE files of third-party sources bundled",
        "inside a package (listed with their sub-directory).",
        "Part 4 covers the non-Cargo assets Moiren distributes and the plugin ABI",
        "declarations. Every license text below is reproduced verbatim from the package",
        "source in the local Cargo registry or git checkout, or from this repository.",
        "",
    ]
    if without_files:
        out += [
            f"{len(without_files)} package(s) ship no license file in their published source;",
            "for them only the declared SPDX expression and the upstream repository can be",
            "listed (their license texts, when standard, are still printed in Part 3 from",
            "other packages):",
            ", ".join(package.display for package in without_files) + ".",
            "",
        ]

    # Summary by license expression, strongest obligations first.
    by_license: Counter[str] = Counter(package.license or "(none declared)" for package in packages)
    summary_rows = [
        [expression, CATEGORY_LABEL[categorize(expression)], str(count)]
        for expression, count in sorted(
            by_license.items(),
            key=lambda item: (CATEGORY_ORDER[categorize(item[0])], -item[1], item[0]),
        )
    ]
    out += [
        f"Summary by declared license expression ({len(packages)} entries, including the Part 4 assets):",
        table(["license expression", "obligations", "packages"], summary_rows),
        "",
    ]

    # --- Part 1: package index ---------------------------------------------
    out += ["Part 1 - Package index", rule("="), ""]
    rows = [
        [package.display, license_display(package.license), package.scope, package.source]
        for package in packages
    ]
    out += [table(["package", "license", "scope", "source"], rows), ""]
    flagged = [package for package in packages if package.category != "permissive"]
    out += ["Packages under weak-copyleft, copyleft or non-standard terms:"]
    out += [f"  {package.display} - {license_display(package.license)}" for package in flagged]
    out += ["  (none)"] if not flagged else []
    bundled = [
        f"  {package.display} - {license_file.label} ({text_title(references[id(license_file)])})"
        for package in packages for license_file in package.files
        if not license_file.is_notice and id(license_file) in references and "/" in license_file.label
    ]
    if bundled:
        out += [
            "",
            "Third-party sources bundled inside a package (own license file shipped):",
            *bundled,
        ]
    out.append("")

    # --- Part 2: per-package notices ----------------------------------------
    out += [
        "Part 2 - Copyright notices per package",
        rule("="),
        "",
        "Each entry keeps the package's own copyright lines; the license body",
        "itself is shared and printed once in Part 3 under the referenced text",
        "number. Notice files (Apache-2.0 section 4(d)) print in full here.",
        "",
    ]
    for package in packages:
        out += [package.display, rule("-")]
        if package.notes:
            out.append(f"  Files:    {package.notes}")
        out.append(f"  License:  {license_display(package.license)}")
        if package.repository:
            out.append(f"  Upstream: {package.repository}")
        if package.source != "crates.io":
            out.append(f"  Source:   {package.source}")
        copyrights = list(dict.fromkeys(
            line for license_file in package.files for line in license_file.copyright_lines
        ))
        if copyrights:
            out.extend(f"  Copyright: {line}" for line in copyrights)
        else:
            authors = "; ".join(package.authors)
            suffix = f"; authors per Cargo.toml: {authors}" if authors else ""
            out.append(f"  Copyright: no copyright line in the shipped license file{suffix}")
        for license_file in package.files:
            if license_file.is_notice:
                out.append(f"  Notice file {license_file.label} (full text):")
                out.append(indent(license_file.text, "    "))
            else:
                text = references.get(id(license_file))
                pointer = f"Part 3, text {text.number} ({text_title(text)})" if text else "empty"
                out.append(f"  License file {license_file.label}: {pointer}")
        if not package.files:
            out.append("  License file: none shipped in the published package source")
        out.append("")

    # --- Part 3: license texts ----------------------------------------------
    out += [
        "Part 3 - License texts",
        rule("="),
        "",
        "One entry per distinct license body. Copies that differ only in their",
        "copyright lines, decorative rules, bracket styles, URL scheme or a",
        "trailing full stop share one entry, printed from the most complete",
        "copy; any other difference gets its own entry so nothing is",
        "paraphrased. The title names the license(s) the text contains.",
        "",
    ]
    for text in texts:
        out += [
            f"Text {text.number}: {text_title(text)}",
            rule("-"),
            f"Applies to {len(text.users)} license file(s); copy taken from {text.representative}.",
            "",
            text.body,
            "",
        ]

    # --- Part 4: non-Cargo assets -------------------------------------------
    out += [
        "Part 4 - Non-Cargo assets and plugin ABI declarations",
        rule("="),
        "",
        "The Inter and Cascadia Mono fonts and the Tabler icons are listed in",
        "Parts 1-3 like Cargo packages (source: repository asset).",
        "",
        ABI_SECTION.rstrip("\n"),
        "",
    ]
    return "\n".join(out)


# --- safety -----------------------------------------------------------------


def guard_no_local_paths(text: str) -> None:
    """Refuse to emit anything that identifies the generating machine."""
    home = Path.home()
    needles = {str(home), home.as_posix()}
    patterns = (
        re.compile(r"[A-Za-z]:\\Users\\", re.IGNORECASE),
        re.compile(r"[A-Za-z]:/Users/", re.IGNORECASE),
        re.compile(r"(?<![\w/])/home/[\w.-]+/"),
        re.compile(r"(?<![\w/])/Users/[\w.-]+/"),
    )
    leaks = [needle for needle in needles if len(needle) > 3 and needle in text]
    leaks += [pattern.pattern for pattern in patterns if pattern.search(text)]
    if leaks:
        raise SystemExit(
            "refusing to write: the generated text would leak a local path ("
            + ", ".join(sorted(set(leaks)))
            + ")"
        )


# --- entry point ------------------------------------------------------------


def generate(root: Path, cargo: str, platform: str) -> str:
    metadata = run_metadata(root, cargo, platform)
    _packages, scopes = dependency_closure(metadata, ROOT_PACKAGE)
    packages = collect_packages(metadata, scopes, root)
    texts, references = assign_license_texts(packages)
    return render(packages, texts, references, platform)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n", 1)[0])
    parser.add_argument("--check", action="store_true", help="verify the committed file matches the lockfile; exit 1 on drift")
    parser.add_argument("--output", type=Path, default=None, help=f"output file (default: <repo>/{DEFAULT_OUTPUT})")
    parser.add_argument("--platform", default=DEFAULT_PLATFORM, help=f"cargo target triple used to filter the graph (default: {DEFAULT_PLATFORM})")
    parser.add_argument("--cargo", default=os.environ.get("CARGO", "cargo"), help="cargo executable (default: $CARGO or cargo)")
    args = parser.parse_args(argv)

    root = Path(__file__).resolve().parent.parent
    output = args.output or (root / DEFAULT_OUTPUT)
    generated = generate(root, args.cargo, args.platform)
    if not generated.endswith("\n"):
        generated += "\n"
    guard_no_local_paths(generated)

    if args.check:
        try:
            current = output.read_text(encoding="utf-8")
        except OSError as error:
            print(f"{output.name}: cannot read ({error}); run without --check to generate it", file=sys.stderr)
            return 1
        if current != generated:
            print(f"{output.name} is out of date with Cargo.lock; regenerate it with", file=sys.stderr)
            print(f"  python scripts/{Path(__file__).name}", file=sys.stderr)
            return 1
        print(f"{output.name} is up to date ({generated.count(chr(10))} lines).")
        return 0
    output.write_text(generated, encoding="utf-8", newline="\n")
    print(f"wrote {output.name} ({generated.count(chr(10))} lines)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
