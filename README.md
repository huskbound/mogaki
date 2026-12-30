<p align="center"><img src="gui/ui/mogaki.svg" width="128" alt="Mogaki's icon: a face with its teeth clenched, pressed between two plates"></p>

<h1 align="center">Mogaki</h1>

<p align="center">A modern stress test for NVIDIA graphics cards.</p>

Mogaki is built for finding the limits of an overclock. It has dedicated tests for the XBAR and SYS clocks, which other stress tests weren't designed for, alongside tests for the core and video clocks. Every result is verified as it runs, so an unstable setting often shows an error within the first minute instead of a crash hours later.

<p align="center"><img src="docs/window.png" width="900" alt="A Combined test that found wrong data in the XBAR load after 19 seconds, with the speeds, clocks, power and temperature in a chart"></p>

- **Finds errors quickly.** Demanding tests built to expose instability, with results verified as they run.
- **Tests designed for the XBAR and SYS clocks.** Each one loads the part of the card that its clock drives.
- **A chart of the whole run.** Each load's speed, the clocks, power and temperature, with a red line at every error.
- **A history of every run.** Results are saved automatically, and any past run can be reopened with its chart.
- **Runs from the command line.** For automation, with exit codes and JSON output.

## What it needs

An NVIDIA RTX 30, 40 or 50 series graphics card. Mogaki is designed only for NVIDIA cards and won't work with any other brand.

## Download

Download the zip of the newest version from the [Releases page](https://github.com/huskbound/mogaki/releases/latest), unzip it and open `mogaki.exe`.

## The tests

Tests have no time limit: each one runs until you stop it or it finds an error. Errors are reported with the time they happened, such as `Error in SYS after 2:13: wrong data.`

| Test | What it does |
|---|---|
| **Core** | Renders demanding game-like frames with ray tracing |
| **Combined** | Runs XBAR, SYS and Video at the same time |
| **XBAR** | Moves data at full speed between the shader cores and the L2 cache |
| **SYS** | Copies data across the card with its copy engines |
| **Video** | Encodes and decodes 4K video |

## Documents

- [The tests](docs/tests.md): what each one does, how to read a result, what they can't see
- [The GUI](docs/gui.md): the chart and the history
- [The command line](docs/command-line.md): options, exit codes, messages and the run file
- [Environment variables](docs/environment-variables.md): for testing the program itself
- [Building](docs/building.md): the builds, the tests and the generated files

## Reporting a problem

Open an issue in this repository. Say which version of Mogaki you have (it is on the About page), which graphics card and driver, and what happened. The run file from the folder `runs` helps too, and so does a file `crash_<date>_<time>.txt` if that folder has one. [Privacy](#privacy) says what is in a run file.

## Disclaimer

Stress testing puts a heavy load on your graphics card. On an overclocked or unstable system it can cause driver crashes, system crashes and loss of unsaved data. Sustained heavy load can also damage hardware that is faulty, poorly cooled or run beyond its specifications. Save your work before running a test. Use this software at your own risk.

This software is provided "as is", without warranty of any kind, express or implied. To the extent permitted by applicable law, the authors are not liable for any damages arising from its use, including hardware damage or data loss. See sections 15 and 16 of the [GNU General Public License](LICENSE) for the full terms.

Passing a test does not guarantee that a system is stable.

## Privacy

Mogaki does not collect or transmit any personal data, and contains no telemetry, analytics or advertising. It works entirely offline. This program will not transfer any information to other networked systems unless specifically requested by the user or the person installing or operating it.

Test results, crash reports and screenshots are stored locally on your PC. Result files contain the graphics card model, driver version, date and time, test settings, sensor readings and any errors, including what Windows logged about the graphics driver.

## Trademarks

NVIDIA, GeForce and RTX are trademarks or registered trademarks of NVIDIA Corporation. This project is not affiliated with, endorsed by or sponsored by NVIDIA Corporation.

## Licence

Mogaki is under the GNU General Public License, version 3 or later ([LICENSE](LICENSE)), with a permission to combine it with the libraries of NVIDIA's driver and the CUDA Toolkit, which aren't free software ([LICENSE-EXCEPTION.txt](LICENSE-EXCEPTION.txt)). The licences of the libraries and the font that it is built with are in [THIRD-PARTY-LICENSES.txt](THIRD-PARTY-LICENSES.txt). See [Building](docs/building.md#licences) for more licensing details.
