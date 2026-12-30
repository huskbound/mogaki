# Building

The program is built in Linux or WSL, for Windows and for Linux. Paths here start from the folder with the README.

Get the source with git:

```
git clone https://github.com/huskbound/mogaki.git
cd mogaki
```

It needs Rust 1.96 or later. With [rustup](https://rustup.rs), the version that the program is tested with (`rust-toolchain.toml`) is used automatically. The Linux build, which the tests run on, also needs a C compiler and the packages `pkg-config` and `libfontconfig-dev` (their names in Ubuntu).

```
cargo build --release      # for Linux: target/release/mogaki
./build-win.sh             # checks the licence list, runs the tests, then builds win/mogaki.exe and the zip with its licences
./build-win.sh tests       # builds the tests for Windows, and win/run-tests.cmd to start them there
```

The Windows build also needs:

- cargo-xwin 0.23.1: `cargo install --locked cargo-xwin@0.23.1`
- `llvm-rc`, for the icon. It is in the package `llvm`.
- Python 3, which checks the licence list and makes the zip.

In Ubuntu, one line installs the packages for both builds and for the tests:

```
sudo apt install build-essential libfontconfig-dev llvm mesa-vulkan-drivers pkg-config python3
```

The first Windows build downloads the Windows SDK and Microsoft's runtime, in the versions that `build-win.sh` names, to a folder in `~/.cache`. Using `cargo-xwin` means accepting [Microsoft's licence](https://go.microsoft.com/fwlink/?LinkId=2086102) for them.

NVIDIA's libraries and Vulkan come from the installed driver when the program runs. On Windows they are loaded from System32 only.

## Tests

```
cargo test                                  # the engine, the command line, the run files and the loads
cargo test --release                        # the same in the optimised build
cargo test --test limits -- --ignored       # one limit that takes three minutes to reach
python3 gui/check.py                        # clicks through the window, with no display
python3 gui/check.py --shots <folder>       # the same, and saves a picture of each screen
cargo clippy --all-targets -- -D warnings
cargo clippy --all-targets --target x86_64-pc-windows-msvc -- -D warnings
```

None of them needs a graphics card, or loads the one in the PC. Run them one after the other: some depend on timing. `gui/check.py` runs on Linux only, WSL included. The second clippy line is for the source that only the Windows program has, and needs `llvm-rc`.

The loads are tested without a card:

- **XBAR and Video** run on a stand-in for NVIDIA's libraries (`tests/standin/driver.rs`), and **SYS** on one for Vulkan (`tests/standin/vulkan.rs`). The stand-ins do the work on the PC, and get some of it wrong when a test asks for it.
- **Core** runs at a small size on Mesa's software driver (package `mesa-vulkan-drivers`). Without it those tests say `NOT CHECKED`, which `cargo test -- --nocapture` shows. What a card does wrong is played by a go-between for Vulkan (`tests/standin/go_between.rs`), which passes every call on to that driver and holds back what a test asks for.
- **Saved runs** in `win/runs`, if there are any, are read back to the results they ended with.

`gui/check.py` takes its card and sensors from the same stand-in. It compares some pages with kept pictures (`gui/kept`). After a change to the look, `--keep-pictures` makes new ones.

## On GitHub

Two workflows in `.github/workflows` run the commands above on GitHub's machines, which have no graphics card:

- **Check**, on each push to `main` and each pull request: the licence list, clippy for Linux and for Windows, the tests and the GUI checks. It also compiles the GPU code and compares it with the files in the repository. If a GUI check fails, its pictures are kept with the run.
- **Release**, on a tag such as `v0.1.0`: stops if `Cargo.toml` has another version, runs `build-win.sh`, and puts the zip in a draft release if everything in Check passes too. A version such as `0.2.0-beta.1` is marked as a pre-release.

## Generated files

These are in the repository, so a normal build needs none of the tools for them. A test fails if the GPU code's sources and its compiled files don't belong together.

| Files | Made by | Needs |
|---|---|---|
| `gpu/xbar.fatbin`, `gpu/video.fatbin` | `gpu/build.sh` | CUDA 13.5.1 |
| `gpu/core/*.spv` | `gpu/core/build.sh` | glslangValidator 15.1.0, and spirv-val to check them |
| `src/nv/video_sys.rs` | `src/nv/gen_video_sys.sh` | bindgen and clang |
| `THIRD-PARTY-LICENSES.txt` | `licenses/make.py` | Python and cargo |

- **The CUDA code** is machine code for RTX 30, 40 and 50 (`sm_86`, `sm_89`, `sm_120`), without PTX, so that it doesn't depend on the driver being as new as the compiler. A later generation needs its own code. `gpu/build.sh` stops at another version of CUDA, since that would make other code. The packages `cuda_nvcc`, `cuda_crt`, `cuda_cudart` and `libnvvm` are enough.
- **The licences** have to be regenerated after a change to the libraries or the font. `licenses/make.py --check` says whether they are up to date. The folder `licenses` has the texts that some libraries' packages lack. The script stops at a new version of one of those, so that its text is looked at again.

## Licences

- The GUI is made with [Slint](https://slint.dev), used under version 3 of the GPL only. So the finished program is under version 3, while this source may also be used under a later one.
- NVIDIA's libraries are loaded from the installed driver. None is in this repository or in the program. The headers in `third_party/ffnvcodec` are under the MIT licence.
- The font, IBM Plex Sans, is under the SIL Open Font License 1.1. The other libraries are in `THIRD-PARTY-LICENSES.txt`.
- Anyone who redistributes `mogaki.exe` has to include `LICENSE`, `LICENSE-EXCEPTION.txt` and `THIRD-PARTY-LICENSES.txt`, and offer the source code of that version. The zip that `build-win.sh` makes includes them.
