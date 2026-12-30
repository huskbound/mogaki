# The command line

Started with arguments, `mogaki` runs from the command line. It opens no window and asks no questions. Type it in the folder with `mogaki.exe`, in PowerShell as `.\mogaki`.

```
mogaki core               a test: it runs until it is stopped or finds an error
mogaki combined             XBAR, SYS and Video together
mogaki xbar
mogaki sys
mogaki video
mogaki runs               the saved runs, newest first
mogaki show <run file>    a saved run's result
mogaki help               the commands and options
mogaki help variables     the environment variables

--for <seconds>     with a test: stop it after this long
--keep-going        with a test: count errors instead of stopping at the first
--runs <folder>     where runs are saved and listed, instead of the folder runs next to the program
--lines             JSON lines instead of text
```

## Exit codes

| Code | |
|---|---|
| 0 | No errors found |
| 1 | Error found |
| 2 | Nothing ran. A load that was left out before it had run for a minute doesn't count |
| 3 | Errors counted (`--keep-going`) |
| 4 | The run didn't finish. A test ends with it if the system ended the program during the test, before a load had stopped. With `show`, it is also for a result that this version doesn't know |
| 5 | With `show`: the run is going on |
| 64 | The command line wasn't understood |
| 66 | The file or folder couldn't be read |

## In cmd, PowerShell and scripts

`mogaki.exe` is a GUI program, so Windows treats it differently from a console program:

- **cmd:** the prompt comes back at once, and the report is printed over it. Ctrl+C stops the test. `start /wait mogaki core` waits for it. A `.cmd` file waits anyway.
- **PowerShell:** `.\mogaki core | Out-Host` waits, and sets `$LASTEXITCODE`. Ctrl+C ends the program by force there, and the run counts as one that didn't finish. Without `| Out-Host` the prompt comes back at once, and closing the terminal stops the test. `$r = .\mogaki runs` gets no output, and `$r = .\mogaki runs | Out-String` does.
- **From another program:** give it `--for`, or keep its input open. A test with `--lines` and no `--for` stops when its input closes.

## What it prints

```
Preparing the test ...
Running XBAR + SYS + Video. Ctrl+C stops.
     0:10   XBAR 4,000 GB/s   SYS 150.0 GB/s   Video 170 fps   60 C  300 W  core 2,800 MHz  video 2,400 MHz

No Errors Found
  XBAR   0:19
  SYS    0:19
  Video  0:19
Saved to ...
```

The first two lines, left out here, name the program and the card. A status line comes every 10 seconds for the first minute and once a minute after that. On an RTX 50 card in Windows the line continues with the XBAR and SYS clocks. What it prints is UTF-8. Its JSON lines are ASCII, with `\uXXXX` for every other character.

## Messages

An error is one of four kinds:

| Kind | In JSON | When |
|---|---|---|
| wrong data | `wrong_data` | A check found a wrong result |
| the driver reported an error | `driver_error` | For example, the driver was reset |
| it ended unexpectedly | `crashed` | The load's process ended or crashed without being asked to |
| it stopped responding | `hung` | The load said nothing for 20 seconds, wasn't ready after 90, or, once it was ready, didn't stop when it was asked to |

After an error, `Windows logged a driver error.` is added if Windows' event log has an entry of the graphics driver from during the run. After an error other than wrong data, the program waits up to 25 seconds for one.

A load that can't run is left out, and the others go on:

| Reason | In JSON | When |
|---|---|---|
| out of memory | `out_of_memory` | The driver had no memory to give, or the PC had no memory for SYS. Other programs use it too |
| no NVIDIA card was found | `no_card` | CUDA or Vulkan found none |
| this card isn't supported | `card_not_supported` | It lacks something the load needs. XBAR and Video run on RTX 30, 40 and 50 only |
| the driver is too old | `driver_too_old` | For the video encoder, for Vulkan 1.3, or for the GPU code of XBAR and Video |
| Vulkan isn't available | `no_vulkan` | It isn't installed, or didn't start |
| it couldn't start | `could_not_start` | Every video encoder session was in use, by this or another program, or anything else went wrong at the start |
| the driver didn't answer | `not_answering` | A video session didn't start, three times in a row |
| its output wasn't repeatable | `not_repeatable` | The recordings that Video compares with didn't agree |
| it took too long to prepare | `took_too_long` | Those recordings took more than three minutes |
| it couldn't check its work | `could_not_check` | XBAR couldn't count more than half of 1,000 pieces of work in a row ([what the tests can't see](tests.md#what-the-tests-cant-see)) |

## The run file

Each run is saved in `runs/run_<date>_<time>_<test>.jsonl`, one JSON object a line. It grows by about 2 MB an hour. `--lines` prints the same lines as they are saved, after a line `run_file` that names the file. A run that can't be saved goes on, with a line `not_saved`. These are the main types. The others record the steps of the engine and of each load.

| `type` | |
|---|---|
| `run_start` | The test, the card and how much memory it has, the driver, the program's version, the local time, and any of the program's [environment variables](environment-variables.md) that were set, with their values |
| `sample` | Speeds, clocks, power, temperature, and how much of the card's memory all programs use, three to four times a second |
| `error` | What a load found wrong: how much, and the first places |
| `counted` | The same, in a test that goes on after errors |
| `test_error` | The error that ended the test |
| `load_left_out` | A load that didn't run, and why |
| `windows_event` | After an error: what Windows logged about the graphics driver during the run |
| `run_end` | The result, how long each load ran, and which were left out |

A file without `run_end` belongs to a run that was cut off or is still going on.

If a load prints something besides its messages, for example when it crashes, the first and last 20 lines of it are saved. The program itself saves no user name, PC name or serial number, and no path: for an environment variable that is set to a file, only the file's name is saved.

With `--lines`, `runs` and `show` print one JSON object for each run, with `path`, `started`, `test`, `state`, `result`, `exit_code`, `summary`, `text`, `finished`, `tested`, `tested_secs`, `left_out`, `counted`, `highest_core_mhz`, `highest_video_mhz`, `highest_xbar_mhz`, `highest_sys_mhz`, `variables` and the parts of an error. A field is missing if it doesn't apply. For a file that can't be read, `why` has the reason. A file above 1 GB isn't read.

| Field | |
|---|---|
| `path` | The file. A character that isn't valid Unicode is replaced |
| `state` | `ended`, `running` or `unreadable`. A run that was cut off has `ended` too |
| `result` | `no_errors`, `error`, `errors_counted`, `nothing_ran` or `unfinished` |
| `finished` | `false` for a run that was cut off |
| `load`, `kind`, `during`, `after_secs` | The parts of an error: the load, the kind, the step it happened in (`the test`, or one before it) and the seconds into that step |
| `tested_secs` | The seconds the test ran: one number. In a file's `run_end` it has the seconds of each load |
| `tested` | The seconds each load ran: `{"sys":19.0}` |
| `left_out` | The loads that were left out, with the reason: `{"video":"not_answering"}`. In a file's `run_end` it is a list without the reasons |
| `counted` | How many times each load reported wrong data and the test went on: `{"sys":3}`. Beside an error, what was counted before it |
