# The tests

A test runs until you stop it or it finds an error. Every load checks its own results while it runs. Windows doesn't put the PC to sleep by itself during a test, but the screen may turn off.

| Test | Loads |
|---|---|
| Core | Core |
| Combined | XBAR, SYS and Video at the same time |
| XBAR, SYS, Video | The one it is named after |

Core always runs alone and isn't part of Combined.

## Core

Draws frames built like a game's: a shadow map, geometry with textures, lights, ray traced paths, smoke and glow. Nothing is shown on the screen. A second job runs on the card beside each frame, as in games that use async compute.

**The check:** every frame is drawn twice from the same state, and the two have to be the same in every part of the picture.

A card's clock and voltage follow the load, so the test goes through five kinds of it, again and again:

| Part | What happens | For |
|---|---|---|
| `heavy` | The heaviest frames, one after the other | 20 s |
| `onset` | A pause until the clock drops, then full load at once, then short pauses and bursts | about 20 s |
| `top` | Frames just light enough for the clock to stay at its highest | 12 s |
| `low` | Frames light enough for the clock to stay low | 12 s |
| `capped` | Frames of changing weight at a fixed rate, as under a frame cap | 10 s |

The frames are sized for the card when the test starts. A card without ray tracing in Vulkan runs the test without the ray traced paths.

## XBAR

The XBAR connects the shader cores to the L2 cache. The load reads and writes random data across it at full speed.

**The check:** each block that is read carries a check word, and what was written is read back.

## SYS

The SYS clock drives shared parts of the card, such as its copy engines. The load copies data back and forth within the card with them, as large blocks and as textures.

**The check:** after a number of copies, every byte is compared with what was uploaded.

## Video

Four encoders and three decoders work on 4K video at the same time, eight seconds each in HEVC, AV1 and H.264. The load's speed drops to 0 while its encoders start again.

**The check:** each encoded frame and each decoded picture is compared with a reference that is recorded on the card before the test starts. The references are recorded several times and have to agree. Until the test ends they take about 100 MB in the folder for temporary files.

## Reading a result

Besides `No Errors Found`, a result can begin with one of these lines:

| | |
|---|---|
| `Error in SYS after 2:13: wrong data.` | The error that ended the test. If it came while the loads were getting ready: `before the test began` |
| `Errors in SYS: wrong data 3 times in 0:05.` | With "Stop on error" off, one line for each load that found wrong data. If an error of another kind ends such a test, a terminal has these lines under it, and the window has each count in the load's row |
| `Nothing Ran` | Every load was left out in its first minute, or the test was stopped before it began |
| `This run didn't finish.` | A saved run that was cut off |
| `Unknown result` | A saved run whose result this version doesn't know |

- **`No Errors Found`** means that none was found in the time tested. An error can take minutes to show, and a warm card can fail sooner than a cool one.
- **An error names the load, not the clock.** The load that saw wrong data isn't always the one whose clock is too high. With the SYS clock too high, Video can have wrong frames too.
- **A load can find an error sooner with others beside it.** That is what Combined is for.

The kinds of error and the reasons for a load that didn't run are in [The command line](command-line.md#messages).

## What the tests can't see

- **Core:** a fault that gives both drawings of a frame the same wrong result, and a write that only the second drawing fails to make, if the first one's result is still there. Two steps are done once for both drawings, so a fault in them isn't seen: building the scene that rays are traced through, and updating a grid in memory that the lighting reads.
- **XBAR:** the last write of each thread in each 20 ms of work, which is a very small part of all writes, and two flipped bits that cancel out in the check word. A piece of work in which two of the load's blocks ran on the same shader unit isn't counted, since each may have read what the other wrote. The run file says how many there were. If more than half of 1,000 pieces of work in a row aren't counted, XBAR stops for the rest of the run, with `it couldn't check its work`.
- **Video:** an encoder or decoder that is wrong in the same way every time, and the last picture of each decoder before it is closed, which is every eight seconds.
- **All of them:** the card's memory, its display outputs, and faults that only show in a program that uses the card in another way.

## Cards

Mogaki needs an RTX 30, 40 or 50 card with NVIDIA driver 610 or newer, and 64-bit Windows.

| | RTX 50 | RTX 40 | RTX 30 |
|---|---|---|---|
| Core, XBAR, SYS | yes | yes | yes |
| Video | HEVC, AV1, H.264 | HEVC, AV1, H.264 | HEVC, H.264 |
| XBAR and SYS clocks shown | on Windows | no | no |

- Combined takes about 3 GB of the card's memory, and Core about 1 GB. A load that gets no memory is left out, and the others go on. On Windows a full card seldom refuses memory: Windows can keep part of what a load uses in the PC's memory, and the load is slower then.
- Core's frames and XBAR's buffers are sized for the card. A slower card gets lighter frames, and one with a small L2 cache gets smaller buffers.
- An RTX 30 card can't encode AV1, so there is no AV1 video to test its AV1 decoder with.
- With more than one NVIDIA card in the PC, the loads and the readings may not be for the same card.
