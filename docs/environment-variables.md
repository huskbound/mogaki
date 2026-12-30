# Environment variables

These are for testing the program itself. None is needed to test a card.

- A run that any of them was set for is marked `Modified test`, in the GUI and on the command line, and its run file names them with their values.
- A `STRESS_...` name that isn't in the list, or a value that a variable doesn't take, is reported when the test starts, and the test runs as if it weren't set. `STRESS_FAKE` is the exception: set to anything, it never loads the card.
- `mogaki help variables` prints this list.

| Variable | Effect |
|---|---|
| `STRESS_FAKE="xbar=error@5;sys=hang@2"` | Pretend loads, which touch no GPU and do what a script says, each step at a time in seconds. Steps: `error`, `counted`, `driver`, `crash`, `panic`, `hang`, `stuck`, `faster`, `ready`, `late`, `late-driver`, `noise`, `unavailable`, `shortage`, `unreproducible`, `segment`, `done`. Any value makes every load of the test a pretend one. |
| `STRESS_INJECT=xbar` | The named load (`xbar`, `sys`, `video` or `core`) damages its own data or reference once, on purpose, to show that its check works. |
| `STRESS_HANG_SECS=20` | Silence from a running load after which it counts as hung. 20 seconds if unset. |
| `STRESS_CLOCKS=off` | `off`: the XBAR and SYS clocks aren't measured, as on a PC where they can't be. `fake`: their readings are made up, at about 2,700 and 2,750 MHz. Set for the GUI, it reaches the tests that the GUI starts. |
| `STRESS_XBAR_L2_MIB=5` | The XBAR load sizes its buffers for an L2 cache of this many MiB instead of the card's own, to test the sizing for another card. |
| `STRESS_XBAR_NUMBERED_TO=84` | The XBAR load takes the card's shader units as numbered up to one less than this, to imitate a card that leaves numbers out. It never takes fewer than the card has. |
| `STRESS_SYS_TINY=1` | The SYS load with copies of 16 and 4 MiB instead of 256 and 16, for the tests, where the PC does the copying. |
| `STRESS_VIDEO_WITHOUT=av1` | The Video load leaves these formats out (`hevc`, `av1`, `h264`, with commas between), as on a card whose encoder lacks them. |
| `STRESS_ANY_CARD=1` | The Core load accepts a card that isn't NVIDIA's, such as the software driver (`VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json`). |
| `STRESS_CORE_TINY=1` | The Core load at a small size, for the software driver. |
| `STRESS_CORE_SEED=1234` | The Core load's seed, which is otherwise new every run. |
| `STRESS_CORE_NO_RAYS=1` | The Core load leaves ray tracing out, as on a card that can't do it. |
| `STRESS_CORE_NO_JOB=1` | The Core load draws its frames without the second job that runs beside each of them. |
| `STRESS_CORE_RAYS_SHARE=0.9` | The part of a frame's drawing time that the Core load plans for ray traced paths, from 0.02 to 0.95, instead of 0.36. The rest of the lighting gets what is left. |
| `STRESS_CORE_STILL_SCENE=1` | The Core load rebuilds its scene for ray tracing only when the number of objects changes, not for every frame. |
| `STRESS_CORE_PICTURE=file.ppm` | The Core load saves one heavy frame as a picture before it starts. If it can't, `printed` of the load's `load_end` in the run file says why. |
| `STRESS_VK_VALIDATE=1` | The Core load runs with Vulkan's validation layer. What that reports is in the run file, in `printed` of the load's `load_end`. Where the layer isn't installed the load runs without it, and `info` of its `load_ready` says so. |
| `STRESS_GUI_OPEN=run.jsonl` | The window opens on this saved run, as if it had been opened from the history. |
| `STRESS_GUI_SIZE=1000x700` | The window opens this wide and high, in logical pixels. |
| `STRESS_GUI_CLOSE_AFTER=5` | The window closes itself after this many seconds, as the user would close it. |
| `STRESS_GUI_LIVE_SPAN=8` | The chart of a running test shows this many seconds instead of a minute. |
| `STRESS_GUI_NO_COPY=1` | Copy, in the camera's menu, leaves the clipboard alone and says it is done. `gui/check.py` sets it. |
| `STRESS_SAVED_RUNS=folder` | The folder of saved runs that `tests/saved_runs.rs` and two checks of `gui/check.py` read, instead of `win/runs`. The program doesn't read it. |

The `STRESS_GUI_...` variables affect only the GUI and don't mark a run. `STRESS_SAVED_RUNS` is only read by the tests.
