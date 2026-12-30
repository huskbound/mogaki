# The GUI

Started without arguments, `mogaki` opens its window. Each test has its own page, which keeps the test's last run until the window is closed.

- **Start** and **Stop** are one button.
- With **Stop on error** switched off, a test counts wrong data and goes on. A driver error, a load that ends unexpectedly or one that stops responding ends it either way.
- **The camera** takes a picture of the window, to copy or to save in the folder `screenshots` beside `runs`.
- **Closing the window** stops the test and finishes its run file.
- **Without an NVIDIA card or its driver** a yellow line says so and no test can be started. The history can still be read.

## The chart

One strip for each load's speed, then the clock that the loads test, power and temperature. While a test runs it shows the last minute, and all of the test once it has ended. A red line marks an error, and a red band many errors close together.

| | |
|---|---|
| Wheel | Zoom in and out at the pointer. A turn that can't zoom any further scrolls the page, if the page is taller than the window |
| Drag | Move the time shown |
| Double click | Back to the usual view |
| Pointer on the chart | The time and each strip's value there |

Each strip begins at zero. A gap in a line is a time without readings. A load's line starts at 0:00 with the first speed that the load reports. The XBAR and SYS clocks, which only RTX 50 cards show, are the mean of the last second.

## The history

Every run in the folder `runs`, newest first: when it started, its test, how long it tested, the result, and the highest clock. A click opens a run with its chart.

- **Didn't finish:** the run was cut off, for example by a crash of the PC, or the program was ended before a load had stopped. It has what was saved until then.
- **Running elsewhere:** in another window or a terminal. It can be opened once it has ended.
- **Highest clock:** of the clocks that the test is for, with its name before it. After an error it is the clock of the load that had the error. It is empty if that clock wasn't read.
- The folder `runs` is beside the program, so the runs stay when the program's files are replaced with a newer version. Opened from inside the zip, the program keeps them in a temporary folder.
- To remove a run, delete its file. The line under the list opens the folder in Explorer.

With the keyboard, the arrows, Page Up, Page Down, Home and End move in the list, and Return opens a run.

## Modified test

A yellow `Modified test` beside a result means that some of the program's [environment variables](environment-variables.md) were set for that run, so it wasn't the usual test.
