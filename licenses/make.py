#!/usr/bin/env python3
"""Writes THIRD-PARTY-LICENSES.txt: the licences of what mogaki.exe is built from.

Run it after a change to the program's libraries (Cargo.toml or Cargo.lock) or to the GUI's font:

    python3 licenses/make.py            writes the file
    python3 licenses/make.py --check    says whether the file is up to date, and changes nothing

The list covers the libraries that go into the Windows program, not those that only help to build it. Their
texts are read from the sources that cargo has downloaded. What a library's package lacks is in this folder, from
the repository of that version, and KEPT names the versions. The script stops at another version of such a library,
and at a library that has no text in either place.
"""
import collections, json, pathlib, re, subprocess, sys

HERE = pathlib.Path(__file__).resolve().parent
APP = HERE.parent
OUT = APP / "THIRD-PARTY-LICENSES.txt"
TARGET = "x86_64-pc-windows-msvc"
RULE = "=" * 100

# The texts in this folder: the licence and the versions of the libraries that each is for. Before a new version is
# written here, its text has to be looked at again. For Slint that is its REUSE.toml, which names the parts by others.
KEPT = {
    "accesskit.txt": ("MIT OR Apache-2.0", ["accesskit 0.25.2", "accesskit_consumer 0.39.3", "accesskit_windows 0.35.3"]),
    "accesskit_winit.txt": ("Apache-2.0", ["accesskit_winit 0.34.3"]),
    "clipboard-win.txt": ("BSL-1.0", ["clipboard-win 5.5.0"]),
    "lyon.txt": ("MIT OR Apache-2.0", ["lyon_algorithms 1.0.22", "lyon_extra 1.1.0", "lyon_geom 1.0.20", "lyon_path 1.0.19"]),
    "slint.txt": ("GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0",
                  ["i-slint-backend-selector 1.19.1", "i-slint-backend-winit 1.19.1", "i-slint-common 1.19.1",
                   "i-slint-core 1.19.1", "i-slint-renderer-software 1.19.1", "slint 1.19.1"]),
    "taffy.txt": ("MIT", ["taffy 0.15.1"]),
}
# Licence files that don't apply to the program: this one is for the library's examples and tests.
LEFT_OUT = ["crossbeam-channel 0.5.17 LICENSE-THIRD-PARTY"]


def run(*words):
    return subprocess.run(words, cwd=APP, check=True, stdout=subprocess.PIPE, text=True).stdout


def text(path):
    lines = path.read_text(encoding="utf-8", errors="replace").replace("\r", "").split("\n")
    return "\n".join(line.rstrip() for line in lines).strip("\n")


def is_mit(words):
    return "Permission is hereby granted, free of charge" in words


def kept(name, version, licence):
    """This folder's text for a library, or None if it has none."""
    for file, (its_licence, libraries) in KEPT.items():
        if name in (library.split()[0] for library in libraries):
            if licence != its_licence or f"{name} {version}" not in libraries:
                sys.exit(f"{name} {version} ({licence}): licenses/{file} isn't for it. Look at its text again, then change KEPT in licenses/make.py.")
            return text(HERE / file)


def chosen(name, version, licence, folder):
    """The licence texts that this library is used under. If there is a choice, MIT is used where it is offered. The
    other texts of the choice are left out, and any further licence file is taken: it may be of a part by others."""
    if own := kept(name, version, licence):
        return [own]
    named = re.compile(r"(LICEN[CS]E|COPYING|UNLICENSE|NOTICE)", re.I)
    files = sorted(f for f in folder.rglob("*") if f.is_file() and (named.match(f.name) or f.parent == folder / "LICENSES"))
    files = [f for f in files if f.relative_to(folder).parts[0] not in ("tests", "examples", "benches")]
    whole = [f for f in files if f.parent in (folder, folder / "LICENSES") and not f.name.upper().startswith("NOTICE")]
    if not whole:
        sys.exit(f"{name}: no licence text in its package. Put it in a file in licenses/, and name it in KEPT in licenses/make.py.")
    if " AND " not in licence:
        mit = [f for f in whole if is_mit(text(f))]
        other = [f for f in whole if "APACHE" not in f.name.upper()]
        used = (mit or other or whole)[0]
        offered = [re.sub(r"-\d.*", "", one).upper() for one in re.split(r" OR |/", licence)]
        names = {f: re.sub(r"^LICEN[CS]E-|(-\d.*)?(\.(TXT|MD))?$", "", f.name.upper()) for f in files}
        files = [used] + [f for f in files if is_mit(text(f)) or names[f] not in offered]
    return list(dict.fromkeys(text(f) for f in files if f"{name} {version} {f.name}" not in LEFT_OUT))


def make():
    tree = run("cargo", "tree", "--locked", "--target", TARGET, "--edges", "normal,no-proc-macro", "--prefix", "none", "--format", "{p}|{l}")
    folders = {(p["name"], p["version"]): pathlib.Path(p["manifest_path"]).parent
               for p in json.loads(run("cargo", "metadata", "--locked", "--format-version", "1"))["packages"]}
    libraries = {}
    for line in tree.splitlines():
        package, licence = line.replace(" (*)", "").split("|")
        name, version = package.split()[0], package.split()[1].lstrip("v")
        libraries[name, version] = licence
    program = [key for key in libraries if folders[key] == APP]
    for key in program:
        del libraries[key]

    slint = [key for key, licence in libraries.items() if "LicenseRef-Slint" in licence]
    users = collections.defaultdict(list)   # a licence text, and what is under it
    for (name, version), licence in sorted(libraries.items()):
        for words in chosen(name, version, licence, folders[name, version]):
            users[words].append(f"{name} {version}")
    headers = "NVIDIA's video and CUDA interface headers, from FFmpeg's nv-codec-headers (third_party/ffnvcodec)"
    for header in sorted((APP / "third_party/ffnvcodec").glob("*.h")):
        notice = re.match(r"/\*(.*?)\*/", header.read_text(encoding="utf-8"), re.S).group(1)
        words = "\n".join(re.sub(r"^ \* ?", "", line).rstrip() for line in notice.split("\n")).strip()
        assert is_mit(words), header
        users[words].append(f"{headers}: {header.name}")
    fonts = APP / "gui/ui/fonts"
    users[text(fonts / "LICENSE.txt")].append("IBM Plex Sans, the GUI's font (github.com/IBM/plex): " + ", ".join(sorted(f.name for f in fonts.glob("*.ttf"))))
    users[text(HERE / "nvapi.txt")].append("NVIDIA's NvAPI interface (github.com/NVIDIA/nvapi): numbers and types of its calls, from nvapi_interface.h and nvapi_lite_common.h")

    out = ["What Mogaki is built from, and the licences of it", "",
           "Mogaki itself is under the GNU General Public License, version 3 or later, with an additional permission:",
           "see LICENSE and LICENSE-EXCEPTION.txt. The parts below are other people's. Each stays under its own licence.",
           "Written by licenses/make.py. Don't edit it by hand.", "", RULE, "",
           "Slint, which the GUI is made with (https://slint.dev), Copyright SixtyFPS GmbH and others", ""]
    out += [f"    {name} {version}" for name, version in sorted(slint)]
    out += ["", "Slint is offered under a choice of licences. It is used here under the GNU General Public License, version 3",
            "only. That is the text in LICENSE. Some parts of it are other people's, or under another licence: their notices",
            "are with the texts of the other libraries below, under slint.", "", RULE, "",
            "The Rust standard library, Copyright The Rust Project Developers (https://thanks.rust-lang.org)", "",
            "Under the MIT licence or the Apache License 2.0. Used here under the MIT licence, whose terms are the same as",
            "in the MIT licences below. Some of its parts have a copyright line of their own:", "",
            "    Copyright 2014 Alex Crichton (the backtrace, with rustc-demangle)",
            "    Copyright 2016 Amanieu d'Antras (hashbrown)",
            "    Copyright 2019 The Crossbeam Project Developers (std::sync::mpmc)",
            "    Copyright 1991-2024 Unicode, Inc (the tables in core::unicode, under the Unicode License V3, also below)", "",
            "The whole list comes with the Rust toolchain (COPYRIGHT-library.html).", "",
            RULE, "", "The Microsoft C runtime, Copyright Microsoft Corporation", "",
            "Linked into the program by Microsoft's compiler libraries. It is a System Library in the sense of the GNU",
            "General Public License, version 3, and isn't under that licence.", "", RULE, "", "The other libraries, with the licences their packages name", ""]
    out += [f"    {name} {version}: {licence}" for (name, version), licence in sorted(libraries.items()) if (name, version) not in slint]
    for words, names in sorted(users.items(), key=lambda item: (item[1][0].lower(), item[0])):
        out += ["", RULE, ""] + names + ["", "-" * 100, "", words]
    return "\n".join(out) + "\n"


made = make()
if sys.argv[1:] == ["--check"]:
    if not OUT.exists() or OUT.read_text(encoding="utf-8") != made:
        sys.exit(f"{OUT.name} is out of date. Run licenses/make.py.")
    print(f"{OUT.name} is up to date.")
elif sys.argv[1:]:
    sys.exit(__doc__)
else:
    OUT.write_text(made, encoding="utf-8")
    print(f"{OUT.name}: {len(made):,} characters")
