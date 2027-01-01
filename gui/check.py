#!/usr/bin/env python3
"""Clicks through the window without a display, with pretend loads, and checks what is on the screen.

    python3 gui/check.py [--shots FOLDER] [--side-by-side N] [name ...]
    python3 gui/check.py --keep-pictures

The window is read and clicked over a local port, through Slint's test server (the feature `slint/mcp`). The released
program doesn't have that server, so the script first builds its own copy of the program in target/check, apart from
the output of `cargo build` and `cargo test`.

Every way a run can end is started from the window, and the texts on the screen and the end of the run file are
compared with what is expected. The chart is checked with a run file of known values: its texts, its picture, and
what the pointer, the wheel and dragging do. The history is checked with a folder of run files made here, with a test
that runs while the list is on the screen, and with an engine started beside the window, as another window would
start it. --shots saves a picture of each screen. With names, only those checks run.

The checks run side by side, each with its own window and port: half as many as there are processor cores that the
script may use, at most seven. The checks that time how something moves (MOVEMENTS) can fail because the PC was busy
for a moment. One of those that fails is run again on its own, both results are printed, and the second counts. For
every other check the first failure counts. Every process that is started here is ended, also after an error.

Most checks read the window's texts, which are complete even if they are covered, cut off or in a wrong colour. So
four pages are also compared pixel by pixel with the pictures in kept/. After a change to the look, make them again with
--keep-pictures and look at them. They don't depend on the PC's fonts, because the window's font is built into the
program.

A picture is drawn afresh and whole for the check. On a real screen Slint draws only the parts of the window that have
changed, and a part that it leaves undrawn there isn't noticed here. So after a change of Slint's version, look at the
window itself.

No graphics card is needed or used: the loads are pretend ones (STRESS_FAKE), and the card with its sensors is the
stand-in of the program's tests (tests/standin/driver.rs). Nothing is copied to the clipboard (STRESS_GUI_NO_COPY),
so Copy is checked up to that step. The XBAR and SYS clocks are made up (STRESS_CLOCKS=fake), at about 2,700 and
2,750 MHz, because the library that measures them comes with the Windows driver. One check covers a window where they
can't be measured.

Two checks open the runs that real loads have saved: those in win/runs, where the program that build-win.sh makes saves
them, or in the folder STRESS_SAVED_RUNS. If there are none, these two are skipped.

Side by side, each check gets a free port. One that runs alone uses 9316, or CHECK_PORT if that is set.

Two checks run only when they are named:
- a-saved-run-is-charted-on-a-scaled-screen opens the window on the desktop for a few seconds, because Slint's window
  without a display always has a scale of 1. Keep the pointer off the window while it is open.
- the-chart-of-a-running-test-moves-along-for-a-real-minute takes three minutes. The check that always runs does the
  same with a minute of eight seconds.
"""
import base64, collections, itertools, json, math, os, queue, re, shutil, signal, socket, struct, subprocess, sys, tempfile, threading, time, urllib.request, zlib

HERE = os.path.dirname(os.path.abspath(__file__))
APP = os.path.join(HERE, "..", "target", "check", "debug", "mogaki")
# The folder with the stand-in for the libraries of NVIDIA's driver, which `main` builds.
STANDIN = os.path.join(HERE, "..", "target", "check", "standin")
PORT = os.environ.get("CHECK_PORT", "9316")
WORK = tempfile.mkdtemp(prefix="mogaki-check-")
# What the windows print, which says why if one ended.
SAID = os.path.join(WORK, "said-by-the-window.txt")
SHOTS = None
KEPT = os.path.join(HERE, "kept")
# Which part of the saved runs to open: 1/1 is all of them, 2/4 the second of four parts.
PART, PARTS = map(int, os.environ.get("CHECK_PART", "1/1").split("/"))
ROOT = {"index": "1", "generation": "1"}
# The buttons of the tests in the top row, from the left: Core, then Combined and the three loads that it runs. AT has
# the position of each. The window opens on the first.
TOP_ROW = ["Core", "Combined", "XBAR", "SYS", "Video"]
AT = {test: i for i, test in enumerate(TOP_ROW)}
OPENS_ON = TOP_ROW[0]


def tool(name, arguments):
    request = urllib.request.Request(
        f"http://127.0.0.1:{PORT}/mcp",
        data=json.dumps({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": arguments}}).encode(),
        headers={"Content-Type": "application/json", "Accept": "application/json, text/event-stream"})
    try:
        body = urllib.request.urlopen(request, timeout=20).read().decode()
    except socket.timeout:
        raise Failed(f"the window hasn't answered for 20 seconds ({name})") from None
    answer = json.loads(body) if body.lstrip().startswith("{") else json.loads(next(l[5:] for l in body.splitlines() if l.startswith("data:")))
    if "error" in answer or answer["result"].get("isError"):
        raise RuntimeError(f"{name}: {json.dumps(answer.get('error') or answer['result']['content'])}")
    return answer["result"]["content"]


def texts():
    """Every text on the screen, in the order of the element tree. The chart's name is none: only a screen reader has
    it."""
    tree = json.loads(tool("get_element_tree", {"elementHandle": ROOT, "maxElements": 2000})[0]["text"])
    out = []
    for element in tree["elements"]:
        for key in ("accessibleLabel", "accessibleValue"):
            if element.get(key) and element[key] != "Chart" and (not out or out[-1] != element[key]):
                out.append(element[key])
    return out


def click(element_id, n=0):
    found = json.loads(tool("find_elements_by_id", {"windowHandle": ROOT, "elementsId": element_id})[0]["text"])
    tool("click_element", {"elementHandle": found["elementHandles"][n]})


def press(key):
    """Presses and releases a key: "\\t" is Tab, " " the space bar."""
    tool("dispatch_key_event", {"windowHandle": ROOT, "text": key})


# Slint's codes for the keys that aren't letters.
UP, DOWN, HOME, END, PAGE_DOWN = "\uf700", "\uf701", "\uf729", "\uf72b", "\uf72d"


def turn_the_wheel(x, y, delta):
    """A positive `delta` turns it up."""
    tool("dispatch_pointer_scroll", {"windowHandle": ROOT, "position": {"x": x, "y": y}, "deltaX": 0, "deltaY": delta})


def shot(name):
    if SHOTS:
        with open(os.path.join(SHOTS, name + ".png"), "wb") as f:
            f.write(picture())


def picture():
    """The window as it is drawn, as the bytes of a PNG file."""
    return next(base64.b64decode(part["data"]) for part in tool("take_screenshot", {"windowHandle": ROOT}) if part.get("type") == "image")


def pixels(png):
    """The rows of a PNG file, each a list of (red, green, blue). Only for 8 bits per colour, not interlaced."""
    at, body, header = 8, b"", None
    while at < len(png):
        length, kind = struct.unpack(">I4s", png[at:at + 8])
        if kind == b"IHDR":
            header = struct.unpack(">IIBBBBB", png[at + 8:at + 8 + length])
        elif kind == b"IDAT":
            body += png[at + 8:at + 8 + length]
        at += 12 + length
    width, height, depth, colour, _, _, interlaced = header
    if depth != 8 or colour not in (2, 6) or interlaced:
        raise RuntimeError(f"a kind of PNG this script can't read: {header}")
    n = 3 if colour == 2 else 4
    raw, stride, rows, above = zlib.decompress(body), width * n, [], bytearray(width * n)
    for y in range(height):
        kind, line = raw[y * (stride + 1)], bytearray(raw[y * (stride + 1) + 1:(y + 1) * (stride + 1)])
        for i in range(stride):
            left, up, corner = line[i - n] if i >= n else 0, above[i], above[i - n] if i >= n else 0
            if kind == 1:
                line[i] = (line[i] + left) & 255
            elif kind == 2:
                line[i] = (line[i] + up) & 255
            elif kind == 3:
                line[i] = (line[i] + (left + up) // 2) & 255
            elif kind == 4:
                a, b, c = abs(up - corner), abs(left - corner), abs(left + up - 2 * corner)
                line[i] = (line[i] + (left if a <= b and a <= c else up if b <= c else corner)) & 255
        rows.append([tuple(line[x * n:x * n + 3]) for x in range(width)])
        above = line
    return rows


def without_a_card():
    """The environment that hides the PC's card from a program: empty files that are found before the libraries of
    NVIDIA's driver, and no driver for Vulkan."""
    folder = os.path.join(WORK, "no-driver")
    os.makedirs(folder, exist_ok=True)
    for library in ("libcuda.so.1", "libnvidia-ml.so.1", "libnvcuvid.so.1", "libnvidia-encode.so.1"):
        open(os.path.join(folder, library), "w").close()
    return [f"LD_LIBRARY_PATH={folder}", "VK_ICD_FILENAMES=/dev/null", "VK_DRIVER_FILES=/dev/null"]


def start(name, fake, env=(), on="Combined", runs=None):
    """Starts the window. Returns its process and the folder for its runs: `runs`, or one for this check.

    The window opens on the first test in the top row. Most checks are of Combined, which has every kind of row, so
    its button is clicked here. `on=None` leaves the window as it opened.

    `fake=None` starts a window without any variable that changes a run. Its loads would be the real ones, so the card
    is hidden from it."""
    runs = runs or os.path.join(WORK, name)
    # Another program on this port could be a window with real loads, and a click on its Start would load the card.
    if answers(PORT):
        raise RuntimeError(f"another program answers on port {PORT}: end it, or set CHECK_PORT to another port")
    # `STRESS_...` variables that are set in the shell don't apply here. `end_what_was_started` finds processes by
    # CHECK_WORK.
    variables = {name: value for name, value in os.environ.items() if not name.startswith("STRESS_")}
    variables.update(SLINT_BACKEND="headless", SLINT_MCP_PORT=PORT, STRESS_FAKE=fake, STRESS_CLOCKS="fake", STRESS_GUI_NO_COPY="1", CHECK_WORK=WORK, LD_LIBRARY_PATH=STANDIN)
    if fake is None:
        del variables["STRESS_FAKE"], variables["STRESS_CLOCKS"]
        env = [*env, *without_a_card()]
    variables.update(e.split("=", 1) for e in env)
    with open(SAID, "ab") as said:
        app = subprocess.Popen([APP, "--runs", runs], env=variables, stdout=subprocess.DEVNULL, stderr=said)
    for _ in range(100):
        if app.poll() is not None:
            raise RuntimeError(f"the window ended with {app.returncode} while it was starting")
        try:
            tool("list_windows", {})
            break
        except Failed:
            # It has taken the port and doesn't answer. Asking again would take another 20 seconds each time.
            app.kill()
            raise
        except Exception:
            time.sleep(0.1)
    else:
        app.kill()
        raise RuntimeError("the window didn't start")
    # A window that was started to show a run file stays on that run.
    if on and on != OPENS_ON and "STRESS_GUI_OPEN" not in variables:
        for _ in range(50):
            try:
                click("Segment::root", AT[on])
                if lit() == [on]:
                    break
            except Failed:
                app.kill()
                raise
            except Exception:
                pass
            time.sleep(0.1)
        else:
            app.kill()
            raise RuntimeError(f"the window opened and {on} couldn't be chosen")
    return app, runs


def answers(port):
    """Whether a program listens on this port."""
    try:
        socket.create_connection(("127.0.0.1", int(port)), timeout=1).close()
        return True
    except OSError:
        return False


def end_what_was_started():
    """Ends the windows of this script and every process that they have started, and waits until they are gone. An
    engine or a load whose window is gone is found by CHECK_WORK, which it inherits."""
    def left():
        for pid in filter(str.isdigit, os.listdir("/proc")):
            try:
                with open(f"/proc/{pid}/environ", "rb") as f:
                    if f"CHECK_WORK={WORK}".encode() in f.read().split(b"\0") and int(pid) != os.getpid() and alive(int(pid)):
                        yield int(pid)
            except OSError:
                pass
    for _ in range(50):
        found = list(left())
        if not found:
            return
        for pid in found:
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
        time.sleep(0.05)


def end_of(runs):
    """The last line of the newest run file."""
    files = sorted(os.listdir(runs)) if os.path.isdir(runs) else []
    if not files:
        return {}
    with open(os.path.join(runs, files[-1])) as f:
        return json.loads(f.read().strip().splitlines()[-1])


def children(pid):
    return [int(p) for p in subprocess.run(["pgrep", "-P", str(pid)], capture_output=True, text=True).stdout.split()]


def alive(pid):
    try:
        with open(f"/proc/{pid}/stat") as f:
            return f.read().split()[2] != "Z"
    except OSError:
        return False


class Failed(Exception):
    pass


class Skipped(Exception):
    """There is nothing here that the check could look at."""


# The exit code of the script for a check that was skipped.
SKIPPED = 77


def expect(screen, *wanted):
    """Checks that each text is on the screen. One that starts with ! must not be, and one that starts with = must be
    all there is."""
    joined = " | ".join(screen)
    for text in wanted:
        # The button's label has to be a whole text, because others contain it: "Stop on error", "Started".
        if text in ("Start", "Stop"):
            if text not in screen:
                raise Failed(f"the button should say {text}:\n  {joined}")
            continue
        if text.startswith("="):
            if text[1:] != joined:
                raise Failed(f"the screen should have '{text[1:]}' and nothing else:\n  {joined}")
        elif text.startswith("!"):
            if text[1:] in joined:
                raise Failed(f"'{text[1:]}' is on the screen:\n  {joined}")
        elif text not in joined:
            raise Failed(f"'{text}' is not on the screen:\n  {joined}")


# Every window of this script has pretend loads and made-up clocks, which variables set. So each of its tests is marked
# as modified, also before it is started.
MODIFIED = "Modified test: STRESS_FAKE, STRESS_CLOCKS"
# The colour of that mark, which nothing else in the window has (`Theme.warning` in ui/app.slint).
WARNING = (0xf2, 0xc1, 0x4e)

# The colour of errors (`Theme.error`): the result, the load's row and the line in the chart.
ERROR = (0xff, 0x6b, 0x70)
# The window's background (`Theme.surface`).
BACKGROUND = (0x17, 0x16, 0x15)
# `Theme.text`
BRIGHT = (0xf4, 0xf1, 0xed)
# The line around a button that isn't lit (`Theme.rule`).
PLAIN = (0x37, 0x34, 0x32)
# The chart's background and the time's grid lines (gui/src/chart.rs).
PLOT, GRID = (0x12, 0x12, 0x12), (0x21, 0x21, 0x20)

# The strips of the two measured clocks in a chart with readings. The made-up clocks are below 3,000 MHz.
MEASURED = "XBAR clock | MHz | 3,000 | 0 | SYS clock | MHz | 3,000 | 0 | "

# name: (test's place in the row of five, pretend loads, seconds until Stop or None, seconds to wait for the end,
#        extra environment, texts while it runs, texts at the end, the run file's result)
RUNS = {
    "clean": (AT["Combined"], "xbar=", 4, 3, [], ["Stop", "Running XBAR + SYS + Video", "XBAR | running | 4,000 GB/s", "SYS | running | 150.0 GB/s", "Video | running | 170 fps", "Saving to ",
                                     " MHz | XBAR clock | 2,7", " MHz | SYS clock | ", " MHz | Video clock | ", " W | Power | ", " °C | Temperature | XBAR | GB/s | 4,500 | 0 | SYS | GB/s | 160 | 0 | Video | fps | 180 | 0 | " + MEASURED + "Video clock | MHz | ", " | Power | W | ", " | Temperature | °C | ", " | 0:00 | 0:10 | 0:20 | 0:30 | 0:40 | 0:50 | ", "!Core clock"],
              ["Start", "No Errors Found", "XBAR | stopped | 0:04", "Video | stopped | 0:04", " MHz | Highest XBAR clock | 2,7", " MHz | Highest SYS clock | ", " MHz | Highest video clock | ", " W | Highest power | ", " °C | Highest temperature | XBAR | GB/s | 4,500 | 0 | SYS | GB/s | ", " | 0 | " + MEASURED + "Video clock | MHz | ", "Saved to ", " | 0:00 | 0:01 | 0:02 | 0:03 | ", "!ore clock"], "no_errors"),
    "wrong-data": (AT["Combined"], "sys=error@2", None, 5, [], [], ["Error in SYS after 0:02: wrong data.", "!pretend", "XBAR | stopped | 0:02", "SYS | error | 0:02", "Time tested: 0:02"], "error"),
    "driver-error": (AT["XBAR"], "xbar=driver@2", None, 5, [], [], ["Error in XBAR after 0:02: the driver reported an error.", "!pretend", "XBAR | error | 0:02"], "error"),
    "crash": (AT["Video"], "video=crash@2", None, 5, [], [], ["Error in Video after 0:0", ": it ended unexpectedly.", "!exit status", "Video | error | 0:0"], "error"),
    "hang": (AT["SYS"], "sys=hang@1", None, 6, ["STRESS_HANG_SECS=2"], [], ["Error in SYS after 0:03: it stopped responding.", "!reported nothing", "SYS | error | 0:03"], "error"),
    "left-out": (AT["Combined"], "sys=unavailable", 4, 3, [], ["Running XBAR + Video", "SYS | isn't running: it couldn't start | Video", "!pretend", "XBAR | GB/s | 4,500 | 0 | Video | fps | 180 | 0 | XBAR clock | MHz | 3,000 | 0 | Video clock | MHz | ", "!SYS | GB/s", "!SYS clock"],
                 ["No Errors Found", "XBAR | stopped | 0:04", "SYS | didn't run: it couldn't start | Video | stopped | 0:04", "!pretend", "XBAR | GB/s | 4,500 | 0 | Video | fps | 180 | 0 | XBAR clock | MHz | 3,000 | 0 | Video clock | MHz | ", "!SYS | GB/s", "!SYS clock"], "no_errors"),
    "left-out-later": (AT["Combined"], "sys=unavailable@1.2", 4, 3, [], ["Running XBAR + Video", "SYS | isn't running: "], ["No Errors Found", "XBAR | stopped | 0:04", "SYS | 0:01, then stopped: "], "no_errors"),
    "video-stuck": (AT["Combined"], "video=stuck@0.2", 4, 3, [], ["Running XBAR + SYS", "Video | isn't running: the driver didn't answer | ", "!pretend", "!in a row", "SYS | GB/s | 160 | 0 | " + MEASURED + "Video clock | MHz | ", "!Video | fps"],
                    ["No Errors Found", "SYS | stopped | 0:04", "Video | 0:01, then stopped: the driver didn't answer | ", "!pretend", "!in a row", "SYS | GB/s | 160 | 0 | " + MEASURED + "Video clock | MHz | ", "!Video | fps"], "no_errors"),
    "no-reference": (AT["Combined"], "video-ref=unreproducible@0.1", 3, 3, [], ["Running XBAR + SYS", "Video | isn't running: its output wasn't repeatable | ", "!pretend", " W | Power | ", "SYS | GB/s | 160 | 0 | " + MEASURED + "Power | W | ", "!ideo clock"],
                     ["No Errors Found", "Video | didn't run: its output wasn't repeatable | ", "!pretend", " W | Highest power | ", "SYS | GB/s | 160 | 0 | " + MEASURED + "Power | W | ", "!ideo clock"], "no_errors"),
    "nothing-ran": (AT["XBAR"], "xbar=unavailable", None, 3, [], [], ["Start", "Nothing Ran", "XBAR | didn't run: it couldn't start", "!pretend", "!Time tested", "!Temperature", "!GB/s"], "nothing_ran"),
    "counted": (AT["Core"], "core=counted@1,counted@2", 4, 3, [], ["Running Core", "!pretend", "Core | running, wrong data 2 times | 40 fps", " MHz | Core clock | ", " °C | Temperature | Core | fps | ", " | Core clock | MHz | ", "!ideo clock"],
                ["Errors in Core: wrong data 2 times in 0:04. | ", "!pretend", "!told to go on", "Core | stopped, wrong data 2 times | 0:04"], "errors_counted"),
    "stopped-while-preparing": (AT["Combined"], "video-ref=done@6", 2, 2.5, [], ["Preparing the test ...", "XBAR | waiting | SYS | waiting | Video | starting", "!Time tested"], ["Nothing Ran", "XBAR | didn't run | SYS | didn't run | Video | didn't run", "!XBAR clock", "!SYS clock"], "nothing_ran"),
}


def run(name):
    index, fake, stop_after, wait, env, live, end, result = RUNS[name]
    app, runs = start(name, fake, env, on=TOP_ROW[index])
    try:
        if result == "errors_counted":
            click("AppWindow::stop-on-error")
        click("AppWindow::start-stop")
        if stop_after is not None:
            time.sleep(stop_after)
            shot(name + "-running")
            expect(texts(), *live)
            click("AppWindow::start-stop")
        time.sleep(wait)
        shot(name)
        screen = texts()
        try:
            expect(screen, "Start", *end)
        except Failed:
            # Before the click on Stop, a picture is taken and the texts are read. On a busy PC that takes long enough
            # for a test that was to run four seconds to run five.
            if stop_after != 4 or not any("0:04" in text for text in end):
                raise
            expect(screen, "Start", *(text.replace("0:04", "0:05") for text in end))
        if result != "nothing_ran":
            # The texts are the same if nothing is drawn in the chart. It has the readings and, at each error, a line
            # one pixel wide through all strips. An error that ends the test is at the chart's right edge.
            rows, errors = the_plots_pixels(), {"error": 1, "errors_counted": 2}.get(result, 0)
            if not any(charted(colour) for row in rows for colour in row):
                raise Failed("the chart is empty")
            if in_red(rows) < errors * (len(rows) - 8) or in_red(rows) and not errors:
                raise Failed(f"in a chart {len(rows)} pixels high, {errors} error{'' if errors == 1 else 's'} should have a red line from top to bottom: {in_red(rows)} red pixels")
        if end_of(runs).get("result") != result:
            raise Failed(f"the run file ends with {end_of(runs)}, not with the result {result}")
    finally:
        app.terminate()
        app.wait()


def closing_the_window_stops_the_test():
    app, runs = start("close", "xbar=", ["STRESS_GUI_CLOSE_AFTER=3"])
    click("AppWindow::start-stop")
    time.sleep(1.5)
    engine = children(app.pid)
    loads = [c for e in engine for c in children(e)]
    if len(engine) != 1 or len(loads) != 3:
        raise Failed(f"expected one engine and three loads, found {engine} and {loads}")
    code = app.wait(timeout=30)
    if code != 0 or any(alive(p) for p in engine + loads):
        raise Failed(f"the window program ended with {code}; still alive: {[p for p in engine + loads if alive(p)]}")
    if end_of(runs).get("result") != "no_errors":
        raise Failed(f"the run file ends with {end_of(runs)}")


def a_window_that_is_killed_leaves_no_test_running():
    app, runs = start("killed", "xbar=")
    click("AppWindow::start-stop")
    time.sleep(2)
    engine = children(app.pid)
    loads = [c for e in engine for c in children(e)]
    app.kill()
    app.wait()
    time.sleep(3)
    if any(alive(p) for p in engine + loads):
        raise Failed(f"still alive after the window was killed: {[p for p in engine + loads if alive(p)]}")
    # The engine saw its input close, stopped the test and completed the run file.
    if end_of(runs).get("result") != "no_errors":
        raise Failed(f"the run file ends with {end_of(runs)}")


def an_engine_that_is_killed_is_an_unfinished_run():
    app, runs = start("engine-killed", "xbar=")
    try:
        click("AppWindow::start-stop")
        time.sleep(2)
        engine = children(app.pid)
        loads = [c for e in engine for c in children(e)]
        os.kill(engine[0], signal.SIGKILL)
        time.sleep(1.5)
        shot("engine-killed")
        expect(texts(), "Start", "This run didn't finish. | " + MODIFIED + " | Time tested: 0:0")
        if any(alive(p) for p in loads):
            raise Failed("loads outlived their engine")
        # A new test can be started after that.
        click("AppWindow::start-stop")
        time.sleep(2)
        expect(texts(), "Stop", "Running XBAR + SYS + Video", "!This run didn't finish.")
        click("AppWindow::start-stop")
        time.sleep(1.5)
        expect(texts(), "Start", "No Errors Found")
    finally:
        app.terminate()
        app.wait()


def a_run_that_cannot_be_saved_says_so():
    blocker = os.path.join(WORK, "blocker")
    with open(blocker, "w") as f:
        f.write("in the way")
    app, _ = start("not-saved", "xbar=", runs=f"{blocker}/runs")
    try:
        click("AppWindow::start-stop")
        time.sleep(2)
        shot("not-saved")
        expect(texts(), "Running XBAR + SYS + Video", 'Couldn\'t save the run in the "runs" folder. | ', "!" + WORK, "!os error", "!Saving to")
    finally:
        app.terminate()
        app.wait()


def the_other_tests_cannot_be_chosen_while_one_runs():
    app, runs = start("locked", "xbar=")
    try:
        shot("start")
        # The window opens on the chosen test, not started.
        expect(texts(), not_started())
        click("AppWindow::start-stop")
        time.sleep(1)
        click("Segment::root", AT["Core"])
        time.sleep(0.3)
        if lit() != ["Combined"]:
            raise Failed(f"a click on another test while one runs should change nothing: {lit()}")
        click("AppWindow::start-stop")
        time.sleep(1.5)
        click("Segment::root", AT["Core"])
        time.sleep(0.3)
        # After the test has ended another one can be chosen. Its page shows that test, not started.
        if lit() != ["Core"]:
            raise Failed(f"once the test has ended another one can be chosen: {lit()}")
        expect(texts(), not_started("Core"))
        # The run that ended is on the page of its own test.
        click("Segment::root", AT["Combined"])
        time.sleep(0.3)
        expect(texts(), "Combined  ·  started ", "No Errors Found")
    finally:
        app.terminate()
        app.wait()


def each_test_has_a_page_with_its_last_run():
    """A test's button opens that test's page: its last run in this window, or the test as it is before a run. A run
    that has ended stays on the page of its own test only, until that test is started again or the window is
    closed."""
    app, runs = start("pages", "xbar=")

    def choose(i):
        click("Segment::root", i)
        time.sleep(0.4)

    def run_it(secs):
        click("AppWindow::start-stop")
        time.sleep(secs)
        click("AppWindow::start-stop")
        time.sleep(1.5)
        return texts(), the_plots_pixels()

    def is_on(page, test, said):
        if (texts(), the_plots_pixels()) != page:
            raise Failed(f"{said}, as it was, with its chart:\n  {' | '.join(texts())}\n  and not\n  {' | '.join(page[0])}")
        if lit() != [test] or marked():
            raise Failed(f"{said}, with {test} lit and no button marked: lit {lit()}, marked {marked()}")

    try:
        time.sleep(0.5)
        # Combined is run and stopped: its page has the result.
        combined = run_it(4)
        expect(combined[0], "History | About | Start | Combined  ·  started ", "No Errors Found", "XBAR | stopped | 0:0", "SYS | stopped | 0:0", "Saved to ")
        if not any(charted(colour) for row in combined[1] for colour in row):
            raise Failed("the chart of the run that ended is empty")
        shot("pages-combined")
        # The page of another test shows that test, not started. The Combined button brings its result back.
        for i, test in [(AT["XBAR"], "XBAR"), (AT["Core"], "Core")]:
            choose(i)
            expect(texts(), not_started(test))
            if lit() != [test]:
                raise Failed(f"{test} was clicked and should be the lit button: {lit()}")
            shot("pages-" + test.lower())
            choose(AT["Combined"])
            is_on(combined, "Combined", f"back from {test}, the page of Combined should have its run")

        # XBAR is run and stopped. Both tests now have their own result, and SYS has none.
        choose(AT["XBAR"])
        xbar = run_it(3)
        expect(xbar[0], "History | About | Start | XBAR  ·  started ", "No Errors Found", "XBAR | stopped | 0:0", "!SYS | stopped", "Saved to ")
        choose(AT["Combined"])
        is_on(combined, "Combined", "after a run of XBAR, the page of Combined should have its own run")
        choose(AT["SYS"])
        expect(texts(), not_started("SYS"))
        choose(AT["XBAR"])
        is_on(xbar, "XBAR", "the page of XBAR should have its run")

        # From the history and the About page a test's button opens that test's page. In the history the newest run is
        # first, and the one before it is read from its file.
        history("XBAR")
        rows = listed()
        if len(rows) != 2 or " | XBAR | " not in rows[0] or " | Combined | " not in rows[1]:
            raise Failed(f"the list should have the run of XBAR and under it the run of Combined: {rows}")
        choose(AT["Combined"])
        is_on(combined, "Combined", "from the history, the page of Combined should have its run")
        about("Combined")
        choose(AT["XBAR"])
        is_on(xbar, "XBAR", "from the About page, the page of XBAR should have its run")
        # The row of the newest run opens its test's page, as that test's button does.
        choose(AT["Combined"])
        history("Combined")
        click("RunRow::root", 0)
        time.sleep(0.5)
        is_on(xbar, "XBAR", "the first row of the history should open the page of XBAR")
        # The run of Combined is opened from its file, like any run in the history.
        history("XBAR")
        click("RunRow::root", 1)
        time.sleep(0.5)
        expect(texts(), "‹ History | Combined  ·  started ", "No Errors Found")
        if lit() != ["History"] or marked() != ["XBAR"]:
            raise Failed(f"a run of the history is on the screen: History should be lit and XBAR marked: lit {lit()}, marked {marked()}")

        # A test that is started again shows the new run in place of the old one. The other test keeps its own.
        choose(AT["Combined"])
        is_on(combined, "Combined", "from a run of the history, the page of Combined should have its run")
        again = run_it(2)
        expect(again[0], "History | About | Start | Combined  ·  started ", "No Errors Found", "Saved to ")
        if again[0] == combined[0]:
            raise Failed(f"Combined was started again, and its page has the run before:\n  {' | '.join(again[0])}")
        choose(AT["XBAR"])
        is_on(xbar, "XBAR", "after another run of Combined, the page of XBAR should have its own run")
        choose(AT["Combined"])
        is_on(again, "Combined", "the page of Combined should have its last run")
        if len(os.listdir(runs)) != 3:
            raise Failed(f"three tests were run, and the runs folder has {sorted(os.listdir(runs))}")
    finally:
        app.terminate()
        app.wait()


def a_run_with_known_values(path, counted=None, logged=False, ended_by=None, finished=True):
    """Writes a run file whose chart is known in advance: 130 seconds, with a reading every half second.

    The test begins at 10 s, and so does the chart. SYS reports wrong data at 110 s, which ends the test. Before and
    after the test the power is 80 W and the core clock 800 MHz, as on an idle card. During it they are 300 W and
    3,000 MHz, except for one reading of 320 W and 3,200 MHz at 70 s. The Video load is left out, so neither its speed
    nor the video clock is shown.

    The XBAR and SYS clocks are measured ones, which are shown as the mean of a second: two readings here. In the test
    the XBAR clock alternates between 2,700 and 2,720 MHz and the SYS clock between 2,760 and 2,780, shown as level
    lines at 2,710 and 2,770. Before and after it they alternate between 1,400 and 2,740 MHz, shown as 2,070, and
    between 1,480 and 2,790, shown as 2,135. So the highest single readings are outside the test.

    With `counted`, the test runs with "Stop on error" off: each load that it names reports wrong data at the times
    given for it, and the test is stopped at 110 s. With `logged`, Windows has logged an error of the driver. With
    `ended_by`, a load and a kind of error, such an error ends that test at 110 s. Without `finished`, the file has
    no end, as after a PC crash."""
    lines = [{"t": 0.0, "type": "run_start", "v": 1, "gpu": "A card", "driver": "1.0", "test": "combined", "started": "2026-12-19 10:00:00", "loads": ["xbar", "sys", "video"],
              "stop_on_error": counted is None, "clocks": ["xbar", "sys"]},
             {"t": 0.0, "type": "test_start", "loads": ["xbar", "sys", "video"]},
             {"t": 0.1, "type": "load_left_out", "load": "video", "reason": "made up"}]
    for i in range(1, 261):
        t = i / 2
        tested = 10 < t <= 110
        sample = {"t": t, "type": "sample", "temp": 60, "watts": 320.0 if t == 70 else 300.0 if tested else 80.0, "core": 3200 if t == 70 else 3000 if tested else 800, "mem": 14000, "video": 2700, "limit": 0}
        low = i % 2 == 0
        sample.update(xbar_mhz=(2700.0 if low else 2720.0) if tested else (1400.0 if low else 2740.0), sys_mhz=(2760.0 if low else 2780.0) if tested else (1480.0 if low else 2790.0))
        if tested:
            sample.update(xbar_gbs=4000.0, sys_gbs=150.0)
        if t == 10:
            lines += [{"t": 10.0, "type": "load_ready", "load": load, "info": ""} for load in ("xbar", "sys")]
        lines.append(sample)
        if t == 110 and counted is None:
            lines += [{"t": 110.0, "type": "error", "load": "sys", "kind": "wrong_data", "what": "2 wrong words"},
                      {"t": 110.0, "type": "test_error", "load": "sys", "kind": "wrong_data", "during": "the test", "after_secs": 100.0, "detail": "2 wrong words"}]
        if t == 110 and ended_by:
            lines.append({"t": 110.0, "type": "test_error", "load": ended_by[0], "kind": ended_by[1], "during": "the test", "after_secs": 100.0, "detail": "made up"})
        if t == 110:
            lines.append({"t": 110.0, "type": "test_end"})
    if counted is None:
        lines.append({"t": 130.0, "type": "run_end", "result": "error", "load": "sys", "kind": "wrong_data", "during": "the test", "after_secs": 100.0, "tested_secs": {"xbar": 100.0, "sys": 100.0}})
    else:
        lines += [{"t": t, "type": "counted", "load": load, "kind": "wrong_data", "what": "2 wrong words"} for load in counted for t in counted[load]]
        lines.sort(key=lambda line: line["t"])
        if logged:
            lines.append({"t": 130.0, "type": "windows_event", "time": "2026-12-19T10:01:00Z", "source": "nvlddmkm", "id": 153, "text": "made up"})
        result = {"result": "error", "load": ended_by[0], "kind": ended_by[1], "during": "the test", "after_secs": 100.0} if ended_by else {"result": "errors_counted"}
        if finished:
            lines.append({"t": 130.0, "type": "run_end", **result, "counted": {load: len(times) for load, times in counted.items()}, "tested_secs": {"xbar": 100.0, "sys": 100.0}})
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w") as f:
        f.write("".join(json.dumps(line) + "\n" for line in lines))


def the_plot():
    """The chart's image: its handle, the position of its top left corner in the window, and its size."""
    found = json.loads(tool("find_elements_by_id", {"windowHandle": ROOT, "elementsId": "ChartArea::plot"})[0]["text"])
    if not found["elementHandles"]:
        raise Failed("there is no chart on the screen")
    is_at = json.loads(tool("get_element_properties", {"elementHandle": found["elementHandles"][0]})[0]["text"])
    return found["elementHandles"][0], is_at["absolutePosition"], is_at["size"]


def time_labels():
    """The chart's time labels, in seconds from the start of the test. The pointer has to be off the chart."""
    found = re.search(r"Temperature \| °C \| [\d,]+ \| [\d,]+ \| ((?:[\d:]+ \| )+)", " | ".join(texts()))
    if not found:
        raise Failed("the chart has no time labels")
    return [sum(int(part) * 60 ** i for i, part in enumerate(reversed(label.split(":")))) for label in found.group(1).split(" | ") if label]


def drawn_from_to():
    """The first and last column of the plots in which a line is drawn. The pointer has to be off the chart."""
    columns = [x for row in the_plots_pixels() for x, colour in enumerate(row) if charted(colour)]
    if not columns:
        raise Failed("no series is drawn")
    return min(columns), max(columns)


def of_a_series(new, old):
    """Whether a pixel that was `old` has changed as a line or its shade would change it: more green or blue, and by
    more than the change in red. A grid line that appears or disappears changes all three alike."""
    rise = max(new[1] - old[1], new[2] - old[2])
    return rise > 0 and rise > new[0] - old[0]


def down_a_strip(part, height, scale=1):
    """How many rows below the top of a strip this part of its axis (0 to 1) is. The axis has a margin of 5 pixels
    above and below."""
    room = 5 * scale
    return (1 - part) * (height - 1 - 2 * room) + room + 0.5


def charted(colour):
    """Whether a pixel has the colour of a line, or a mix of it and the background. The lines are aqua, blue and
    green, all with little red. The shade under a line has less than a third of its colour and doesn't count."""
    return max(colour[1:]) > 130 and colour[0] < 120


def the_plots_pixels(png=None):
    """The rows of the chart's image as drawn on the screen, or in this picture of it. Only for a scale of 1."""
    _, corner, size = the_plot()
    left, top = round(corner["x"]), round(corner["y"])
    return [row[left:left + round(size["width"])] for row in pixels(png or picture())[top:top + round(size["height"])]]


def in_red(rows):
    """How many pixels of a picture have the colour of errors itself."""
    return sum(1 for row in rows for colour in row if colour == ERROR)


def a_saved_run_is_charted(scale="1"):
    """Six strips of known values: their texts, the picture, and what the pointer, the wheel and dragging do."""
    name = "chart" if scale == "1" else "chart-scaled"
    file = os.path.join(WORK, name, "known.jsonl")
    a_run_with_known_values(file)
    app, _ = start(name, "xbar=", [f"STRESS_GUI_OPEN={file}"] + ([] if scale == "1" else ["SLINT_BACKEND=winit-software", f"SLINT_SCALE_FACTOR={scale}"]))
    try:
        time.sleep(0.5 if scale == "1" else 1.5)
        if json.loads(tool("get_window_properties", {"windowHandle": ROOT})[0]["text"])["scaleFactor"] != float(scale):
            raise Failed(f"the window isn't drawn at a scale of {scale}")
        shot(name)
        # Each strip has its name, its unit and the values at its top and bottom edge: a round number above the
        # highest reading of the test, and zero. The chart begins with the test, at 0:00. Above the chart are the
        # highest values of the two measured clocks, the power and the temperature. The highest of a measured clock is
        # its level during the test, although single idle readings are higher.
        expect(texts(), "Error in SYS after 1:40: wrong data.", "2,710 MHz | Highest XBAR clock | 2,770 MHz | Highest SYS clock | 320 W | Highest power | 60 °C | Highest temperature | "
               "XBAR | GB/s | 4,500 | 0 | SYS | GB/s | 160 | 0 | " + MEASURED + "Power | W | 350 | 0 | "
               "Temperature | °C | 70 | 0 | 0:00 | 0:15 | 0:30 | 0:45 | 1:00 | 1:15 | 1:30 | 1:45 | Run file", "!Video | fps", "!ideo clock", "!ore clock")
        plot, corner, size = the_plot()
        scale = float(scale)
        at = lambda t, down=0.5: {"x": corner["x"] + (t - 10) / 120 * size["width"], "y": corner["y"] + down * size["height"]}

        # The picture: six strips, with 6 pixels between them, fill the height of the plot.
        rows = pixels(picture())
        left, top, width = round(corner["x"] * scale), round(corner["y"] * scale), round(size["width"] * scale)
        gap = round(6 * scale)
        strip = (round(size["height"] * scale) - 5 * gap) // 6
        series = charted
        marker = lambda colour: colour == ERROR
        column = lambda t: left + int((t - 10) / 120 * width)
        strip_rows = lambda i: range(top + i * (strip + gap), top + i * (strip + gap) + strip)
        drawn = lambda i, t: [y - strip_rows(i)[0] for y in strip_rows(i) if series(rows[y][column(t)])]
        if not all(marker(rows[y][column(110)]) for y in range(top, top + 6 * strip + 5 * gap)):
            raise Failed("the error at 110 s isn't marked through every strip")
        if any(marker(rows[y][column(t)]) for t in (60, 109, 111) for y in range(top, top + 6 * strip + 5 * gap)):
            raise Failed("there is a marker where no error was")
        for i, what in enumerate(["XBAR", "SYS", "XBAR clock", "SYS clock", "Power", "Temperature"]):
            if not drawn(i, 60) or not drawn(i, 11) or (i < 2 and drawn(i, 120)):
                raise Failed(f"the {what} strip isn't drawn where it has values, and only there: {drawn(i, 11)}, {drawn(i, 60)}, {drawn(i, 120)}")
        # The power's axis goes from 0 to 350 W. The 300 W of the test, the one reading of 320 W and the idle 80 W
        # after the test have to be at the matching heights.
        level, spike, idle = drawn(4, 60), drawn(4, 70), drawn(4, 125)
        rows_down = lambda watts: down_a_strip(watts / 350, strip, scale)
        close = lambda found, watts: found and abs(found[0] - rows_down(watts)) <= 2 * scale
        if not (close(level, 300) and close(spike, 320) and close(idle, 80) and len(level) <= 3 * scale):
            raise Failed(f"the power isn't drawn to its axis: at 300 W rows {level}, at 320 W rows {spike}, idle rows {idle}, of {strip}. "
                         f"Expected from rows {rows_down(300):.1f}, {rows_down(320):.1f} and {rows_down(80):.1f}")
        # A measured clock's axis goes from 0 to 3,000 MHz. In the test the line is level at the mean of its two
        # readings, and idle at the mean of its two levels.
        for i, what, tested, resting in ((2, "XBAR", 2710, 2070), (3, "SYS", 2770, 2135)):
            level, idle = drawn(i, 60), drawn(i, 125)
            mhz_down = lambda mhz: down_a_strip(mhz / 3000, strip, scale)
            if not (level and abs(level[0] - mhz_down(tested)) <= 2 * scale and len(level) <= 3 * scale and idle and abs(idle[0] - mhz_down(resting)) <= 2 * scale):
                raise Failed(f"the {what} clock isn't drawn as the mean of a second: in the test rows {level}, idle rows {idle}, of {strip}. "
                             f"Expected from rows {mhz_down(tested):.1f} and {mhz_down(resting):.1f}")
        if scale != 1:
            # On a desktop the real pointer can be anywhere, so the pointer is only checked without a display.
            return

        # The pointer shows the readings at that time, each in the unit of its strip.
        tool("move_pointer", {"windowHandle": ROOT, "position": at(70)})
        time.sleep(0.3)
        shot(name + "-pointer")
        expect(texts(), "4,000 GB/s | 150.0 GB/s | 2,710 MHz | 2,770 MHz | 320 W | 60 °C | 1:00 | Run file")
        # At the left edge: the reading at the start of the test, and the loads' first speeds. Those were reported a
        # second later and count for the time since the start. Nothing from before the test is shown.
        tool("move_pointer", {"windowHandle": ROOT, "position": {"x": corner["x"], "y": corner["y"] + 5}})
        time.sleep(0.3)
        expect(texts(), "1:45 | 4,000 GB/s | 150.0 GB/s | 2,070 MHz | 2,135 MHz | 80 W | 60 °C | 0:00 | Run file")
        # On the error's line: what the error was. The time labels that it would cover are hidden.
        tool("move_pointer", {"windowHandle": ROOT, "position": at(110.3)})
        time.sleep(0.3)
        shot(name + "-error")
        expect(texts(), "2,710 MHz | 2,770 MHz | 300 W | 60 °C | 1:40 | SYS: wrong data | Run file", "!2 wrong words", "!1:45 | 4,000 GB/s")

        # The wheel zooms to a quarter of the time, around the time under the pointer. Seconds then have tenths.
        tool("move_pointer", {"windowHandle": ROOT, "position": at(70)})
        tool("dispatch_pointer_scroll", {"windowHandle": ROOT, "position": at(70), "deltaX": 0, "deltaY": 480})
        time.sleep(0.3)
        shot(name + "-zoomed")
        expect(texts(), "Temperature | °C | 70 | 0 | 0:45 | 0:50 | 0:55 | 1:05 | 1:10 | 4,000 GB/s", "320 W | 60 °C | 1:00.0 | Run file")
        # Dragging to the right by a quarter of the plot moves the time shown back by a quarter of its length.
        tool("drag_element", {"elementHandle": plot, "target": {"x": corner["x"] + 0.75 * size["width"], "y": corner["y"] + 0.5 * size["height"]}})
        tool("move_pointer", {"windowHandle": ROOT, "position": {"x": 5, "y": 5}})
        time.sleep(0.3)
        expect(texts(), "Temperature | °C | 70 | 0 | 0:40 | 0:45 | 0:50 | 0:55 | 1:00 | 1:05 | Run file")
        # A double click shows the whole run again.
        tool("click_element", {"elementHandle": plot, "action": "DoubleClick"})
        tool("move_pointer", {"windowHandle": ROOT, "position": {"x": 5, "y": 5}})
        time.sleep(0.3)
        expect(texts(), "Temperature | °C | 70 | 0 | 0:00 | 0:15 | 0:30 | 0:45 | 1:00 | 1:15 | 1:30 | 1:45 | Run file")
        # So does zooming out with the wheel.
        tool("dispatch_pointer_scroll", {"windowHandle": ROOT, "position": at(30), "deltaX": 0, "deltaY": 720})
        tool("dispatch_pointer_scroll", {"windowHandle": ROOT, "position": at(30), "deltaX": 0, "deltaY": -2400})
        tool("move_pointer", {"windowHandle": ROOT, "position": {"x": 5, "y": 5}})
        time.sleep(0.3)
        expect(texts(), "Temperature | °C | 70 | 0 | 0:00 | 0:15 | 0:30 | 0:45 | 1:00 | 1:15 | 1:30 | 1:45 | Run file")

        # A test that is started now replaces the run, with its own chart. It is the test that the window opened on,
        # because no other was chosen.
        click("AppWindow::start-stop")
        time.sleep(4)
        expect(texts(), f"Running {OPENS_ON}", "Core | fps | 45 | 0 | Core clock | MHz | ", "!2 wrong words")
        click("AppWindow::start-stop")
        time.sleep(1.5)
    finally:
        app.terminate()
        app.wait()


def errors_that_crowd_are_a_band_under_the_readings():
    """A test that goes on after errors can have many each second, and a line for each would cover the readings. So
    errors less than 4 pixels apart are drawn as a band: a tint behind the readings, with a line at its first and its
    last error. A single error has a line as usual."""
    file = os.path.join(WORK, "band", "known.jsonl")
    # Ten a second from 40 s to 70 s, which are 0.6 pixels apart, and a single one at 90 s.
    a_run_with_known_values(file, {"sys": [round(40 + i / 10, 1) for i in range(301)] + [90.0]})
    app, _ = start("band", "xbar=", [f"STRESS_GUI_OPEN={file}"])
    try:
        time.sleep(1)
        shot("band")
        expect(texts(), "Errors in SYS: wrong data 302 times in 1:40.", "SYS | stopped, wrong data 302 times | 1:40")
        _, corner, size = the_plot()
        rows = pixels(picture())
        left, top, width = round(corner["x"]), round(corner["y"]), round(size["width"])
        gap, strip = 6, (round(size["height"]) - 5 * 6) // 6
        column = lambda t: left + int((t - 10) / 120 * width)
        whole = range(top, top + 6 * strip + 5 * gap)
        tinted = lambda ground: tuple(round(is_ + (red - is_) * 0.4) for is_, red in zip(ground, ERROR))
        red, tinted_plot, tinted_gap, plot = ERROR, tinted(PLOT), tinted(BACKGROUND), PLOT
        for t in (40, 70, 90):
            if not all(rows[y][column(t)] == red for y in whole):
                raise Failed(f"there should be a red line through every strip at {t} s")
        for t in (45, 55.3, 65):
            seen = {rows[y][column(t)] for y in whole}
            # The time's grid lines are tinted too, so the columns that are checked are between them.
            if red in seen or tinted_plot not in seen or tinted_gap not in seen or plot in seen:
                raise Failed(f"at {t} s, inside the band, the strips and the gaps between them should be tinted and nothing more: {sorted(seen)}")
            for i in range(6):
                first = top + i * (strip + gap)
                if not any(charted(rows[y][column(t)]) for y in range(first, first + strip)):
                    raise Failed(f"at {t} s the line of strip {i + 1} should be over the band, in its own colour")
        for t in (30, 80, 100):
            seen = {rows[y][column(t)] for y in range(top, top + strip)}
            if any(colour[0] > 100 and colour[2] < 100 for colour in seen):
                raise Failed(f"at {t} s there was no error, and nothing red should be drawn: {sorted(seen)}")
    finally:
        app.terminate()
        app.wait()


def a_run_with_a_pause(path):
    """Writes the run file of an XBAR test that has readings every half second, but none from 0:30 to 1:30. Before the
    pause they are 2,000 GB/s, 100 W and 50 degrees, and after it 4,000 GB/s, 300 W and 80 degrees, until 2:00."""
    lines = [{"t": 0.0, "type": "run_start", "v": 1, "gpu": "A card", "driver": "1.0", "test": "xbar", "started": "2026-12-19 10:00:00", "loads": ["xbar"], "stop_on_error": True, "clocks": []},
             {"t": 0.0, "type": "load_ready", "load": "xbar", "info": ""}, {"t": 0.0, "type": "test_start", "loads": ["xbar"]}]
    for t in [i / 2 for i in range(1, 241) if not 60 < i < 180]:
        late = t >= 90
        lines.append({"t": t, "type": "sample", "temp": 80 if late else 50, "watts": 300.0 if late else 100.0, "core": 2000, "mem": 14000, "video": 2000, "limit": 0, "xbar_gbs": 4000.0 if late else 2000.0})
    lines += [{"t": 120.0, "type": "test_end"}, {"t": 120.0, "type": "run_end", "result": "no_errors", "tested_secs": {"xbar": 120.0}}]
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w") as f:
        f.write("".join(json.dumps(line) + "\n" for line in lines))


def a_time_without_readings_is_empty_up_to_the_charts_edge():
    """A chart that is zoomed in so that it ends inside a pause in the readings has nothing at its right edge: the next
    reading belongs to a later time."""
    file = os.path.join(WORK, "pause", "known.jsonl")
    a_run_with_a_pause(file)
    app, _ = start("pause", "xbar=", [f"STRESS_GUI_OPEN={file}"])
    try:
        time.sleep(0.5)
        _, corner, size = the_plot()
        # To a quarter of the two minutes, around the end of the first readings: from 0:22.5 to 0:52.5.
        turn_the_wheel(corner["x"] + 0.25 * size["width"], corner["y"] + size["height"] / 2, 480)
        tool("move_pointer", {"windowHandle": ROOT, "position": {"x": 5, "y": 5}})
        time.sleep(0.3)
        shot("pause")
        if time_labels() != [25, 30, 35, 40, 45, 50]:
            raise Failed(f"the chart should have been zoomed to 0:22 to 0:52: {time_labels()}")
        rows = the_plots_pixels()
        end = len(rows[0]) / 4
        drawn = [x for x in range(len(rows[0])) if any(charted(row[x]) for row in rows)]
        if not any(abs(x - end) <= 3 for x in drawn) or any(x > end + 3 for x in drawn):
            raise Failed(f"the readings end at column {end:.0f} of {len(rows[0])}, and nothing should be drawn after it: {[x for x in drawn if x > end - 3]}")
    finally:
        app.terminate()
        app.wait()


def a_run_that_video_dropped_out_of(path, cut_off=False):
    """Writes the run file of a Combined test whose Video load reported a speed while the loads got ready, and was left
    out before the test began at 6 s. The test ran for 20 seconds, or is cut off just as it begins."""
    lines = [{"t": 0.0, "type": "run_start", "v": 1, "gpu": "A card", "driver": "1.0", "test": "combined", "started": "2026-12-19 10:00:00", "loads": ["xbar", "sys", "video"], "stop_on_error": True, "clocks": []},
             {"t": 0.0, "type": "test_start", "loads": ["xbar", "sys", "video"]}]
    for t in [i / 2 for i in range(1, 53)]:
        sample = {"t": t, "type": "sample", "temp": 60, "watts": 300.0 if t > 6 else 80.0, "core": 2000, "mem": 14000, "video": 2000, "limit": 0}
        sample.update({"xbar_gbs": 4000.0, "sys_gbs": 150.0} if t > 6 else {"video_fps": 170.0} if t < 5 else {})
        if t == 5:
            lines.append({"t": 5.0, "type": "load_left_out", "load": "video", "reason": "out_of_memory", "detail": ""})
        lines.append(sample)
        if t == 6:
            lines += [{"t": 6.1, "type": "load_ready", "load": load, "info": ""} for load in ("xbar", "sys")]
            if cut_off:
                break
    if not cut_off:
        lines += [{"t": 26.0, "type": "test_end"}, {"t": 26.2, "type": "run_end", "result": "no_errors", "tested_secs": {"xbar": 20.0, "sys": 20.0, "video": 0.0}, "left_out": ["video"]}]
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w") as f:
        f.write("".join(json.dumps(line) + "\n" for line in lines))


def only_what_was_read_in_the_test_has_a_strip():
    """A load that was left out before the test began has no strip in the chart, also if it had reported a speed by then.
    A test that was cut off before its first reading has no chart."""
    file = os.path.join(WORK, "strips", "known.jsonl")
    a_run_that_video_dropped_out_of(file)
    app, _ = start("strips", "xbar=", [f"STRESS_GUI_OPEN={file}"])
    try:
        time.sleep(0.5)
        shot("strips")
        expect(texts(), "Video | didn't run: ", "Highest temperature | XBAR | GB/s | 4,500 | 0 | SYS | GB/s | 160 | 0 | Power | W | 350 | 0 | Temperature | °C | 70 | 0 | 0:00", "!Video | fps")
    finally:
        app.terminate()
        app.wait()
    a_run_that_video_dropped_out_of(file, cut_off=True)
    app, _ = start("strips", "xbar=", [f"STRESS_GUI_OPEN={file}"])
    try:
        time.sleep(0.5)
        # The pointer is where the chart of a longer test would be.
        tool("move_pointer", {"windowHandle": ROOT, "position": {"x": 500, "y": 500}})
        time.sleep(0.3)
        shot("strips-cut-off")
        expect(texts(), "This run didn't finish.", "!Power | W", "!Temperature | °C", "!60 °C | 0:0", "!-0:")
    finally:
        app.terminate()
        app.wait()


def the_lit_button_has_its_line_on_every_side():
    """The buttons of a group share the lines between them, and each is drawn over the one before it. The lit button
    has the lit colour on all four sides, whether it is the first, the last or in the middle of its group. An unlit
    button that isn't next to it has the plain line."""
    app, _ = start("lit-sides", "xbar=")

    def sides():
        """For each button of the top row: its name, whether it is lit, and the colour in the middle of its left,
        right, top and bottom line."""
        rows = pixels(picture())
        found = []
        for button in the_buttons():
            (x, y), (width, height) = (int(button["absolutePosition"][k]) for k in "xy"), (int(button["size"][k]) for k in ("width", "height"))
            found.append((button.get("accessibleLabel"), bool(button.get("accessibleChecked")),
                          [rows[y + height // 2][x], rows[y + height // 2][x + width - 1], rows[y][x + width // 2], rows[y + height - 1][x + width // 2]]))
        return found

    def only_lit(name):
        buttons = sides()
        if [label for label, lit, _ in buttons if lit] != [name]:
            raise Failed(f"{name} should be the lit button: {[label for label, lit, _ in buttons if lit]}")
        names = [label for label, _, _ in buttons]
        for i, (label, lit, lines) in enumerate(buttons):
            if lit:
                # A difference of 1 is allowed for rounding, because each side is blended from the same colours.
                if any(abs(a - b) > 1 for line in lines for a, b in zip(line, lines[2])) or all(abs(a - b) < 20 for a, b in zip(lines[2], PLAIN)):
                    raise Failed(f"{label} is lit and should have the lit colour on every side: left {lines[0]}, right {lines[1]}, top {lines[2]}, bottom {lines[3]}")
            elif not any(lit_one for _, lit_one, _ in buttons[max(i - 1, 0):i + 2]):
                if lines != [PLAIN] * 4:
                    raise Failed(f"{label} isn't lit, nor beside the lit button, and should have the plain line on every side: {lines}")
        return names
    try:
        time.sleep(0.8)
        for i, test in enumerate(LOADS):
            click("Segment::root", i)
            time.sleep(0.4)
            names = only_lit(test)
            if i == 2:
                shot("lit-sides")
        # The buttons stay in their order.
        if names != TOP_ROW + ["History", "About"]:
            raise Failed(f"the buttons should be in their order: {names}")
        click("AppWindow::history")
        time.sleep(0.5)
        only_lit("History")
        click("AppWindow::about")
        time.sleep(0.5)
        only_lit("About")
        # While a test runs its button looks exactly as it did before the start. The names of the other tests, which
        # can't be chosen now, are fainter than before.
        def drawn(name):
            """The pixels of this button, and the brightness of the brightest one inside its border, which is in its
            name."""
            button = next(button for button in the_buttons() if button.get("accessibleLabel") == name)
            (x, y), (width, height) = (int(button["absolutePosition"][k]) for k in "xy"), (int(button["size"][k]) for k in ("width", "height"))
            cut = [row[x:x + width] for row in pixels(picture())[y:y + height]]
            return cut, max(sum(colour) for row in cut[3:-3] for colour in row[3:-3]) // 3
        click("Segment::root", AT["XBAR"])
        time.sleep(0.4)
        (xbar, _), (_, sys_name) = drawn("XBAR"), drawn("SYS")
        click("AppWindow::start-stop")
        time.sleep(1.5)
        only_lit("XBAR")
        shot("lit-sides-running")
        if drawn("XBAR")[0] != xbar:
            raise Failed("the button of the test that runs should be lit as it was before the start, to the pixel")
        if not drawn("XBAR")[1] > 220 > sys_name > drawn("SYS")[1] + 30:
            raise Failed(f"while XBAR runs its name should be bright and the other tests' fainter than before: XBAR {drawn('XBAR')[1]}, SYS {drawn('SYS')[1]}, and {sys_name} before")
        # From the history this button leads back, and it is the only test that isn't faint.
        click("AppWindow::history")
        time.sleep(0.5)
        only_lit("History")
        if not drawn("XBAR")[1] > drawn("SYS")[1] + 30:
            raise Failed(f"in the history the test that runs should be written more brightly than the others: XBAR {drawn('XBAR')[1]}, SYS {drawn('SYS')[1]}")
        click("Segment::root", AT["XBAR"])
        time.sleep(0.4)
        if drawn("XBAR")[0] != xbar:
            raise Failed("back from the history, the button of the test that runs should be lit as it was")
        click("AppWindow::start-stop")
        time.sleep(1.5)
        only_lit("XBAR")
    finally:
        app.terminate()
        app.wait()


def keyboard_lines():
    """The names of the top row's buttons that show the keyboard's focus: a light line just inside the button's own
    line, on all four sides. Read from the picture. Raises Failed if a button has it on some sides only, or if an
    unlit button's own line isn't the plain one at its top or its bottom."""
    rows, found = pixels(picture()), []
    light = lambda colour: all(part > 150 for part in colour)
    for button in the_buttons("Segment", "ShotButton"):
        (x, y), (width, height) = (int(button["absolutePosition"][k]) for k in "xy"), (int(button["size"][k]) for k in ("width", "height"))
        name, across, down = button.get("accessibleLabel"), x + width // 2, y + height // 2
        inside = [light(rows[down][x + 1]), light(rows[down][x + width - 2]), light(rows[y + 1][across]), light(rows[y + height - 2][across])]
        if any(inside) != all(inside):
            raise Failed(f"{name} has the keyboard's line on some sides only (left, right, top, bottom): {inside}")
        own = [rows[y][across], rows[y + height - 1][across]]
        if not button.get("accessibleChecked") and own != [PLAIN] * 2:
            raise Failed(f"{name} isn't lit and should have the plain line at its top and bottom: {own}")
        if all(inside):
            found.append(name)
    return found


def only_the_keyboard_draws_its_line_on_a_button():
    """The button of the top row that has the keyboard's focus shows a line in a colour of its own. A click draws no
    such line and leaves none on the clicked button. Tab skips the buttons that can't be clicked."""
    app, _ = start("keyboard-line", "xbar=")

    def after(what, *wanted):
        found = keyboard_lines()
        if found != list(wanted):
            raise Failed(f"after {what} the keyboard's line should be on {' and '.join(wanted) or 'no button'}: {found or 'none'}")

    try:
        time.sleep(0.6)
        after("the window opened")
        # With the mouse: XBAR is run, the history is opened and closed while it runs, and XBAR is stopped from the
        # history. Then SYS is run, and another test is chosen.
        for what, element, n, wait in [("a click on XBAR", "Segment::root", AT["XBAR"], 0.4), ("Start", "AppWindow::start-stop", 0, 1.5), ("a click on History while XBAR runs", "AppWindow::history", 0, 0.5),
                                       ("a click on XBAR, which runs", "Segment::root", AT["XBAR"], 0.4), ("a second click on History while XBAR runs", "AppWindow::history", 0, 0.5),
                                       ("a click on About", "AppWindow::about", 0, 0.5), ("a click on XBAR from the About page", "Segment::root", AT["XBAR"], 0.4),
                                       ("a click on History", "AppWindow::history", 0, 0.5), ("Stop, clicked in the history", "AppWindow::start-stop", 0, 1.5),
                                       ("a click on SYS", "Segment::root", AT["SYS"], 0.4), ("Start", "AppWindow::start-stop", 0, 1.5), ("a click on History while SYS runs", "AppWindow::history", 0, 0.5),
                                       ("Stop, clicked in the history", "AppWindow::start-stop", 0, 1.5), ("a click on Core", "Segment::root", AT["Core"], 0.4),
                                       ("a click on History", "AppWindow::history", 0, 0.5), ("a click on Combined", "Segment::root", AT["Combined"], 0.4)]:
            click(element, n)
            time.sleep(wait)
            after(what)
        if lit() != ["Combined"]:
            raise Failed(f"Combined was clicked last and should be lit: {lit()}")

        # With the keyboard: Tab continues from the button that was clicked, and the line moves with it.
        press("\t")
        time.sleep(0.3)
        after("Tab from Combined", "XBAR")
        press(" ")
        time.sleep(0.4)
        after("the space bar on XBAR", "XBAR")
        if lit() != ["XBAR"]:
            raise Failed(f"the space bar on XBAR should put its page up: {lit()}")
        shot("keyboard-line-lit")
        press("\t")
        time.sleep(0.3)
        after("Tab from XBAR", "SYS")
        shot("keyboard-line")
        # A click removes the line, also from the button that has it.
        click("Segment::root", AT["SYS"])
        time.sleep(0.4)
        after("a click on SYS, where the keyboard was")
        press("\t")
        time.sleep(0.3)
        after("Tab from SYS", "Video")
        # SYS is started. Video can't be clicked now and shows no focus. Tab skips the tests and the switch, which
        # can't be used now, and goes to the camera and then to History.
        click("AppWindow::start-stop")
        time.sleep(1.5)
        after("Start, with the keyboard on a test that can't be chosen now")
        press("\t")
        time.sleep(0.3)
        after("Tab while SYS runs", "Screenshot")
        press("\t")
        time.sleep(0.3)
        after("a second Tab while SYS runs", "History")
        press(" ")
        time.sleep(0.5)
        after("the space bar on History", "History")
        if lit() != ["History"]:
            raise Failed(f"the space bar on History should put the history up: {lit()}")
        # The focus stays where Tab put it when the test is stopped with the mouse.
        click("AppWindow::start-stop")
        time.sleep(1.5)
        after("Stop, with the keyboard on History", "History")
        if lit() != ["SYS"]:
            raise Failed(f"stopped from the history, the page of SYS should be up: {lit()}")
    finally:
        app.terminate()
        app.wait()


def the_switch_and_start_can_be_used_with_the_keyboard():
    """Tab goes from the tests to the switch, and from About to Start. Both show that they have the focus. The space
    bar changes the switch, and Return starts and stops the test. A click on the switch shows no line on it and leaves
    the focus where it was."""
    app, _ = start("switch-and-start", "xbar=", on="Video")

    def place(kind):
        x, y, width, height = (round(v) for v in where(kind)[0])
        return [row[x - 4:x + width + 4] for row in pixels(picture())[y - 4:y + height + 4]]

    def changed(kind, before, what):
        if differing(place(kind), before) < 60:
            raise Failed(f"{what} should show that the keyboard is on it: only {differing(place(kind), before)} pixels changed")

    try:
        time.sleep(0.6)
        toggle, button = place("Toggle"), place("StartButton")
        press("\t")
        time.sleep(0.3)
        changed("Toggle", toggle, "the switch")
        shot("keyboard-on-the-switch")
        for on in (False, True):
            press(" ")
            time.sleep(0.3)
            if the_switch() != (on, True):
                raise Failed(f"the space bar should have switched Stop on error {'on' if on else 'off'}: {the_switch()}")
        # The camera, History, About, and then Start.
        for _ in range(4):
            press("\t")
            time.sleep(0.2)
        if differing(place("Toggle"), toggle):
            raise Failed("the keyboard has left the switch, which should look as it did before")
        changed("StartButton", button, "Start")
        shot("keyboard-on-start")
        press("\n")
        time.sleep(1.5)
        expect(texts(), "Stop", "!Not started")
        press("\n")
        time.sleep(1.5)
        expect(texts(), "Start", "No Errors Found")
        # A click removes the line again.
        click("AppWindow::stop-on-error")
        time.sleep(0.2)
        click("AppWindow::stop-on-error")
        time.sleep(0.3)
        if differing(place("Toggle"), toggle):
            raise Failed("after two clicks the switch should look as it did at first")
        changed("StartButton", button, "after clicks on the switch, Start, where Tab put the keyboard,")
    finally:
        app.terminate()
        app.wait()


def where(kind):
    """The position and size of each element of this component on the screen."""
    tree = json.loads(tool("get_element_tree", {"elementHandle": ROOT, "maxElements": 2000})[0]["text"])
    found = [element for element in tree["elements"] if any(name.get("typeName") == kind for name in element.get("typeNamesAndIds", []))]
    return [(element["absolutePosition"]["x"], element["absolutePosition"]["y"], element["size"]["width"], element["size"]["height"]) for element in found]


def the_window_opens_on_the_chosen_test_with_nothing_in_it():
    """Before a test is started the window shows the chosen test as its run will look, but empty: its loads, its
    readings without numbers, and the chart's strips for the test's first minute, without lines."""
    app, runs = start("not-started", "xbar=", on=None)
    try:
        time.sleep(0.8)
        shot("not-started")
        # It opens on the first test of the top row.
        expect(texts(), not_started(OPENS_ON))
        if lit() != [OPENS_ON]:
            raise Failed(f"the window should open on {OPENS_ON}: {lit()} is lit")
        for i, test in enumerate(LOADS):
            click("Segment::root", i)
            time.sleep(0.3)
            expect(texts(), not_started(test))
            if lit() != [test]:
                raise Failed(f"{test} was clicked and should be the lit button: {lit()}")
            if len(where("LoadRow")) != len(LOADS[test]):
                raise Failed(f"{test} should have {len(LOADS[test])} rows of loads: {where('LoadRow')}")
            # The plots have only the background, the gaps between the strips and the time's grid: no line and no
            # error.
            colours = {colour for row in the_plots_pixels() for colour in row}
            if colours != {BACKGROUND, PLOT, GRID}:
                raise Failed(f"the strips of {test} should have nothing in them: {sorted(colours)}")
            if test == "Core":
                shot("not-started-core")
        # The pointer, the wheel and dragging do nothing here.
        _, corner, size = the_plot()
        middle = {"x": corner["x"] + size["width"] / 2, "y": corner["y"] + size["height"] / 2}
        tool("move_pointer", {"windowHandle": ROOT, "position": middle})
        tool("dispatch_pointer_scroll", {"windowHandle": ROOT, "position": middle, "deltaX": 0, "deltaY": 480})
        time.sleep(0.3)
        expect(texts(), not_started(test))
        tool("move_pointer", {"windowHandle": ROOT, "position": {"x": 5, "y": 5}})
        # Looking at the tests hasn't made a run file.
        if os.path.isdir(runs) and os.listdir(runs):
            raise Failed(f"nothing was started, and there is a run file: {os.listdir(runs)}")
        # From the history and the About page a test's button leads back to the same screen, for that test.
        history(test)
        click("Segment::root", AT["SYS"])
        time.sleep(0.4)
        out_of_the_history(not_started("SYS"), test="SYS")
        about("SYS")
        click("Segment::root", AT["Combined"])
        time.sleep(0.4)
        out_of_the_history(not_started())
    finally:
        app.terminate()
        app.wait()


def nothing_moves_when_a_test_is_started():
    """Everything on a run's page has its place before the test is started, and keeps it: the loads' rows, the
    readings, the chart and its time labels. The strips don't change by a pixel until the test's lines begin, and
    after that only the lines change. The Video load takes three seconds to prepare here, so the test begins at about
    3 s and its lines at about 5.5 s."""
    app, runs = start("start-in-place", "video-ref=done@3")
    try:
        time.sleep(0.8)
        expect(texts(), not_started())

        def places():
            _, corner, size = the_plot()
            # The readings get wider with their numbers, but stay on their line. The time labels come after the last
            # strip's name, and after the two values at its axis once it has them.
            times = re.search(r"Temperature \| °C \| (?:[\d,]+ \| [\d,]+ \| )?((?:\d+:\d\d \| )+)", " | ".join(texts()) + " | ")
            return {"plot": (corner, size), "spinner": where("Spinner"), "loads": where("LoadRow"), "readings": [(y, height) for _, y, _, height in where("Reading")], "times": times and times.group(1)}
        before, plots_before = places(), the_plots_pixels()
        if len(before["spinner"]) != 1 or len(before["loads"]) != 3 or len(before["readings"]) != 5 or before["times"] != "0:00 | 0:10 | 0:20 | 0:30 | 0:40 | 0:50 | ":
            raise Failed(f"there should be the spinner's ring, three rows of loads and five readings before the test: {before}")
        click("AppWindow::start-stop")
        clicked = time.monotonic()
        states, empty_at, lines_at = [], None, None
        while time.monotonic() - clicked < 9:
            screen, now = " | ".join(texts()), places()
            # A picture's time is when it was asked for: reading its pixels takes longer than taking it.
            at, png = time.monotonic() - clicked, picture()
            # The texts are read before and after the picture is taken, to notice if the lines begin in between.
            screen_after, plots = " | ".join(texts()), the_plots_pixels(png)
            state = screen.split(" | ")[screen.split(" | ").index("Stop") + 2] if " | Stop | " in screen else "?"
            if not states or states[-1] != state:
                states.append(state)
            if now != before:
                raise Failed(f"{at:.1f} s after Start ({state}) something has moved:\n  before {before}\n  now    {now}")
            changed = [(new, old) for new_row, old_row in zip(plots, plots_before) for new, old in zip(new_row, old_row) if new != old]
            other = [(new, old) for new, old in changed if not of_a_series(new, old)]
            # At the faintest edge of a line, rounding can make a pixel one level darker. Up to 16 of those are
            # allowed, two for each of the eight strips.
            rounded = [(new, old) for new, old in other if max(abs(a - b) for a, b in zip(new, old)) == 1]
            if len(rounded) <= 16:
                other = [pixel for pixel in other if pixel not in rounded]
            if other:
                raise Failed(f"{at:.1f} s after Start ({state}) the strips have changed where no line is: {len(other)} pixels, like {other[:3]}")
            has_axes = "XBAR | GB/s | 4,500 | 0 | SYS" in screen
            # If the axes' values appeared while the picture was taken, it isn't judged.
            if bool(changed) != has_axes and ("XBAR | GB/s | 4,500 | 0 | SYS" in screen_after) == has_axes:
                raise Failed(f"{at:.1f} s after Start: the lines and the values at the axes should come together: {len(changed)} pixels drawn, axes {has_axes}")
            if not changed:
                empty_at = at
            elif lines_at is None:
                lines_at = at
                shot("start-in-place-first-lines")
            if "Running" not in state and changed:
                raise Failed(f"{at:.1f} s after Start ({state}) something is drawn before the test has begun")
            time.sleep(0.1)
        shot("start-in-place")
        if states != ["Starting ...", "Preparing the test ...", "Running XBAR + SYS + Video"] and states != ["Preparing the test ...", "Running XBAR + SYS + Video"]:
            raise Failed(f"the run should have gone from starting to preparing to running: {states}")
        # They began between the last picture without them and the first one with them.
        if lines_at is None or lines_at < 4.5 or empty_at > 6.5:
            raise Failed(f"the lines should have begun about two and a half seconds after the test did, which began at about 3 s: there were none at {empty_at} s, and the first at {lines_at} s")
        click("AppWindow::start-stop")
        time.sleep(1.5)
        expect(texts(), "No Errors Found")
    finally:
        app.terminate()
        app.wait()


def nothing_is_charted_before_the_test_begins():
    """The Video load takes six seconds to prepare here. The chart's strips stay empty until the test begins."""
    app, runs = start("before-the-test", "video-ref=done@6")
    try:
        click("AppWindow::start-stop")
        wait_for(lambda: "Preparing the test ..." in texts(), "after Start the window should say that the test is being prepared")
        # Pictures are taken for as long as the test is being prepared, and their pixels are read afterwards.
        began, looks = time.monotonic(), []
        while "Preparing the test ..." in (screen := texts()):
            # The strips have no values at their axes: each name and unit is followed by the next.
            expect(screen, "Video | starting", "!Time tested", f" | {strips_of('Combined')} | 0:00 | 0:10 | ")
            png = picture()
            # A picture during which the test began isn't judged.
            if "Preparing the test ..." in texts():
                looks.append((" | ".join(screen), png))
                shot("before-the-test-preparing")
            if time.monotonic() - began > 20:
                raise Failed("the test should have begun after six seconds, and is still being prepared")
            time.sleep(1)
        _, was_at, _ = the_plot()
        # By the last picture the card's readings are shown above the chart, so there is something that could be drawn.
        if len(looks) < 2 or not re.search(r"\d MHz \| Video clock", looks[-1][0]):
            raise Failed(f"{len(looks)} pictures before the test began, and in the last one no readings that could have been drawn:\n  {looks[-1][0] if looks else None}")
        # The test has begun. Its chart is drawn two seconds later, and has the first readings of the test at its left
        # edge.
        began = time.monotonic()
        if any(charted(colour) for _, png in looks for row in the_plots_pixels(png) for colour in row):
            raise Failed("something is drawn in the chart's place before the test has begun")
        time.sleep(max(0, began + 4 - time.monotonic()))
        shot("before-the-test")
        expect(texts(), "Running XBAR + SYS + Video", "XBAR | GB/s | 4,500 | 0 | SYS | GB/s | 160 | 0 | Video | fps | 180 | 0 | " + MEASURED + "Video clock | MHz | ", " | 0:00 | 0:10 | 0:20 | 0:30 | 0:40 | 0:50 | ")
        rows = the_plots_pixels()
        first, last = [min(x for x, colour in enumerate(row) if charted(colour)) for row in rows if any(map(charted, row))], [max(x for x, colour in enumerate(row) if charted(colour)) for row in rows if any(map(charted, row))]
        # 716 pixels are a minute. The test has run for 2 to 7 seconds.
        if not first or min(first) > 6 or not 24 <= max(last) <= 84:
            raise Failed(f"the chart doesn't begin with the test: it is drawn from pixel {min(first, default=None)} to {max(last, default=None)} of 716")
        # The chart didn't move when its lines appeared.
        _, is_at, _ = the_plot()
        if is_at != was_at:
            raise Failed(f"the chart was at {was_at} before it was drawn and is at {is_at} now")
        click("AppWindow::start-stop")
        time.sleep(1.5)
        expect(texts(), "No Errors Found", " | 0:00 | 0:01 | 0:02 | ", "!-0:0")
        if end_of(runs).get("result") != "no_errors":
            raise Failed(f"the run file ends with {end_of(runs)}")
    finally:
        app.terminate()
        app.wait()


def the_chart_of_a_running_test_moves_along(minute=8):
    """The chart of a running test shows the last minute and moves along with it. The minute is `minute` seconds long
    here (STRESS_GUI_LIVE_SPAN)."""
    name = "moving" if minute == 8 else "moving-minute"
    app, runs = start(name, "xbar=", [f"STRESS_GUI_LIVE_SPAN={minute}"])
    try:
        click("AppWindow::start-stop")
        began = time.monotonic()
        at = lambda minutes: time.sleep(max(0, began + minutes * minute - time.monotonic()))
        away = lambda: tool("move_pointer", {"windowHandle": ROOT, "position": {"x": 5, "y": 5}})
        said = lambda what, labels, drawn: f"{what}: the time labels are {labels} s and a series is drawn from pixel {drawn[0]} to {drawn[1]} of {width}"

        # In the test's first minute the chart begins at the test's start, and the lines grow into the plot.
        at(0.6)
        plot, corner, size = the_plot()
        width, middle = round(size["width"]), {"x": corner["x"] + 0.5 * size["width"], "y": corner["y"] + 0.5 * size["height"]}
        labels, drawn = time_labels(), drawn_from_to()
        if labels[0] != 0 or labels[-1] >= minute or drawn[0] > 0.05 * width or not 0.4 * width <= drawn[1] <= 0.85 * width:
            raise Failed(said("0.6 minutes into the test, its first minute should be shown, with lines over about the first 0.6 of it", labels, drawn))
        # After that it shows the last minute: no longer than a minute, beginning after the test's start, and drawn
        # from edge to edge.
        at(1.5)
        shot(name)
        labels, drawn = time_labels(), drawn_from_to()
        if labels[0] == 0 or labels[-1] - labels[0] > minute or labels[-1] < 1.2 * minute or drawn[0] > 0.02 * width or drawn[1] < 0.97 * width:
            raise Failed(said("1.5 minutes into the test, its last minute should be shown", labels, drawn))
        at(1.75)
        later = time_labels()
        if later[0] <= labels[0] or later[-1] - later[0] > minute:
            raise Failed(f"a quarter of a minute on, the time labels are {later} s after {labels} s: the chart should have moved along and not grown")

        # The wheel turned back all the way shows the whole test so far, which is more than a minute. That moves along
        # too, from the moment it is shown.
        tool("dispatch_pointer_scroll", {"windowHandle": ROOT, "position": middle, "deltaX": 0, "deltaY": -2400})
        away()
        time.sleep(0.4)
        labels = time_labels()
        if labels[0] > 0.3 * minute or labels[-1] < 1.2 * minute:
            raise Failed(f"zoomed out as far as it goes, the time labels are {labels} s: all of the test so far should be shown")
        at(2.25)
        later = time_labels()
        if later[0] <= labels[0] or later[-1] - later[0] > labels[-1] - labels[0] + 0.3 * minute:
            raise Failed(f"a quarter of a minute after zooming out, the time labels are {later} s after {labels} s: the chart should have moved along and not grown")
        # A double click shows the last minute again.
        tool("click_element", {"elementHandle": plot, "action": "DoubleClick"})
        away()
        time.sleep(0.4)
        labels = time_labels()
        if labels[-1] - labels[0] > minute or labels[-1] < 1.9 * minute:
            raise Failed(f"after a double click the time labels are {labels} s: the test's last minute should be shown")
        # Dragged back by 0.4 of the plot, the chart stays there while the test goes on.
        tool("drag_element", {"elementHandle": plot, "target": {"x": corner["x"] + 0.9 * size["width"], "y": middle["y"]}})
        away()
        time.sleep(0.4)
        labels = time_labels()
        at(2.75)
        later, drawn = time_labels(), drawn_from_to()
        if later != labels or drawn[1] < 0.97 * width:
            raise Failed(said(f"dragged back, the chart should stay where it was put, at {labels} s", later, drawn))
        tool("click_element", {"elementHandle": plot, "action": "DoubleClick"})
        away()
        time.sleep(0.4)
        if time_labels()[-1] < 2.4 * minute:
            raise Failed(f"after another double click the time labels are {time_labels()} s: the test's last minute should be shown")

        # After the stop the whole test is shown.
        click("AppWindow::start-stop")
        time.sleep(1.5)
        shot(name + "-ended")
        labels, drawn = time_labels(), drawn_from_to()
        if labels[0] != 0 or labels[-1] < 2.2 * minute or drawn[0] > 0.02 * width or drawn[1] < 0.97 * width:
            raise Failed(said("once the test has ended, all of it should be shown", labels, drawn))
        expect(texts(), "No Errors Found")
        if end_of(runs).get("result") != "no_errors":
            raise Failed(f"the run file ends with {end_of(runs)}")
    finally:
        app.terminate()
        app.wait()


def the_chart_of_a_running_test_moves_evenly():
    """The lines of a running test grow evenly and end in a dot.

    Twelve pictures are taken, about three a second. A chart that is drawn only at each reading, which come three to
    four times a second, would be behind by more in some pictures than in others. The pauses between the pictures
    differ, so that they can't fall in step with the readings. The number of pictures is set, and not the time for
    them, so that there are enough on a slow PC too."""
    app, runs = start("evenly", "xbar=")
    try:
        click("AppWindow::start-stop")
        time.sleep(6)
        _, corner, size = the_plot()
        left, top, width = round(corner["x"]), round(corner["y"]), round(size["width"])
        strip = (round(size["height"]) - 7 * 6) // 8
        # The XBAR strip, whose line is level: the rows in which a column has the line's colour.
        rows_at = lambda png, x: [y for y, row in enumerate(pixels(png)[top:top + strip]) if charted(row[left + x])]
        end_of_line = lambda png: max(x for row in pixels(png)[top:top + strip] for x, colour in enumerate(row[left:left + width]) if charted(colour))
        # Timed with the monotonic clock. If the wall clock is set forward meanwhile, that looks like a picture that
        # took seconds and a chart that fell behind.
        taken = []
        for n in range(12):
            taken.append((time.monotonic(), picture()))
            time.sleep(0.07 * (n % 4))
        ends = [(at, end_of_line(png)) for at, png in taken]
        n, at_mean, x_mean = len(ends), sum(at for at, _ in ends) / len(ends), sum(x for _, x in ends) / len(ends)
        speed = sum((at - at_mean) * (x - x_mean) for at, x in ends) / sum((at - at_mean) ** 2 for at, _ in ends)
        off = max(abs(x - (x_mean + speed * (at - at_mean))) for at, x in ends)
        found = f"in {n} pictures the lines end at pixels {[x for _, x in ends]}: {speed:.1f} pixels a second, and {off:.1f} pixels from even at most"
        # A minute is as wide as the plot.
        if not 0.85 * width / 60 <= speed <= 1.15 * width / 60 or off > 1.3:
            raise Failed(f"the lines should grow by {width / 60:.1f} pixels a second, evenly: {found}")
        if any(later[1] <= earlier[1] for earlier, later in zip(ends, ends[1:]) if later[0] - earlier[0] > 0.15):
            raise Failed(f"the lines should have grown from each picture to the next: {found}")
        # The dot: the colour is several rows high at the line's end, and as high as the line is wide further back.
        last, end = taken[-1][1], ends[-1][1]
        if len(rows_at(last, end - 3)) < 4 or len(rows_at(last, end - 20)) > 2:
            raise Failed(f"there should be a dot at the line's end: the line is {len(rows_at(last, end - 20))} rows high, and at its end {len(rows_at(last, end - 3))}")
        shot("evenly")
        # The lines of a test that has ended have no dot.
        click("AppWindow::start-stop")
        time.sleep(1.5)
        png = picture()
        end = end_of_line(png)
        if len(rows_at(png, end - 3)) > 2:
            raise Failed(f"a run that has ended should have no dot at its line's end, where the colour is {len(rows_at(png, end - 3))} rows high")
        if end_of(runs).get("result") != "no_errors":
            raise Failed(f"the run file ends with {end_of(runs)}")
    finally:
        app.terminate()
        app.wait()


def the_crosshair_of_a_running_test_moves_evenly():
    """With the pointer to the right of the lines' ends the crosshair is at the ends and moves evenly with them, not
    in a step at each reading. With the pointer on the lines it stays at the pointer, also when the chart moves along
    under it.

    The minute is twelve seconds long here, so readings are about 15 pixels apart."""
    app, _ = start("crosshair", "xbar=", ["STRESS_GUI_LIVE_SPAN=12"])
    try:
        click("AppWindow::start-stop")
        began = time.monotonic()
        time.sleep(4)
        _, corner, size = the_plot()
        left, top, width = round(corner["x"]), round(corner["y"]), round(size["width"])
        strip = (round(size["height"]) - 7 * 6) // 8

        def seen(part, secs):
            """Puts the pointer at this part of the plot's width and takes pictures for `secs` seconds, or longer if
            that isn't enough for four. Returns for each the column of the crosshair, and the last column with a line's
            colour. Just below a strip there is only the crosshair."""
            tool("move_pointer", {"windowHandle": ROOT, "position": {"x": left + part * width, "y": top + 10}})
            time.sleep(0.2)
            taken, until = [], time.monotonic() + secs
            while time.monotonic() < until or len(taken) < 4:
                taken.append(picture())
            found = []
            for rows in map(pixels, taken):
                lit = [x for x, colour in enumerate(rows[top + strip][left:left + width]) if min(colour) > 90]
                if len(lit) != 1:
                    raise Failed(f"there should be one crosshair: {lit}")
                found.append((lit[0], max(x for row in rows[top:top + strip] for x, colour in enumerate(row[left:left + width]) if charted(colour))))
            return found

        # The dot reaches 4 pixels past the crosshair. If the line goes on further, the crosshair has fallen behind.
        found = seen(0.8, 2.5)
        if any(not 2 <= end - x <= 6 for x, end in found) or found[-1][0] - found[0][0] < width / 12:
            raise Failed(f"past the lines' ends the crosshair should go along with them. Its place and the lines' end: {found}")
        shot("crosshair-at-the-end")
        for when, part in ((0, 0.15), (15, 0.5)):
            time.sleep(max(0, began + when - time.monotonic()))
            found = seen(part, 2)
            if any(abs(x - part * width) > 1 for x, _ in found):
                raise Failed(f"the pointer is on the lines, at {part * width:.0f}, and the crosshair should stay there: {[x for x, _ in found]}")
        shot("crosshair-on-the-lines")
        expect(texts(), "4,000 GB/s | ", " W | ")
    finally:
        app.terminate()
        app.wait()


def the_spinners_arc(rows):
    """The position of the spinner's arc in a picture, in degrees clockwise from three o'clock: the middle of the
    pixels in the accent colour inside the spinner. None if there is only the ring, or no spinner."""
    found = where("Spinner")
    if not found:
        return None
    x0, y0, width, height = (round(v) for v in found[0])
    lit = [(x + 0.5 - x0 - width / 2, y + 0.5 - y0 - height / 2, rows[y][x][2] - rows[y][x][0]) for y in range(y0, y0 + height) for x in range(x0, x0 + width)]
    lit = [(dx, dy, blue) for dx, dy, blue in lit if blue > 40]
    if len(lit) < 4:
        return None
    return math.degrees(math.atan2(sum(dy * blue for _, dy, blue in lit), sum(dx * blue for dx, _, blue in lit))) % 360


def the_clock(screen):
    """The seconds on the clock above the chart, and those in the row of each running load."""
    as_secs = lambda text: sum(int(part) * 60 ** i for i, part in enumerate(reversed(text.split(":"))))
    clock = re.search(r"Time tested: ([\d:]+)", screen)
    return clock and as_secs(clock.group(1)), [as_secs(row) for row in re.findall(r" \| running \| [\d,.]+ (?:GB/s|fps) \| ([\d:]+)", screen)]


def the_spinner_the_clocks_and_the_chart_move_together():
    """A spinner turns beside the status of a running test. Before a test it is an empty ring, and a run that has
    ended has none.

    The chart's lines, the clocks and the spinner are moved in one step, to the same moment, so they agree in every
    picture. The spinner turns evenly, once in two seconds, and is as far round as the lines are along. The clock
    changes once a second and shows the second that the lines' ends are at, and each load's row shows the same
    time."""
    app, runs = start("together", "xbar=")
    try:
        time.sleep(0.8)
        if len(where("Spinner")) != 1 or the_spinners_arc(pixels(picture())) is not None:
            raise Failed(f"before a test there should be the spinner's ring and no arc on it: {where('Spinner')}")
        click("AppWindow::start-stop")
        time.sleep(0.5)
        if the_spinners_arc(pixels(picture())) is None:
            raise Failed("half a second after Start the spinner should have its arc")
        time.sleep(4.5)
        _, corner, size = the_plot()
        left, top, width = round(corner["x"]), round(corner["y"]), round(size["width"])
        strip = (round(size["height"]) - 7 * 6) // 8
        # The clocks are read as often as possible, about a hundred times a second.
        changed_at, last, began = [], None, time.monotonic()
        while time.monotonic() - began < 6.4:
            asked = time.monotonic()
            clock, loads = the_clock(" | ".join(texts()))
            if clock is None or len(loads) != 3 or any(load != clock for load in loads):
                raise Failed(f"each load's row should say the same time as the clock: the clock {clock}, the rows {loads}")
            if clock != last:
                changed_at.append((asked + time.monotonic()) / 2)
                last = clock
        apart = [later - earlier for earlier, later in zip(changed_at[1:], changed_at[2:])]
        if len(apart) < 4 or any(not 0.9 <= secs <= 1.1 for secs in apart):
            raise Failed(f"the clock should change its second once a second: it did after {[round(secs, 2) for secs in apart]} seconds")
        # Each picture is taken between two readings of the clock. The pixels are read afterwards, because that takes
        # longer than all the rest, and the spinner should be seen several times in a turn.
        pictures = []
        for _ in range(8):
            before, asked = the_clock(" | ".join(texts()))[0], time.monotonic()
            png = picture()
            taken, after = (asked + time.monotonic()) / 2, the_clock(" | ".join(texts()))[0]
            pictures.append((taken, png, before, after))
            time.sleep(0.2)
        seen = []
        for taken, png, before, after in pictures:
            rows = pixels(png)
            # The dot at the lines' end has a radius of three pixels. A minute is as wide as the plot.
            end = max(x for row in rows[top:top + strip] for x, colour in enumerate(row[left:left + width]) if charted(colour))
            seen.append((taken, the_spinners_arc(rows), (end - 3) / width * 60, before, after))
        if any(arc is None for _, arc, _, _, _ in seen):
            raise Failed(f"the spinner should have its arc in every picture: {[arc for _, arc, _, _, _ in seen]}")
        # The spinner turns evenly by half a turn a second. Its angles are added up from picture to picture.
        turned = [seen[0][1]]
        for (earlier, _, _, _, _), (later, arc, _, _, _) in zip(seen, seen[1:]):
            expected = turned[-1] + 180 * (later - earlier)
            turned.append(arc + 360 * round((expected - arc) / 360))
        at_mean, turned_mean = sum(at for at, *_ in seen) / len(seen), sum(turned) / len(turned)
        speed = sum((at - at_mean) * (angle - turned_mean) for (at, *_), angle in zip(seen, turned)) / sum((at - at_mean) ** 2 for at, *_ in seen)
        off = max(abs(angle - (turned_mean + speed * (at - at_mean))) for (at, *_), angle in zip(seen, turned))
        found = f"in {len(seen)} pictures its arc is at {[round(arc) for _, arc, _, _, _ in seen]} degrees: {speed:.0f} degrees a second, and {off:.0f} degrees from even at most"
        # A picture shows some moment of the fifth of a second that it takes. A tenth of a second is 18 degrees.
        if not 165 <= speed <= 195 or off > 25:
            raise Failed(f"the spinner should turn by 180 degrees a second, evenly: {found}")
        # The spinner and the lines in the same picture: the angle of the arc minus 180 degrees for each second of the
        # lines is the same in every picture. A pixel of the chart is 0.08 s, which is 15 degrees.
        apart = [(arc - 180 * secs) % 360 for _, arc, secs, _, _ in seen]
        middle = math.degrees(math.atan2(sum(math.sin(math.radians(a)) for a in apart), sum(math.cos(math.radians(a)) for a in apart)))
        spread = max(abs((a - middle + 180) % 360 - 180) for a in apart)
        if spread > 20:
            raise Failed(f"the spinner should be as far round as the lines are along, in every picture: the two are {[round(a) for a in apart]} degrees apart, {spread:.0f} from their middle at most")
        # The clock shows the second that the lines' ends are in, to within two pixels.
        for _, _, secs, before, after in seen:
            if before == after and not before - 0.17 <= secs <= before + 1 + 0.17:
                raise Failed(f"the clock should say the second that the lines' ends are at: it says {before}, and they are at {secs:.2f} s")
        shot("together")
        click("AppWindow::start-stop")
        time.sleep(1.5)
        expect(texts(), "No Errors Found")
        if where("Spinner"):
            raise Failed(f"a run that has ended should have no spinner: {where('Spinner')}")
    finally:
        app.terminate()
        app.wait()


def an_axis_of_a_running_test_glides_to_its_new_top():
    """A load that gets faster during the test needs a higher axis. The axis moves there in half a second and takes
    the line with it, without a jump.

    The pretend XBAR load reports 4,000 GB/s, then 5,200 from 8 seconds on and 6,760 from 12 seconds on. Its axis goes
    to 4,500, then to 6,000 and to 8,000. Pictures are taken as fast as possible. In each one the height of the line
    is measured where the test was 4 seconds old, at 4,000 GB/s.

    The check needs a picture from during one of the two movements. A PC that takes about half a second for a picture
    can miss both. So where a picture usually takes longer than a third of a second, that one isn't asked for, and the
    rest is checked: where the line begins and ends, that it only goes down, and how long a movement takes."""
    app, runs = start("glide", "xbar=faster@8,faster@12")
    try:
        click("AppWindow::start-stop")
        time.sleep(6)
        expect(texts(), "XBAR | GB/s | 4,500 | 0 | SYS")
        _, corner, size = the_plot()
        left, top, width = round(corner["x"]), round(corner["y"]), round(size["width"])
        strip = (round(size["height"]) - 7 * 6) // 8
        column = left + round(4 / 60 * width)
        def level(png):
            rows = [y for y, row in enumerate(pixels(png)[top:top + strip]) if charted(row[column])]
            return sum(rows) / len(rows) if rows else None
        rows_down = lambda top_of_axis: down_a_strip(4000 / top_of_axis, strip)
        taken, began = [], time.monotonic()
        while time.monotonic() - began < 8.5:
            asked = time.monotonic()
            taken.append((asked - began, picture()))
        levels = [(at, level(png)) for at, png in taken]
        found = "the line at 4,000 GB/s was at rows " + ", ".join(f"{y:.1f}" if y is not None else "none" for _, y in levels) + f" of {strip}"
        if any(y is None for _, y in levels):
            raise Failed(f"the line should be in every picture: {found}")
        ys = [y for _, y in levels]
        if abs(ys[0] - rows_down(4500)) > 1.5 or abs(ys[-1] - rows_down(8000)) > 1.5:
            raise Failed(f"the line should begin at row {rows_down(4500):.1f}, on an axis to 4,500, and end at row {rows_down(8000):.1f}, on one to 8,000: {found}")
        if any(later < earlier - 0.6 for earlier, later in zip(ys, ys[1:])):
            raise Failed(f"the line should only go down as the axis goes up: {found}")
        # On its way the line is at neither the old nor the new height. With a picture every fifth of a second, a
        # movement of half a second is seen once or twice.
        stops = [rows_down(4500), rows_down(6000), rows_down(8000)]
        on_the_way = [y for y in ys if all(abs(y - stop) > 1.5 for stop in stops)]
        between = sorted(later - earlier for (earlier, _), (later, _) in zip(levels, levels[1:]))
        usual, longest = between[len(between) // 2], between[-1]
        if not on_the_way and usual <= 1 / 3:
            raise Failed(f"the axis should have been seen on its way to a new top, and the line with it: {found}")
        # The movement has to be short: from the last picture of one axis to the first of the next, half a second and
        # the time that two pictures take.
        for before, after in zip(stops, stops[1:]):
            left, there = max(at for at, y in levels if abs(y - before) <= 1.5), min(at for at, y in levels if abs(y - after) <= 1.5)
            if there - left > 0.5 + 2 * longest:
                raise Failed(f"the axis should get to its new top in half a second, and took {there - left:.1f} s or so: {found}")
        expect(texts(), "XBAR | running | 6,760 GB/s", "XBAR | GB/s | 8,000 | 0 | SYS | GB/s | 160 | 0 | Video")
        shot("glide")
    finally:
        app.terminate()
        app.wait()


def the_chart_of_a_running_test_moves_along_for_a_real_minute():
    the_chart_of_a_running_test_moves_along(60)


def the_chart_of_a_running_test_can_be_zoomed():
    app, runs = start("live-chart", "xbar=")
    try:
        click("AppWindow::start-stop")
        time.sleep(4.5)
        _, corner, size = the_plot()
        # The chart of a running test shows its first minute at first. The wheel at 3 s zooms to a quarter of it, from
        # 2.25 s.
        at = lambda t, of=60, since=0: {"x": corner["x"] + (t - since) / of * size["width"], "y": corner["y"] + 0.5 * size["height"]}
        expect(texts(), " | 0:00 | 0:10 | 0:20 | 0:30 | 0:40 | 0:50 | ")
        tool("dispatch_pointer_scroll", {"windowHandle": ROOT, "position": at(3), "deltaX": 0, "deltaY": 480})
        tool("move_pointer", {"windowHandle": ROOT, "position": at(3, 15, 2.25)})
        time.sleep(0.5)
        shot("live-chart-zoomed")
        # The readings at the pointer while new ones keep coming, and the time in tenths.
        screen = texts()
        expect(screen, " | 0:04 | 0:06 | 0:08 | 0:10 | 0:12 | 0:14 | 0:16 | 4,000 GB/s | 150.0 GB/s | 170 fps | ", "Running XBAR + SYS + Video")
        if not re.search(r" MHz \| \d+ W \| \d+ °C \| 0:0[23]\.\d \| Run file", " | ".join(screen)):
            raise Failed(f"the time of the reading under the pointer, about 0:03, isn't on the screen in tenths:\n  {' | '.join(screen)}")
        time.sleep(1)
        expect(texts(), " | 0:04 | 0:06 | 0:08 | 0:10 | 0:12 | 0:14 | 0:16 | 4,000 GB/s | 150.0 GB/s | 170 fps | ")
        # After the stop the run is shorter than the stretch that was zoomed to, so all of it is shown.
        tool("move_pointer", {"windowHandle": ROOT, "position": {"x": 5, "y": 5}})
        click("AppWindow::start-stop")
        time.sleep(1.5)
        shot("live-chart")
        expect(texts(), "No Errors Found", " | Temperature | °C | ", " | 0:00 | 0:01 | 0:02 | 0:03 | 0:04 | 0:05 | ", "!0:16")
        if end_of(runs).get("result") != "no_errors":
            raise Failed(f"the run file ends with {end_of(runs)}")
    finally:
        app.terminate()
        app.wait()


def a_zoomed_chart_of_a_running_test_ends_where_the_test_does():
    """The chart of a running test is half a second behind it, also zoomed in on the lines' ends. When an error ends the
    test, the chart goes on to its end: the error has its red line at the right edge, as in the chart of the whole
    test."""
    app, _ = start("live-chart-ends", "xbar=error@12.5", ["STRESS_GUI_LIVE_SPAN=8"], on="XBAR")
    try:
        click("AppWindow::start-stop")
        time.sleep(9.5)
        # The last eight seconds are shown. The wheel at their right edge zooms to about six.
        _, corner, size = the_plot()
        end = {"x": corner["x"] + size["width"] - 2, "y": corner["y"] + size["height"] / 2}
        turn_the_wheel(end["x"], end["y"], 120)
        tool("move_pointer", {"windowHandle": ROOT, "position": {"x": 5, "y": 5}})
        wait_for(lambda: "Start" in texts(), "the pretend error should have ended the test", secs=10)
        time.sleep(0.5)
        shot("live-chart-ends")
        expect(texts(), "Error in XBAR after 0:1", ": wrong data.")
        if time_labels()[0] < 6:
            raise Failed(f"the chart should still be zoomed in on the test's end: {time_labels()}")
        rows = the_plots_pixels()
        if not all(row[-1] == ERROR for row in rows[:-8]):
            raise Failed(f"the error that ended the test should have its line at the chart's right edge: {in_red(rows)} red pixels in the chart")
        tool("move_pointer", {"windowHandle": ROOT, "position": end})
        time.sleep(0.3)
        expect(texts(), "XBAR: wrong data")
    finally:
        app.terminate()
        app.wait()


def a_saved_run_is_charted_on_a_scaled_screen():
    """The texts and the picture at 1.5 physical pixels per logical pixel. Needs a desktop."""
    a_saved_run_is_charted("1.5")


# The tests and loads by their names in a run file, in the order of the top row.
NAMES = {test.lower(): test for test in TOP_ROW}
# The words of each kind of error, on a run's page and in the list of runs.
KINDS = {"wrong_data": ("wrong data.", "wrong data"), "driver_error": ("the driver reported an error.", "driver error"),
         "crashed": ("it ended unexpectedly.", "ended unexpectedly"), "hung": ("it stopped responding.", "stopped responding")}


def saved_runs():
    """The folder with the runs that real loads have saved, and its run files, the oldest first."""
    folder = os.path.normpath(os.environ.get("STRESS_SAVED_RUNS", os.path.join(HERE, "..", "win", "runs")))
    return folder, sorted(f for f in os.listdir(folder) if f.endswith(".jsonl")) if os.path.isdir(folder) else []


def what_a_file_has(file):
    """What the window should show of a run file: the beginning and the end of the result on its page, the beginning of
    the result in the list of runs, and the number of readings from when the test began, which is when each of its
    loads was ready or left out."""
    waited_for, ready, readings, error, counted, end = None, False, 0, None, {}, {}
    with open(file, errors="replace") as f:
        for text in f:
            try:
                line = json.loads(text)
            except ValueError:
                # What a crash of the PC can leave of a line.
                continue
            kind = line.get("type")
            if kind == "test_start":
                waited_for = set(line["loads"])
            elif kind in ("load_ready", "load_left_out") and waited_for is not None:
                waited_for.discard(line["load"])
                ready |= kind == "load_ready"
            elif kind == "sample":
                readings += ready and not waited_for
            elif kind == "test_error":
                error = line
            elif kind == "counted":
                counted[line["load"]] = True
            elif kind == "run_end":
                end = line
    # A file without an end belongs to a run that didn't finish. Errors that were found until then are its result.
    result = end.get("result") or ("error" if error else "errors_counted" if counted else None)
    if result == "error":
        load, (page, row) = NAMES[(end or error)["load"]], KINDS[(end or error)["kind"]]
        return (f"Error in {load} ", f": {page}"), f"Error in {load}: {row}", readings
    if result == "errors_counted":
        # The result has the first of the loads, in the order of their rows.
        first = next(name for load, name in NAMES.items() if load in (end.get("counted") or counted))
        return (f"Errors in {first}: wrong data ", ""), f"Errors in {first}: wrong data ", readings
    page, row = {"no_errors": ("No Errors Found",) * 2, "nothing_ran": ("Nothing Ran",) * 2, None: ("This run didn't finish.", "Didn't finish")}.get(result, ("Unknown result",) * 2)
    return (page, ""), row, readings


def the_runs_saved_on_windows_are_charted():
    """Opens each saved run (`saved_runs`). Its page has the result that the file ends with, and its chart."""
    folder, files = saved_runs()
    if not files:
        raise Skipped(f"there are no saved runs in {folder}")
    for file in [os.path.join(folder, name) for name in files][PART - 1::PARTS]:
        (begins, ends), _, readings = what_a_file_has(file)
        app, _ = start("saved", "xbar=", [f"STRESS_GUI_OPEN={file}"])
        try:
            time.sleep(0.3 + readings / 20000)
            shot("saved-" + os.path.basename(file)[:-6])
            screen = texts()
            expect(screen, "Start", "Saved to ", "!-0:")
            if not any(text.startswith(begins) and text.endswith(ends) for text in screen):
                raise Failed(f"by its file the result is '{begins}{'...' if ends else ''}{ends}', and the page of {file} has another:\n  {' | '.join(screen)}")
            # A run has a chart if its test began, which is when it has a "Time tested".
            tested = any(text.startswith("Time tested") for text in screen)
            has_chart = " | Temperature | °C | " in " | ".join(screen)
            if has_chart != tested and (has_chart or readings > 1):
                raise Failed(f"{file} has {readings} readings of its test, whose time the page {'has' if tested else 'has not'}, and the chart {'is there' if has_chart else 'is missing'}")
            # A line needs two readings.
            if has_chart and readings > 1 and not any(charted(colour) for row in the_plots_pixels() for colour in row):
                raise Failed(f"{file}: the chart of {readings} readings is empty")
        finally:
            app.terminate()
            app.wait()


def a_short_run(path, test, started, end=None, secs=30, loads=None, measured=True):
    """Writes the file of a run whose test began after one second and lasted `secs` seconds, with a reading every half
    second: a core clock of 3,100 MHz, a video clock of 2,600 MHz, and if `measured` an XBAR clock of 2,700 MHz and a
    SYS clock of 2,750 MHz. `end` is its last line. Without it the run didn't finish."""
    loads = loads or [test]
    speeds = {"core_fps": 40.0} if test == "core" else {load + "_gbs": 4000.0 for load in loads}
    lines = [{"t": 0.0, "type": "run_start", "v": 1, "gpu": "A card", "driver": "1.0", "test": test, "started": started, "loads": loads, **({"clocks": ["xbar", "sys"]} if measured else {})},
             {"t": 0.0, "type": "test_start", "loads": loads}]
    lines += [{"t": 1.0, "type": "load_ready", "load": load, "info": ""} for load in loads]
    for i in range(2, 2 * (secs + 1) + 1):
        lines.append({"t": i / 2, "type": "sample", "temp": 60, "watts": 300.0, "core": 3100, "mem": 14000, "video": 2600, "limit": 0, **({"xbar_mhz": 2700.0, "sys_mhz": 2750.0} if measured else {}), **speeds})
    if end:
        lines.append({"t": secs + 1.5, "type": "run_end", **end})
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w") as f:
        f.write("".join(json.dumps(line) + "\n" for line in lines))


def listed():
    """The rows of the list of runs on the screen, each as its joined texts: the start, the test, the time tested, the
    result, which clock was the highest, and that clock. A row without one of them has fewer texts. They are read from
    the elements, because `texts()` leaves out a text that repeats the one before it."""
    tree = json.loads(tool("get_element_tree", {"elementHandle": ROOT, "maxElements": 2000})[0]["text"])
    kinds = lambda element: [kind.get("typeName") for kind in element.get("typeNamesAndIds", [])]
    rows, row = [], None
    for element in tree["elements"]:
        if "RunRow" in kinds(element):
            row = []
            rows.append(row)
        elif row is not None and kinds(element) == ["Text"]:
            if element.get("accessibleLabel"):
                row.append(element["accessibleLabel"])
        elif row is not None and "TouchArea" in kinds(element):
            row = None
    if not rows and any(element.get("accessibleLabel") == "‹ History" for element in tree["elements"]):
        raise Failed(f"a run is on the screen, and not the list of runs:\n  {' | '.join(texts())}")
    return [" | ".join(row) for row in rows]


LOADS = {"Core": ["Core"], "Combined": ["XBAR", "SYS", "Video"], "XBAR": ["XBAR"], "SYS": ["SYS"], "Video": ["Video"]}
assert list(LOADS) == TOP_ROW
SPEED_UNITS = {"XBAR": "GB/s", "SYS": "GB/s", "Video": "fps", "Core": "fps"}
# The clock that each load tests. The XBAR and SYS clocks are measured, and made up here.
CLOCKS = {"XBAR": "XBAR clock", "SYS": "SYS clock", "Video": "Video clock", "Core": "Core clock"}


def clocks_of(test, measured=True):
    """The clocks of this test's loads. Without `measured`, only those that the card's sensors read, as on a PC where
    the XBAR and SYS clocks can't be measured."""
    return [CLOCKS[load] for load in LOADS[test] if measured or load not in ("XBAR", "SYS")]


def strips_of(test, measured=True):
    """The texts of the chart's empty strips for this test, a name and a unit each, without values at the axes: the
    speed of each load, the clock of each load that has one, then power and temperature."""
    return " | ".join([f"{load} | {SPEED_UNITS[load]}" for load in LOADS[test]] + [f"{clock} | MHz" for clock in clocks_of(test, measured)] + ["Power | W | Temperature | °C"])


def not_started(test="Combined", measured=True):
    """All texts of the window before a test is started: the top row, then the chosen test with its loads, its
    readings without numbers and the chart's empty strips. The last text belongs to the empty line for the run
    file."""
    return (f"={' | '.join(TOP_ROW)} | Stop on error | Screenshot | History | About | Start | {test} | Not started | {MODIFIED} | {' | '.join(LOADS[test])}"
            f" | {''.join(f'– MHz | {clock} | ' for clock in clocks_of(test, measured))}– W | Power | – °C | Temperature | {strips_of(test, measured)} | 0:00 | 0:10 | 0:20 | 0:30 | 0:40 | 0:50 | Run file")


def a_window_without_the_measured_clocks_shows_none():
    """Where the XBAR and SYS clocks can't be measured, no test shows them: not before, during or after its run. They
    leave no gap, and nothing moves when the test is started. The run file says why they are missing. Here they are
    switched off with STRESS_CLOCKS=off. It is the same on Linux and with a driver that doesn't have the call."""
    app, runs = start("no-clocks", "xbar=", ["STRESS_CLOCKS=off"])
    try:
        time.sleep(0.8)
        for i, test in enumerate(LOADS):
            click("Segment::root", i)
            time.sleep(0.3)
            expect(texts(), not_started(test, measured=False), "!XBAR clock", "!SYS clock")
        click("Segment::root", AT["XBAR"])
        time.sleep(0.3)
        places = lambda: (the_plot()[1:], [(y, height) for _, y, _, height in where("Reading")])
        before = places()
        if len(before[1]) != 2:
            raise Failed(f"the XBAR test should have two readings here, power and temperature: {where('Reading')}")
        click("AppWindow::start-stop")
        time.sleep(4)
        shot("no-clocks-running")
        expect(texts(), "Running XBAR", "XBAR | running | 4,000 GB/s", " W | Power | ", " °C | Temperature | XBAR | GB/s | 4,500 | 0 | Power | W | ", "!XBAR clock", "!SYS clock")
        if places() != before:
            raise Failed(f"the chart and the readings should be where they were before the test: {before}, then {places()}")
        click("AppWindow::start-stop")
        time.sleep(1.5)
        shot("no-clocks")
        expect(texts(), "No Errors Found", " W | Highest power | ", " °C | Highest temperature | XBAR | GB/s | 4,500 | 0 | Power | W | ", "!XBAR clock", "!SYS clock")
        with open(os.path.join(runs, sorted(os.listdir(runs))[-1])) as f:
            lines = [json.loads(line) for line in f.read().strip().splitlines()]
        not_read = [(line["clock"], line["why"]) for line in lines if line["type"] == "clock_not_read"]
        if lines[0].get("clocks") != [] or not_read != [("xbar", "STRESS_CLOCKS=off"), ("sys", "STRESS_CLOCKS=off")] or any("xbar_mhz" in line or "sys_mhz" in line for line in lines):
            raise Failed(f"the run file should say that neither clock is read, and why: it starts with {lines[0]}, and has {not_read}")
    finally:
        app.terminate()
        app.wait()


def a_driver_that_does_not_answer_leaves_the_window_usable():
    """Which clocks can be measured is asked of the driver while the window opens. The page of a test with one of them
    waits a moment for the answer. If the driver is stuck, the page comes without the two clocks."""
    # The first call to the driver's sensors takes ten minutes.
    app, _ = start("no-answer", "xbar=", ["STANDIN=sensors-open=600000", "STRESS_CLOCKS="], on=None)
    try:
        for i, test in enumerate(["XBAR", "Combined", "SYS"]):
            clicked = time.monotonic()
            click("Segment::root", AT[test])
            took = time.monotonic() - clicked
            if lit() != [test] or took > (4 if i == 0 else 1):
                raise Failed(f"the page of {test} should have come {'after a moment' if i == 0 else 'at once'}: {lit()} is lit after {took:.1f} s")
            expect(texts(), "Not started", "Power", "!XBAR clock", "!SYS clock")
        history("SYS")
        click("Segment::root", AT["XBAR"])
        click("AppWindow::start-stop")
        time.sleep(1.5)
        expect(texts(), "Stop", "Starting ...")
        click("AppWindow::start-stop")
        wait_for(lambda: "Start" in texts(), "a test that was started should have ended after Stop", secs=10)
    finally:
        app.terminate()
        app.wait()


def without_a_card_no_test_can_be_started():
    """Without an NVIDIA card a line under the top row says so, in the warning colour, on every page. Start can't be
    used, by mouse or keyboard, but everything else can. With pretend loads there is no such line and a test starts.
    Its heading then says that the card and the driver aren't known."""
    said = "No NVIDIA card or driver was found. Mogaki only tests NVIDIA cards."
    runs = os.path.join(WORK, "no-card")
    a_run_with_known_values(os.path.join(runs, "run_20261219_100000_combined.jsonl"))
    before = sorted(os.listdir(runs))
    app, _ = start("no-card", None, on=None, runs=runs)
    try:
        wait_for(lambda: said in texts(), "the window should say that there is no card")
        shot("no-card")
        expect(texts(), f"About | Start | {said} | {OPENS_ON} | Not started | ", "!Modified test", "!nknown")
        if not in_warning_yellow(pixels(picture())):
            raise Failed("the line that there is no card should be in the warning colour")
        for i, test in enumerate(LOADS):
            click("Segment::root", i)
            time.sleep(0.3)
            expect(texts(), f"Start | {said} | {test} | Not started | ")
            click("AppWindow::start-stop")
            for key in ("\n", " "):
                press(key)
            time.sleep(0.5)
            expect(texts(), "Start", "Not started")
        click("AppWindow::history")
        time.sleep(0.5)
        expect(texts(), f"Start | {said} | Started | Test")
        shot("no-card-history")
        click("AppWindow::about")
        time.sleep(0.5)
        expect(texts(), f"Start | {said} | Mogaki | Version")
        if sorted(os.listdir(runs)) != before:
            raise Failed(f"no test should have been started: {sorted(os.listdir(runs))}")
    finally:
        app.terminate()
        app.wait()
    app, _ = start("no-card-pretend", "xbar=", without_a_card(), on="XBAR")
    try:
        time.sleep(1)
        expect(texts(), "Start", "!" + said)
        click("AppWindow::start-stop")
        time.sleep(3)
        shot("no-card-pretend")
        expect(texts(), "Stop", "Running XBAR", "XBAR  ·  started ", "  ·  unknown card, unknown driver | ")
    finally:
        app.terminate()
        app.wait()


def history(test="Combined"):
    """Opens the history with its button. While the history is on the screen only that button is lit, and the chosen
    test is marked."""
    click("AppWindow::history")
    time.sleep(0.6)
    if lit() != ["History"]:
        raise Failed(f"with the history on the screen History should be lit and no other button: {lit()}")
    if marked() != [test]:
        raise Failed(f"with the history on the screen {test} should be marked as the chosen test: {marked()}")


def the_buttons(*kinds):
    """The buttons of the top row that open a page: the tests, History and About. With `kinds`, the elements of those
    components instead (the camera is a ShotButton)."""
    tree = json.loads(tool("get_element_tree", {"elementHandle": ROOT, "maxElements": 2000})[0]["text"])
    return [element for element in tree["elements"] if any(kind.get("typeName") in (kinds or ("Segment",)) for kind in element.get("typeNamesAndIds", []))]


def lit():
    """The names of the buttons of the top row that are lit."""
    return [button.get("accessibleLabel") for button in the_buttons() if button.get("accessibleChecked")]


def marked():
    """The names of the buttons of the top row whose accessible description says that they are the chosen test."""
    return [button.get("accessibleLabel") for button in the_buttons() if button.get("accessibleDescription") == "the chosen test"]


def in_accent(colour):
    """Whether a pixel has the accent colour (`Theme.accent`), or is close to it. Text is grey."""
    return colour[2] > 150 and colour[2] - colour[0] > 80


def underlined():
    """The names of the buttons of the top row with a line in the accent colour under the name, which marks the chosen
    test. Read from the picture. A lit button has no such line, and its fill is darker."""
    rows = pixels(picture())
    found = []
    for button in the_buttons():
        x, y = button["absolutePosition"]["x"] + button["size"]["width"] / 2, button["absolutePosition"]["y"] + button["size"]["height"]
        if in_accent(rows[int(y) - 3][int(x)]):
            found.append(button.get("accessibleLabel"))
    return found


def where_the_buttons_are():
    """The name, the left edge and the width of each button of the top row."""
    return [(button.get("accessibleLabel"), button["absolutePosition"]["x"], button["size"]["width"]) for button in the_buttons()]


def out_of_the_history(*expected, test="Combined"):
    """Checks that the history and the About page are closed: these texts are on the screen, and the button of the
    chosen test is lit."""
    expect(texts(), *expected, "!Started | Test", "!runs in", "!‹ History", "!#MadeWithSlint")
    if lit() != [test] or marked():
        raise Failed(f"with the history off the screen {test} should be lit and no button marked: lit {lit()}, marked {marked()}")


def wait_for(what, said, secs=5):
    """Waits until `what()` is true, by default a little longer than the list takes to read its folder again."""
    waiting = time.monotonic()
    while not what():
        if time.monotonic() - waiting > secs:
            raise Failed(f"{said}, and after {secs} seconds:\n  {' | '.join(texts())}")
        time.sleep(0.2)


def the_runs_folder_is_listed():
    """The History button shows the list of the runs folder, newest first, and a click on a test closes it. A click on
    a row opens that run, and History goes back to the list. A run that didn't finish is listed as such. The folder is
    read again while the list is shown."""
    runs = os.path.join(WORK, "listed")
    a_run_with_known_values(os.path.join(runs, "run_20261219_100000_combined.jsonl"))
    a_short_run(os.path.join(runs, "run_20261219_110000_xbar.jsonl"), "xbar", "2026-12-19 11:00:00", {"result": "no_errors", "tested_secs": {"xbar": 30.0}, "left_out": []}, measured=False)
    # No end: the PC crashed or restarted during it, or the program was ended from outside.
    a_short_run(os.path.join(runs, "run_20261219_120000_xbar.jsonl"), "xbar", "2026-12-19 12:00:00", None, secs=75)
    # A test and a result that this version doesn't know.
    with open(os.path.join(runs, "run_20261218_130000_other.jsonl"), "w") as f:
        f.write('{"t":0.0,"type":"run_start","test":"other"}\n{"t":9.0,"type":"run_end","result":"another_result"}\n')
    with open(os.path.join(runs, "notes.txt"), "w") as f:
        f.write("not a run")
    # A run file that isn't text can't be read. It is listed with the start and the test from its name.
    with open(os.path.join(runs, "run_20261218_120000_video.jsonl"), "wb") as f:
        f.write(bytes([0xff, 0xfe, 0x00, 0xff]))
    # Takes the place of the command that opens a folder on a desktop, and writes down which folder it was given.
    desktop, opened = os.path.join(WORK, "listed-desktop"), os.path.join(WORK, "listed-opened.txt")
    os.makedirs(desktop)
    with open(os.path.join(desktop, "xdg-open"), "w") as f:
        f.write(f'#!/bin/sh\necho "$@" >> "{opened}"\n')
    os.chmod(os.path.join(desktop, "xdg-open"), 0o755)
    app, _ = start("listed", "xbar=", [f"PATH={desktop}:{os.environ['PATH']}"])
    try:
        # The window opens on a test and not on the list, even if the folder has runs.
        time.sleep(0.5)
        out_of_the_history(not_started())
        if underlined():
            raise Failed(f"no button should have the line of the chosen test while that test is lit: {underlined()}")
        buttons = where_the_buttons_are()
        history()
        shot("list")
        # The chosen test isn't lit now. The line under its name shows which test Start would start.
        if underlined() != ["Combined"]:
            raise Failed(f"with the history on the screen the chosen test should have a line under its name: {underlined()}")
        # The name of a lit button is bold and wider, but no button moves.
        if where_the_buttons_are() != buttons:
            raise Failed(f"the buttons of the top row should stay where they are, {buttons}, when History is lit: {where_the_buttons_are()}")
        expect(texts(), "History | About | Start | Started | Test | Tested | Result | Highest clock | ", ' | 5 runs in history', "!" + WORK, "!‹ History")
        # A click on the number of runs opens their folder, once, and the list stays.
        if os.path.exists(opened):
            raise Failed("the runs folder was opened before it was asked for")
        click("RunList::to-folder")
        time.sleep(0.5)
        with open(opened) as f:
            asked = f.read()
        if asked != runs + "\n" or lit() != ["History"]:
            raise Failed(f"a click under the list should open {runs} and leave the history on the screen: {asked!r}, {lit()}")
        was = ["2026-12-19 12:00 | XBAR | 1:15 | Didn't finish | XBAR | 2,700 MHz",
               "2026-12-19 11:00 | XBAR | 0:30 | No Errors Found",
               "2026-12-19 10:00 | Combined | 1:40 | Error in SYS: wrong data | SYS | 2,770 MHz",
               "2026-12-18 13:00 | other | Unknown result",
               "2026-12-18 12:00 | Video | Couldn't be read"]
        if listed() != was:
            raise Failed(f"the list of runs is {listed()}, not {was}")
        # A click on the file that couldn't be read opens nothing.
        click("RunRow::root", 4)
        time.sleep(0.4)
        expect(texts(), "Result | Highest clock", "!‹ History")

        # The run with the error: its page and its chart are as they were when it was live.
        click("RunRow::root", 2)
        time.sleep(0.6)
        shot("list-opened")
        expect(texts(), "History | About | Start | ‹ History | Combined  ·  started 2026-12-19 10:00:00  ·  A card, driver 1.0 | Error in SYS after 1:40: wrong data. | ", "!2 wrong words",
               "2,710 MHz | Highest XBAR clock | 2,770 MHz | Highest SYS clock | ", "Highest temperature | XBAR | GB/s | 4,500 | 0 | SYS | GB/s | 160 | 0 | " + MEASURED + "Power | W | 350 | 0 | Temperature | °C | 70 | 0 | 0:00 | 0:15 | 0:30 | ",
               "Saved to listed/run_20261219_100000_combined.jsonl", "!" + WORK, "!Result | Highest clock")
        if not any(charted(colour) for row in the_plots_pixels() for colour in row):
            raise Failed("the chart of the run that was opened is empty")
        if lit() != ["History"]:
            raise Failed(f"History and no other button should stay lit while a run of the history is on the screen: {lit()}")
        # Back to the list, and the run that didn't finish.
        click("RunView::to-history")
        time.sleep(0.4)
        if listed() != was:
            raise Failed(f"back from a run, the list of runs is {listed()}, not {was}")
        click("RunRow::root", 0)
        time.sleep(0.6)
        shot("list-unfinished")
        expect(texts(), "‹ History | XBAR  ·  started 2026-12-19 12:00:00", "This run didn't finish. | Time tested: 1:15", "XBAR | GB/s | 4,500 | 0 | XBAR clock | MHz | 3,000 | 0 | Power | W | ", "!2 wrong words", "!ore clock")
        # The History button also leads from a run to the list. The earliest run, whose test never began, has no
        # chart.
        history()
        if listed() != was:
            raise Failed(f"back from a run by the History button, the list of runs is {listed()}, not {was}")
        click("RunRow::root", 3)
        time.sleep(0.6)
        expect(texts(), "‹ History | other | Unknown result", "!another_result", "!GB/s", "!Time tested")
        click("RunView::to-history")
        time.sleep(0.4)
        # A click on History changes nothing while the list is shown.
        click("AppWindow::history")
        time.sleep(0.3)
        if listed() != was or lit() != ["History"]:
            raise Failed(f"a second click on History should change nothing: {listed()}")
        # A click on a test closes the history, also on the test that is already chosen. No test was started here, so
        # the page is the one that the window opened with.
        click("Segment::root", AT["Combined"])
        time.sleep(0.4)
        out_of_the_history(not_started())
        history()
        if listed() != was:
            raise Failed(f"opened again, the list of runs is {listed()}, not {was}")
        # Another test: it is chosen, and the history is closed.
        click("Segment::root", AT["XBAR"])
        time.sleep(0.4)
        out_of_the_history(not_started("XBAR"), test="XBAR")
        if [button[1:] for button in where_the_buttons_are()] != [button[1:] for button in buttons]:
            raise Failed(f"the buttons of the top row should stay where they are, {buttons}, when another test is lit: {where_the_buttons_are()}")
        if underlined():
            raise Failed(f"no button should have the line of the chosen test while that test is lit: {underlined()}")
        # A test's button also closes a run of the history. The mark is on the newly chosen test, both on the list and
        # on a run of the history.
        history("XBAR")
        if underlined() != ["XBAR"]:
            raise Failed(f"the line should be under the test that is chosen now: {underlined()}")
        click("RunRow::root", 2)
        time.sleep(0.6)
        expect(texts(), "‹ History | Combined  ·  started 2026-12-19 10:00:00")
        if lit() != ["History"] or marked() != ["XBAR"] or underlined() != ["XBAR"]:
            raise Failed(f"on a run of the history, History should be lit and the chosen test marked: lit {lit()}, marked {marked()}, drawn {underlined()}")
        click("Segment::root", AT["Combined"])
        time.sleep(0.4)
        out_of_the_history(not_started())
        history()
        if listed() != was:
            raise Failed(f"opened once more, the list of runs is {listed()}, not {was}")

        # The folder is read again while its list is shown: a run that another program has added appears, and a file
        # that was removed disappears.
        a_short_run(os.path.join(runs, "run_20261219_130000_core.jsonl"), "core", "2026-12-19 13:00:00", {"result": "nothing_ran", "tested_secs": {"core": 0.0}, "left_out": []}, secs=0)
        os.remove(os.path.join(runs, "run_20261219_110000_xbar.jsonl"))
        now = ["2026-12-19 13:00 | Core | 0:00 | Nothing Ran | Core | 3,100 MHz", was[0], was[2], was[3], was[4]]
        wait_for(lambda: listed() == now, f"the list of runs should have become {now}")
        expect(texts(), "5 runs in ")
        # If a file can't be opened, a line says so and the list stays.
        os.remove(os.path.join(runs, "run_20261219_100000_combined.jsonl"))
        click("RunRow::root", 2)
        time.sleep(0.4)
        expect(texts(), "History | About | Start | The run couldn't be read. | Started | Test", "Result | Highest clock", "!‹ History")
        wait_for(lambda: listed() == [now[0], now[1], now[3], now[4]], "the run whose file is gone should have left the list")
        expect(texts(), "4 runs in ")
        click("RunRow::root", 1)
        time.sleep(0.6)
        expect(texts(), "‹ History | XBAR", "This run didn't finish.", "!couldn't be read")
    finally:
        app.terminate()
        app.wait()


def a_file_that_takes_long_to_read_keeps_no_run_before_it_off_the_list():
    """The runs are listed newest first, as far as they have been read. The second file is a pipe here, which can't be
    read until something is written to it."""
    runs = os.path.join(WORK, "slow")
    result = {"result": "no_errors", "tested_secs": {"xbar": 30.0}, "left_out": []}
    for hour in (10, 12):
        a_short_run(os.path.join(runs, f"run_20261219_{hour}0000_xbar.jsonl"), "xbar", f"2026-12-19 {hour}:00:00", result, measured=False)
    pipe = os.path.join(runs, "run_20261219_110000_sys.jsonl")
    os.mkfifo(pipe)
    app, _ = start("slow", "xbar=", on=None)
    try:
        history("Core")
        time.sleep(0.5)
        shot("slow")
        if [row[:23] for row in listed()] != ["2026-12-19 12:00 | XBAR"]:
            raise Failed(f"the run before the file that takes long should be listed: {listed()}")
        expect(texts(), "!runs in ", "!No runs")
        end = os.open(pipe, os.O_RDWR)
        os.write(end, b'{"t":0.0,"type":"run_start","test":"sys","started":"2026-12-19 11:00:00","loads":["sys"]}\n')
        time.sleep(0.5)
        os.close(end)
        wait_for(lambda: len(listed()) == 3, "the other runs should follow")
        if [row[11:16] for row in listed()] != ["12:00", "11:00", "10:00"]:
            raise Failed(f"every run should be listed once, the newest first: {listed()}")
        expect(texts(), "3 runs in ")
    finally:
        app.kill()
        app.wait()


def a_folder_that_cannot_be_read_is_not_called_empty():
    """If the runs folder is there and can't be opened, the History doesn't say that no runs have been saved. The runs
    are listed as soon as it can be read."""
    if os.geteuid() == 0:
        raise Skipped("the administrator can open every folder")
    runs = os.path.join(WORK, "closed-folder")
    a_run_with_known_values(os.path.join(runs, "run_20261219_100000_combined.jsonl"))
    os.chmod(runs, 0)
    app = None
    try:
        app, _ = start("closed-folder", "xbar=")
        history()
        time.sleep(0.3)
        shot("closed-folder")
        expect(texts(), "Couldn't be read", "!No runs have been saved.")
        os.chmod(runs, 0o755)
        wait_for(lambda: len(listed()) == 1, "the run should be listed once the folder can be read")
        expect(texts(), "1 run in ", "!Couldn't be read")
        os.chmod(runs, 0)
        wait_for(lambda: not listed(), "the list should show that the folder can't be read any more")
        expect(texts(), "Couldn't be read", "!No runs have been saved.")
    finally:
        os.chmod(runs, 0o755)
        if app:
            app.terminate()
            app.wait()


def the_list_has_this_windows_run_while_it_goes_on():
    """A test goes on while the history is on the screen, and is first in its list. Its row shows what the run's page
    shows, opens that page as the test's button does, and has the result once the test has ended. Start and Stop close
    the history."""
    app, runs = start("own-run", "xbar=")
    try:
        time.sleep(0.5)
        expect(texts(), not_started())
        click("AppWindow::start-stop")
        time.sleep(4)
        # This window's own run has no link back to the history, because it wasn't opened from there.
        out_of_the_history("History | About | Stop | Combined  ·  started ", "Running XBAR + SYS + Video", "XBAR | GB/s | 4,500 | 0 | SYS")
        if not re.search(r"Combined  ·  started [-\d]+ [:\d]+  ·  \S.*, driver \d", " | ".join(texts())):
            raise Failed(f"the heading should name the card and its driver: {texts()}")
        history()
        shot("list-own-run")
        rows = listed()
        found = re.fullmatch(r"\d{4}-\d\d-\d\d \d\d:\d\d \| Combined \| 0:0(\d) \| Running XBAR \+ SYS \+ Video \| Modified test \| SYS \| 2,7\d\d MHz", rows[0]) if len(rows) == 1 else None
        if not found:
            raise Failed(f"the list should have this window's run and no other: {rows}")
        expect(texts(), "History | About | Stop | Started", "!‹ History", "!Running elsewhere", "!Didn't finish")
        # Two seconds later it has run for two seconds more.
        time.sleep(2)
        later = re.search(r"\| 0:0(\d) \| Running", listed()[0])
        if not later or not 1 <= int(later.group(1)) - int(found.group(1)) <= 3:
            raise Failed(f"two seconds on, the row should say two seconds more than {found.group(1)}: {listed()}")
        # By now the folder has been read several times with this run's file in it, which has no end yet.
        if len(listed()) != 1:
            raise Failed(f"this window's run should be in the list once: {listed()}")

        # Its row opens its page again, where the chart is moving.
        click("RunRow::root", 0)
        time.sleep(0.5)
        expect(texts(), "History | About | Stop | Combined  ·  started ", "Running XBAR + SYS + Video", "XBAR | running | 4,000 GB/s", "XBAR | GB/s | 4,500 | 0 | SYS | GB/s | 160 | 0 | Video | fps | 180 | 0 | " + MEASURED + "Video clock | MHz | ", " | 0:00 | 0:10 | 0:20 | ", "!‹ History")
        if lit() != ["Combined"]:
            raise Failed(f"with the test on the screen its button should be lit and no other: {lit()}")
        _, corner, size = the_plot()
        # 716 pixels are a minute. The movement of the lines is compared with the time between the two looks at them.
        # On a busy PC that is more than the two seconds, because a look can take a second.
        began = time.monotonic()
        first = drawn_from_to()
        between = time.monotonic()
        time.sleep(2)
        least = time.monotonic() - between
        second = drawn_from_to()
        most = time.monotonic() - began
        # The test is about nine seconds old.
        if not 716 / 60 * least - 12 <= second[1] - first[1] <= 716 / 60 * most + 12 or first[0] > 6 or not 60 <= first[1] <= 160:
            raise Failed(f"back on the screen, the chart of the running test should be drawn from the test's start and move on: its lines were at pixels {first}, and {least:.1f} to {most:.1f} seconds later at {second}, of {round(size['width'])}")
        shot("list-own-run-opened")

        # While a test runs no other can be chosen, also not from the history. The button of the running test closes
        # the history and shows its page again.
        history()
        click("Segment::root", AT["Core"])
        time.sleep(0.3)
        if lit() != ["History"] or len(listed()) != 1:
            raise Failed(f"a click on another test while one runs should change nothing: {texts()}")
        if marked() != ["Combined"]:
            raise Failed(f"the running test should stay the chosen one: {marked()}")
        click("Segment::root", AT["Combined"])
        time.sleep(0.5)
        out_of_the_history("History | About | Stop | Combined  ·  started ", "Running XBAR + SYS + Video", "XBAR | running | 4,000 GB/s", " | 0:00 | 0:10 | ")
        if not any(charted(colour) for row in the_plots_pixels() for colour in row):
            raise Failed("back from the history, the chart of the running test is empty")

        # Stopped from the history: the page of that test appears. In the history its row has the result, and opens
        # the run as it ended.
        history()
        click("AppWindow::start-stop")
        time.sleep(1.5)
        out_of_the_history("History | About | Start | Combined  ·  started ", "No Errors Found", "XBAR | stopped | 0:1")
        history()
        rows = listed()
        if len(rows) != 1 or not re.search(r"\| Combined \| 0:1\d \| No Errors Found \| ", rows[0]):
            raise Failed(f"stopped, the row should have the result: {rows}")
        expect(texts(), "Start", "1 run in history", "!" + WORK)
        if end_of(runs).get("result") != "no_errors":
            raise Failed(f"the run file ends with {end_of(runs)}")
        click("RunRow::root", 0)
        time.sleep(0.5)
        expect(texts(), "History | About | Start | Combined  ·  started ", "No Errors Found", "XBAR | stopped | 0:1", "Highest temperature", "Saved to ", " | 0:00 | ", "!‹ History")

        # A window that is opened later starts as usual, and has that run in its history.
        app.terminate()
        app.wait()
        app, _ = start("own-run", "sys=error@8")
        time.sleep(0.5)
        expect(texts(), not_started())
        history()
        if len(listed()) != 1:
            raise Failed(f"a window that is opened later should list the run of the one before: {listed()}")
        only = listed()[0]
        # A click on another test chooses it and closes the history. The test is started and finds an error while the
        # history is on the screen.
        click("Segment::root", AT["SYS"])
        time.sleep(0.4)
        out_of_the_history(not_started("SYS"), test="SYS")
        click("AppWindow::start-stop")
        time.sleep(1.5)
        out_of_the_history("History | About | Stop | SYS  ·  started ", "Running SYS", test="SYS")
        history("SYS")
        time.sleep(0.4)
        rows = listed()
        if rows[1:] != [only]:
            raise Failed(f"under this window's run the row of the run before should be as it was, {only}: {rows}")
        if len(rows) != 2 or " | SYS | " not in rows[0] or "Running SYS" not in rows[0] or "| Combined | 0:1" not in rows[1] or "No Errors Found" not in rows[1]:
            raise Failed(f"the list should have the test that is running and under it the run before: {rows}")
        # The earlier run is opened from its file while the test goes on. It is marked as modified too, its time
        # doesn't change, and the way back is to the list.
        click("RunRow::root", 1)
        time.sleep(0.6)
        expect(texts(), "History | About | Stop | ‹ History | Combined  ·  started ", "No Errors Found | " + MODIFIED + " | ", "Time tested: " + only.split(" | ")[2])
        time.sleep(1.5)
        expect(texts(), "Time tested: " + only.split(" | ")[2])
        click("RunView::to-history")
        time.sleep(0.3)
        wait_for(lambda: "Error in SYS: wrong data" in listed()[0], "the row of the test should have the error it found", secs=10)
        # The error is shown as soon as it is known. The test ends a moment later, when its loads have ended.
        wait_for(lambda: "Start" in texts(), "the error should end the test")
        shot("list-own-error")
        expect(texts(), "Start", "| SYS | 0:08 | Error in SYS: wrong data | ", "2 runs in ")
        click("RunRow::root", 0)
        time.sleep(0.5)
        expect(texts(), "Error in SYS after 0:08: wrong data.", "!pretend", "SYS | error | 0:08")
        # The earlier run is opened from its file.
        history("SYS")
        click("RunRow::root", 1)
        time.sleep(0.5)
        expect(texts(), "‹ History | Combined  ·  started ", "No Errors Found", "XBAR | stopped | 0:1", "!Error in")
        # Start from the history opens the page of the new test.
        click("AppWindow::start-stop")
        time.sleep(1.5)
        out_of_the_history("History | About | Stop | SYS  ·  started ", "Running SYS", "!No Errors Found", test="SYS")
        click("AppWindow::start-stop")
        time.sleep(1.5)
    finally:
        app.terminate()
        app.wait()


def the_switch():
    """Whether "Stop on error" is switched on, and whether it can be changed."""
    found = json.loads(tool("find_elements_by_id", {"windowHandle": ROOT, "elementsId": "AppWindow::stop-on-error"})[0]["text"])
    switch = json.loads(tool("get_element_properties", {"elementHandle": found["elementHandles"][0]})[0]["text"])
    return bool(switch.get("accessibleChecked")), bool(switch.get("accessibleEnabled"))


def stop_on_error_can_be_switched_off():
    """The switch "Stop on error", beside the tests, is on when the window opens: a test ends at its first wrong data.
    When it is off, the test counts each report of wrong data and goes on until Stop. It applies from the start of a
    test and can't be changed during one."""
    app, runs = start("keep-going", "sys=error@1,error@2")

    def run_file():
        with open(os.path.join(runs, sorted(os.listdir(runs))[-1])) as f:
            return [json.loads(line) for line in f.read().strip().splitlines()]
    try:
        time.sleep(0.5)
        if the_switch() != (True, True):
            raise Failed(f"the window should open with Stop on error switched on, and free to change: {the_switch()}")
        click("Segment::root", AT["SYS"])
        # On: the test ends at the first wrong data.
        click("AppWindow::start-stop")
        time.sleep(3.5)
        expect(texts(), "History | About | Start | SYS  ·  started ", "Error in SYS after 0:0", ": wrong data.", "SYS | error | 0:0")
        if run_file()[0].get("stop_on_error") is not True:
            raise Failed(f"the run file should say that the test was to stop on error: {run_file()[0]}")

        # Off: the same pretend load reports wrong data twice, and the test goes on.
        click("AppWindow::stop-on-error")
        time.sleep(0.3)
        if the_switch() != (False, True):
            raise Failed(f"a click should switch Stop on error off: {the_switch()}")
        shot("keep-going-off")
        click("AppWindow::start-stop")
        time.sleep(3.5)
        shot("keep-going-running")
        if the_switch() != (False, False):
            raise Failed(f"Stop on error shouldn't be free to change while a test runs: {the_switch()}")
        engine = children(app.pid)
        with open(f"/proc/{engine[0]}/cmdline") as f:
            words = f.read().split("\0")
        if "--keep-going" not in words or "sys" not in words:
            raise Failed(f"the engine should have been started for SYS with --keep-going: {words}")
        expect(texts(), "History | About | Stop | SYS  ·  started ", "Running SYS", "SYS | running, wrong data 2 times | 150.0 GB/s", "!Error in")
        # Each of the two errors has a line through the whole chart, one pixel wide.
        if in_red(the_plots_pixels()) < 2 * len(the_plots_pixels()) - 100:
            raise Failed(f"while the test runs the chart should have a red line at each wrong data: {in_red(the_plots_pixels())} red pixels")
        # The load's row is red already. Nothing else above the chart is red while the test runs.
        _, corner, _ = the_plot()
        above_the_chart = lambda: pixels(picture())[70:round(corner["y"]) - 5]
        if written_in(above_the_chart(), ERROR) < 100:
            raise Failed(f"the row of a load with wrong data should be red while the test runs: {written_in(above_the_chart(), ERROR)} red pixels")
        click("AppWindow::start-stop")
        time.sleep(1.5)
        shot("keep-going")
        expect(texts(), "History | About | Start | SYS  ·  started ", "Errors in SYS: wrong data 2 times in 0:0", "SYS | stopped, wrong data 2 times | 0:0", "!pretend")
        lines = run_file()
        counted = [line for line in lines if line["type"] == "counted"]
        if lines[0].get("stop_on_error") is not False or len(counted) != 2 or lines[-1].get("result") != "errors_counted" or lines[-1]["counted"] != {"sys": 2}:
            raise Failed(f"the run file should have the option, two counted errors and their number at the end: {lines[0]}, {len(counted)} counted, {lines[-1]}")
        # The chart has a line at each error.
        marks = in_red(the_plots_pixels())
        if not marks:
            raise Failed("the chart should have a red line at each wrong data")
        # The result is red, like that of a test that stopped at an error.
        if written_in(above_the_chart(), ERROR) < 100:
            raise Failed(f"a result with errors should be in red: {written_in(above_the_chart(), ERROR)} red pixels")
        # In the history the run has its number of errors. The switch can be used again and keeps its setting.
        history("SYS")
        if written_in(pixels(picture()), ERROR) < 100:
            raise Failed("the rows of runs with errors should be in red")
        if "Errors in SYS: wrong data 2 times" not in listed()[0] or "Error in SYS: wrong data" not in listed()[1]:
            raise Failed(f"the history should have the counted run above the one that stopped at its error: {listed()}")
        if the_switch() != (False, True):
            raise Failed(f"after the test Stop on error should be free to change, and still off: {the_switch()}")
        click("AppWindow::stop-on-error")
        time.sleep(0.3)
        if the_switch() != (True, True):
            raise Failed(f"a second click should switch Stop on error on again: {the_switch()}")
    finally:
        app.terminate()
        app.wait()


def about(test="Combined"):
    """Opens the About page with its button. While the page is on the screen only that button is lit, and the chosen
    test is marked."""
    click("AppWindow::about")
    time.sleep(0.5)
    if lit() != ["About"] or marked() != [test]:
        raise Failed(f"with the About page on the screen About should be lit and {test} marked as the chosen test: lit {lit()}, marked {marked()}")


def the_about_page_has_slints_notice():
    """The About button opens a page with the program's icon, name and version, a link to its page on GitHub, and
    Slint's notice. As with the history, its button is lit, and the other buttons of the top row lead away from it. A
    running test goes on."""
    with open(os.path.join(HERE, "..", "Cargo.toml")) as f:
        manifest = f.read()
    version = re.search(r'^version = "([^"]+)"', manifest, re.M).group(1)
    page = re.search(r'^repository = "https://([^"]+)"', manifest, re.M).group(1)
    runs = os.path.join(WORK, "about")
    a_run_with_known_values(os.path.join(runs, "run_20261219_100000_combined.jsonl"))
    app, _ = start("about", "xbar=")
    try:
        time.sleep(0.5)
        out_of_the_history(not_started())
        buttons = where_the_buttons_are()
        about()
        shot("about")
        # The name, the version, a line on what the program is, one on the licence, the link, and Slint's notice.
        expect(texts(), f"History | About | Start | Mogaki | Version {version} | A modern stress test for NVIDIA graphics cards. | "
               f"© 2026 huskbound. Free software under the GNU GPL 3 (see LICENSE.txt), with no warranty. | {page} | https://slint.dev | #MadeWithSlint | Version ",
               "https://slint.dev/", "!Started | Test")
        if where_the_buttons_are() != buttons or underlined() != ["Combined"]:
            raise Failed(f"with About lit the buttons of the top row should stay where they are, {buttons}, with the line under the chosen test: {where_the_buttons_are()}, {underlined()}")
        # Slint's notice is its logo, which is drawn as a light badge on the dark window.
        found = json.loads(tool("find_elements_by_id", {"windowHandle": ROOT, "elementsId": "AboutPage::slint-notice"})[0]["text"])
        notice = json.loads(tool("get_element_properties", {"elementHandle": found["elementHandles"][0]})[0]["text"])
        # Its place in whole pixels, with the pixels that its edges are partly in: the page is centred, so they are
        # seldom on whole ones.
        x, y = (math.floor(notice["absolutePosition"][k]) for k in "xy")
        width, height = (math.ceil(notice["absolutePosition"][k] + notice["size"][side]) - first for k, side, first in (("x", "width", x), ("y", "height", y)))
        rows = pixels(picture())
        light = sum(1 for row in rows[y:y + height] for red, green, blue in row[x:x + width] if min(red, green, blue) > 230)
        if width < 200 or height < 60 or light < 5000:
            raise Failed(f"Slint's logo should be drawn on the About page: its place is {width} by {height} pixels with {light} light ones")
        # The icon is above it and about as large. Its face is the yellow on the page, and nearly as wide as the
        # badge.
        face = [(across, down) for down, row in enumerate(rows) for across, (red, green, blue) in enumerate(row) if red > 230 and 130 < green < 235 and blue < 150]
        wide, high = (max(place[k] for place in face) - min(place[k] for place in face) + 1 if face else 0 for k in (0, 1))
        if wide < 190 or high < 80 or max(down for _, down in face) >= y:
            raise Failed(f"the program's icon should be drawn above Slint's logo: its face is {wide} pixels wide and {high} high")
        # The name and the line on what the program is have the colour of the other bright texts.
        tree = json.loads(tool("get_element_tree", {"elementHandle": ROOT, "maxElements": 2000})[0]["text"])
        for name in ("Mogaki", "A modern stress test for NVIDIA graphics cards."):
            top, high = next((round(element["absolutePosition"]["y"]), round(element["size"]["height"])) for element in tree["elements"] if element.get("accessibleLabel") == name)
            brightest = max(max(row) for row in rows[top:top + high])
            if brightest != BRIGHT:
                raise Failed(f"{name!r} should be drawn in the colour of the bright texts: {brightest}")
        # The link and the notice each open a website, so they are buttons named after their addresses, and stops
        # for Tab: the link first, which is brighter then, and the notice with an outline. Neither is pressed here,
        # which would open a browser.
        tree = json.loads(tool("get_element_tree", {"elementHandle": ROOT, "maxElements": 2000})[0]["text"])
        def button(name):
            return next((element for element in tree["elements"] if "button" in element.get("accessibleRole", "").lower() and element.get("accessibleLabel") == name), None)
        if button("https://slint.dev") is None:
            raise Failed("Slint's notice should be a button named after the address that it opens")
        link = button(page)
        if link is None:
            raise Failed(f"the link to the program's page should be a button named {page}")
        # The link is under the line on the licence and above the notice, and as large as the line on what the
        # program is.
        def place(element):
            return [round(element["absolutePosition"][k]) for k in "xy"] + [round(element["size"][k]) for k in ("width", "height")]
        link_x, link_y, link_width, link_height = place(link)
        licence, line = (place(next(element for element in tree["elements"] if element.get("accessibleLabel", "").startswith(begins))) for begins in ("© 2026", "A modern stress test"))
        if not licence[1] + licence[3] <= link_y <= link_y + link_height <= y:
            raise Failed(f"the link should be between the line on the licence and Slint's notice: it is at {link_y} to {link_y + link_height}, the line ends at {licence[1] + licence[3]} and the notice begins at {y}")
        if abs(link_height - line[3]) > 1:
            raise Failed(f"the link should be as large as the line on what the program is: {link_height} and {line[3]} pixels high")
        on_the_link = 0
        for _ in range(12):
            press("\t")
            time.sleep(0.15)
            tabbed = pixels(picture())
            changed = sum(1 for before, after in zip(rows[y:y + height], tabbed[y:y + height]) for a, b in zip(before[x:x + width], after[x:x + width]) if a != b)
            if changed:
                break
            on_the_link = max(on_the_link, sum(1 for before, after in zip(rows[link_y:link_y + link_height], tabbed[link_y:link_y + link_height])
                                               for a, b in zip(before[link_x:link_x + link_width], after[link_x:link_x + link_width]) if a != b))
        shot("about-tab")
        if changed < 2 * (width + height) - 40:
            raise Failed(f"Tab should reach Slint's notice and draw a line around it: {changed} pixels are different")
        if on_the_link < link_width:
            raise Failed(f"Tab should reach the link before Slint's notice, and the link should be brighter then: {on_the_link} pixels were different")
        # A second click on About changes nothing.
        click("AppWindow::about")
        time.sleep(0.3)
        if lit() != ["About"]:
            raise Failed(f"a second click on About should change nothing: {lit()}")

        # From About to the history and back, and to a test with its button.
        history()
        expect(texts(), "Started | Test | Tested | Result", "1 run in ", "!#MadeWithSlint")
        about()
        expect(texts(), "#MadeWithSlint", "!Started | Test", "!runs in")
        click("Segment::root", AT["XBAR"])
        time.sleep(0.4)
        out_of_the_history(not_started("XBAR"), test="XBAR")
        # From a run of the history to the About page. After that History opens the list.
        history("XBAR")
        click("RunRow::root", 0)
        time.sleep(0.6)
        expect(texts(), "‹ History | Combined  ·  started 2026-12-19 10:00:00")
        about("XBAR")
        expect(texts(), "#MadeWithSlint", "!‹ History", "!Error in SYS")
        history("XBAR")
        expect(texts(), "Started | Test | Tested | Result", "!‹ History")
        click("Segment::root", AT["Combined"])
        time.sleep(0.4)
        out_of_the_history(not_started())

        # A test goes on while the About page is on the screen. No other test can be chosen. Its own button leads back
        # to it, and so does Stop.
        click("AppWindow::start-stop")
        time.sleep(3)
        out_of_the_history("History | About | Stop | Combined  ·  started ", "Running XBAR + SYS + Video")
        about()
        expect(texts(), "History | About | Stop | Mogaki | Version ", "!Running XBAR")
        click("Segment::root", AT["Core"])
        time.sleep(0.3)
        if lit() != ["About"]:
            raise Failed(f"a click on another test while one runs should change nothing: {lit()}")
        expect(texts(), "#MadeWithSlint")
        if marked() != ["Combined"]:
            raise Failed(f"the running test should stay the chosen one: {marked()}")
        click("Segment::root", AT["Combined"])
        time.sleep(0.5)
        out_of_the_history("History | About | Stop | Combined  ·  started ", "Running XBAR + SYS + Video", "XBAR | running | 4,000 GB/s")
        if not any(charted(colour) for row in the_plots_pixels() for colour in row):
            raise Failed("back from the About page, the chart of the running test is empty")
        about()
        click("AppWindow::start-stop")
        time.sleep(1.5)
        out_of_the_history("History | About | Start | Combined  ·  started ", "No Errors Found", "XBAR | stopped | 0:0")
        if end_of(runs).get("result") != "no_errors":
            raise Failed(f"the run file ends with {end_of(runs)}")
        # Start from the About page opens the page of the new test.
        about()
        click("AppWindow::start-stop")
        time.sleep(1.5)
        out_of_the_history("History | About | Stop | Combined  ·  started ", "Running XBAR + SYS + Video")
        click("AppWindow::start-stop")
        time.sleep(1.5)
    finally:
        app.terminate()
        app.wait()


def a_narrow_window_lists_the_runs_without_the_clock():
    """Below a width of 792 pixels the list leaves out the highest clock, and the result gets its space."""
    runs = os.path.join(WORK, "narrow")
    a_run_with_known_values(os.path.join(runs, "run_20261219_100000_combined.jsonl"))
    for width, clock in ((700, False), (791, False), (792, True), (1300, True)):
        app, _ = start("narrow", "xbar=", [f"STRESS_GUI_SIZE={width}x700"])
        try:
            time.sleep(0.8)
            if json.loads(tool("get_window_properties", {"windowHandle": ROOT})[0]["text"])["size"]["width"] != width:
                raise Failed(f"the window isn't {width} pixels wide")
            history()
            shot(f"list-{width}-wide")
            row = "2026-12-19 10:00 | Combined | 1:40 | Error in SYS: wrong data" + (" | SYS | 2,770 MHz" if clock else "")
            if listed() != [row]:
                raise Failed(f"{width} pixels wide, the list should be {[row]}: {listed()}")
            expect(texts(), "Tested | Result | Highest clock | " if clock else "Tested | Result | Runs | Combined, started", *([] if clock else ["!Highest clock"]))
            # A run opens at any width, with its chart.
            click("RunRow::root", 0)
            time.sleep(0.6)
            expect(texts(), "‹ History | Combined  ·  started 2026-12-19 10:00:00", "Error in SYS after 1:40: wrong data.", "Power | W | 350 | 0 | Temperature | °C | 70 | 0 | 0:00 | ")
        finally:
            app.terminate()
            app.wait()


def an_engine_beside_the_window(runs, test, fake="xbar="):
    """Starts a test as another window would: the program as an engine, which stops when its input closes."""
    variables = dict(os.environ, STRESS_FAKE=fake, STRESS_CLOCKS="fake", LD_LIBRARY_PATH=STANDIN)
    return subprocess.Popen([APP, test, "--lines", "--runs", runs], env=variables, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def a_run_in_another_window_is_not_taken_for_one_that_did_not_finish():
    """A run file without an end belongs to a run that didn't finish, unless a program is still writing it. Then the
    list shows the run as going on, and shows its result once it has ended."""
    runs = os.path.join(WORK, "elsewhere")
    other = an_engine_beside_the_window(runs, "xbar")
    app = None
    try:
        time.sleep(2.5)
        app, _ = start("elsewhere", "xbar=")
        history()
        shot("list-elsewhere")
        rows = listed()
        if len(rows) != 1 or not re.fullmatch(r"\d{4}-\d\d-\d\d \d\d:\d\d \| XBAR \| Running elsewhere", rows[0]):
            raise Failed(f"the run that the other engine is in the middle of should be listed as going on: {rows}")
        # Its page belongs to the other window, so a click opens nothing here.
        click("RunRow::root", 0)
        time.sleep(0.5)
        expect(texts(), "Running elsewhere", "Result | Highest clock", "!‹ History", "!didn't finish")
        # The folder is read again every two seconds, and the run has to be listed as going on after that too.
        time.sleep(2.5)
        if "Running elsewhere" not in listed()[0]:
            raise Failed(f"a few seconds on, the run should still be listed as going on: {listed()}")

        # The other window stops its test. The row here gets the result, and can be opened.
        other.stdin.close()
        other.wait(timeout=20)
        wait_for(lambda: "No Errors Found" in listed()[0], "the run should have its result once it has ended")
        if not re.fullmatch(r"\d{4}-\d\d-\d\d \d\d:\d\d \| XBAR \| 0:0\d \| No Errors Found \| Modified test \| XBAR \| 2,[67]\d\d MHz", listed()[0]):
            raise Failed(f"the row of the run that has ended: {listed()}")
        click("RunRow::root", 0)
        time.sleep(0.5)
        expect(texts(), "‹ History | XBAR  ·  started ", "No Errors Found", "XBAR | stopped | 0:0")
        click("RunView::to-history")

        # An engine that is killed leaves a file without an end, which no program is writing.
        time.sleep(1.1)
        other = an_engine_beside_the_window(runs, "sys")
        wait_for(lambda: len(listed()) == 2 and "| SYS | Running elsewhere" in listed()[0], "the second run should be listed as going on")
        time.sleep(2)
        other.kill()
        other.wait()
        wait_for(lambda: "Didn't finish" in listed()[0], "the run whose engine was killed should be listed as one that didn't finish")
        shot("list-elsewhere-killed")
        expect(texts(), "| SYS | 0:0", "Didn't finish", "| XBAR | 0:0", "No Errors Found", "2 runs in ")
        click("RunRow::root", 0)
        time.sleep(0.5)
        expect(texts(), "‹ History | SYS  ·  started ", "This run didn't finish.")
    finally:
        other.kill()
        other.wait()
        if app:
            app.terminate()
            app.wait()


def a_window_is_not_opened_on_a_run_that_still_goes_on():
    """STRESS_GUI_OPEN opens a saved run as the history does. A run that another program is in the middle of isn't
    opened, or its page would say for good that the run didn't finish."""
    runs = os.path.join(WORK, "opened-elsewhere")
    other = an_engine_beside_the_window(runs, "xbar")
    try:
        wait_for(lambda: os.path.isdir(runs) and os.listdir(runs), "the other engine should have made its file")
        time.sleep(2)
        app, _ = start("opened-elsewhere", "xbar=", [f"STRESS_GUI_OPEN={os.path.join(runs, os.listdir(runs)[0])}"])
        try:
            time.sleep(0.5)
            expect(texts(), "The run couldn't be read.", f"{OPENS_ON} | Not started", "!didn't finish", "!‹ History")
        finally:
            app.terminate()
            app.wait()
    finally:
        other.kill()
        other.wait()


def the_runs_saved_on_windows_are_listed():
    """The history of a copy of the saved runs (`saved_runs`). The newest are at the top, as their files say, each with
    the result that its file ends with, and the wheel reaches the oldest."""
    folder, files = saved_runs()
    files = [f for f in reversed(files) if f.startswith("run_")]
    if not files:
        raise Skipped(f"there are no saved runs in {folder}")
    runs = os.path.join(WORK, "saved-listed")
    shutil.copytree(folder, runs)

    def as_listed(file):
        """The start and the test's name, as the list shows them."""
        with open(os.path.join(runs, file)) as f:
            first = json.loads(f.readline() or "{}")
        named = re.fullmatch(r"run_(\d{4})(\d\d)(\d\d)_(\d\d)(\d\d)\d\d_(.*)\.jsonl", file)
        started = first.get("started", "")[:16] or "{}-{}-{} {}:{}".format(*named.groups()[:5])
        test = first.get("test") or named.group(6)
        return started + " | " + NAMES.get(test, test) + " | "

    def they_have_their_results(rows, files):
        for row, file in zip(rows, files):
            result = what_a_file_has(os.path.join(runs, file))[1]
            if " | " + result not in row:
                raise Failed(f"by its file the result is '{result}', and the row of {file} has another: {row}")

    app, _ = start("saved-listed", "xbar=", runs=runs)
    try:
        # A fifth of a second for each megabyte, because the window under test isn't an optimised build.
        history()
        time.sleep(0.2 + sum(os.path.getsize(os.path.join(runs, f)) for f in files) / 5e6)
        shot("list-saved")
        expect(texts(), f"{len(files)} run{'' if len(files) == 1 else 's'} in history", "!" + WORK)
        rows = listed()
        if not rows or any(not row.startswith(as_listed(file)) for row, file in zip(rows, files)):
            raise Failed(f"the list should begin with the newest runs, {[as_listed(file) for file in files[:len(rows)]]}: {rows}")
        if any("Running elsewhere" in row for row in rows):
            raise Failed(f"none of these runs is going on: {rows}")
        they_have_their_results(rows, files)
        # The wheel turned back far enough shows the oldest run at the bottom of the list.
        found = json.loads(tool("find_elements_by_id", {"windowHandle": ROOT, "elementsId": "RunRow::root"})[0]["text"])
        is_at = json.loads(tool("get_element_properties", {"elementHandle": found["elementHandles"][0]})[0]["text"])
        on_the_list = {"x": is_at["absolutePosition"]["x"] + 300, "y": is_at["absolutePosition"]["y"] + 100}
        for _ in range(len(files) // 4 + 1):
            tool("dispatch_pointer_scroll", {"windowHandle": ROOT, "position": on_the_list, "deltaX": 0, "deltaY": -240})
        time.sleep(0.5)
        rows = listed()
        if len(files) > len(rows) and not rows[-1].startswith(as_listed(files[-1])):
            raise Failed(f"scrolled to its end, the list should end with the oldest run, {as_listed(files[-1])}: {rows}")
        they_have_their_results(rows, files[-len(rows):])
        shot("list-saved-end")
        # The oldest opens like any other. The way back leads to the same place in the list.
        click("RunRow::root", len(rows) - 1)
        time.sleep(0.6)
        expect(texts(), "‹ History | ", "Saved to saved-listed/" + files[-1], "!" + WORK)
        click("RunView::to-history")
        time.sleep(0.5)
        if listed() != rows:
            raise Failed(f"back from a run, the list should be scrolled as far as it was, to {rows[-3:]}: {listed()[-3:]}")
    finally:
        app.terminate()
        app.wait()


def the_camera():
    """The left edge, top edge, width and height of the camera in the top row."""
    return [int(part) for part in where("ShotButton")[0]]


def ticked():
    """Whether the tick is in the camera's place. The tick has the accent colour, and the camera the colour of
    text."""
    x, y, width, height = the_camera()
    return any(in_accent(colour) for row in pixels(picture())[y + 2:y + height - 2] for colour in row[x + 2:x + width - 2])


def the_cameras_menu():
    """The rows of the menu under the camera. None while it is closed."""
    return [text for text in texts() if text in ("Copy", "Save")]


def a_window_with_a_camera(name, fake="xbar=", env=()):
    """Starts a window with its own folder for screenshots. Returns its process, that folder, and a function that
    lists the files in it."""
    folder = os.path.join(WORK, name, "screenshots")
    app, _ = start(name, fake, env, runs=os.path.join(WORK, name, "runs"))
    return app, folder, lambda: sorted(os.listdir(folder)) if os.path.isdir(folder) else []


def wait_for_a_file(folder, saved, n, said):
    """Waits until the `n`th picture is saved. Its file is there from when the window begins to write it. When it is
    complete, the line that says where it went comes, together with the tick, and the camera takes the next picture.
    The line of the picture before it has gone since the click on the camera."""
    wait_for(lambda: len(saved()) == n and "Saved to " + folder in texts(), said)


def the_file(folder, name):
    with open(os.path.join(folder, name), "rb") as f:
        return pixels(f.read())


def differing(rows, others):
    """In how many pixels two pictures differ: in all of them if their sizes differ."""
    if len(rows) != len(others) or len(rows[0]) != len(others[0]):
        return len(rows) * len(rows[0])
    return sum(1 for row, other in zip(rows, others) for colour, there in zip(row, other) if colour != there)


def the_camera_copies_or_saves_the_window_as_it_was_at_the_click():
    """A pointer that rests on the camera brings up a hint. A click on the camera opens a menu with Copy and Save.
    Save writes a file to the folder `screenshots` beside the folder for the runs. The file shows the window as it was
    before the click, and the camera as it is without the pointer: no hint, no menu, no tick, no line about the last
    save and no keyboard focus. A tick in the camera's place shows that it worked, and after Save a line says where
    the file went. Both disappear after a moment. Only Save writes a file, not Copy, Escape or a click elsewhere. The
    keyboard does what the mouse does."""
    file = os.path.join(WORK, "camera", "known.jsonl")
    a_run_with_known_values(file)
    app, folder, saved = a_window_with_a_camera("camera", env=[f"STRESS_GUI_OPEN={file}"])
    away = lambda: tool("move_pointer", {"windowHandle": ROOT, "position": {"x": 5, "y": 5}})

    def is_the_window(name, plain, what):
        if not re.fullmatch(r"screenshot_\d{8}_\d{6}(_\d+)?\.png", name):
            raise Failed(f"the file should be named by the time it was taken at: {name}")
        if differing(the_file(folder, name), plain):
            raise Failed(f"{what}, the file should be the window as it is with nothing pointing at the camera. It differs in {differing(the_file(folder, name), plain)} pixels")

    try:
        time.sleep(0.6)
        away()
        time.sleep(0.3)
        plain = pixels(picture())
        x, y, width, height = the_camera()
        under = lambda rows: [row[x:x + 100] for row in rows[y + height + 2:y + height + 24]]
        if ticked() or the_cameras_menu():
            raise Failed(f"before a click the camera has no tick and no menu: {the_cameras_menu()}")

        # The hint.
        tool("move_pointer", {"windowHandle": ROOT, "position": {"x": x + width // 2, "y": y + height // 2}})
        time.sleep(1.5)
        shot("camera-hint")
        if under(pixels(picture())) == under(plain):
            raise Failed("with the pointer resting on the camera its hint should be under it")

        # A click opens the menu. Nothing is saved yet, and the hint is gone.
        click("AppWindow::shot")
        time.sleep(0.4)
        shot("camera-menu")
        if the_cameras_menu() != ["Copy", "Save"] or saved():
            raise Failed(f"a click on the camera should open the menu with Copy and Save, and save nothing: {the_cameras_menu()}, {saved()}")

        # Save: the file, the tick, and the line that says where the file went.
        click("ShotButton::save")
        wait_for_a_file(folder, saved, 1, "Save should write a file and say where")
        shot("camera-saved")
        expect(texts(), "Saved to " + folder, "!couldn't")
        if the_cameras_menu() or not ticked():
            raise Failed(f"after Save the menu is closed and the camera's place has a tick: menu {the_cameras_menu()}, tick {ticked()}")
        is_the_window(saved()[0], plain, "taken with the pointer on the camera and its hint on the screen")

        # Copy, while the tick and the line of the save are still shown: no file, a tick, no line.
        click("AppWindow::shot")
        time.sleep(0.3)
        expect(texts(), "!Saved to " + folder)
        click("ShotButton::copy")
        time.sleep(0.5)
        shot("camera-copied")
        expect(texts(), "!Saved to " + folder, "!couldn't")
        if the_cameras_menu() or not ticked() or len(saved()) != 1:
            raise Failed(f"after Copy the menu is closed, the camera's place has a tick and no file was written: menu {the_cameras_menu()}, tick {ticked()}, files {saved()}")
        time.sleep(1.8)
        if ticked():
            raise Failed("two seconds on, the tick should have gone again")

        # A second file, of the window with the first one's tick and line. They must not be in the file.
        click("AppWindow::shot")
        time.sleep(0.3)
        click("ShotButton::save")
        wait_for_a_file(folder, saved, 2, "a second Save should write a second file and say where")
        click("AppWindow::shot")
        time.sleep(0.3)
        click("ShotButton::save")
        wait_for_a_file(folder, saved, 3, "a third Save should write a third file and say where")
        for name in saved():
            is_the_window(name, plain, "taken again")
        time.sleep(5.2)
        expect(texts(), "!Saved to " + folder)

        # Escape and a click elsewhere close the menu and do nothing with the picture.
        click("AppWindow::shot")
        time.sleep(0.3)
        press("\u001b")
        time.sleep(0.3)
        if the_cameras_menu():
            raise Failed("Escape should close the camera's menu")
        click("AppWindow::shot")
        time.sleep(0.3)
        click("AppWindow::start-stop")
        time.sleep(0.4)
        if the_cameras_menu() or len(saved()) != 3 or ticked():
            raise Failed(f"a click elsewhere should close the camera's menu and do nothing with the picture: menu {the_cameras_menu()}, files {saved()}, tick {ticked()}")
        expect(texts(), "!couldn't", "!Saved to " + folder)

        # The keyboard: Tab to the camera, Return opens the menu on its first row, the arrow goes down to Save, and
        # Return chooses it. The file shows neither the menu nor the focus.
        away()
        time.sleep(0.3)
        plain = pixels(picture())
        # Tab goes through everything in the window that can have the focus.
        for _ in range(30):
            press("\t")
            time.sleep(0.2)
            if keyboard_lines() == ["Screenshot"]:
                break
        else:
            raise Failed(f"Tab should get to the camera: the keyboard's line is on {keyboard_lines() or 'no button'}")
        press("\n")
        time.sleep(0.4)
        shot("camera-menu-by-keyboard")
        if the_cameras_menu() != ["Copy", "Save"]:
            raise Failed(f"Return on the camera should open its menu: {the_cameras_menu()}")
        press("\uF701")
        press("\n")
        wait_for_a_file(folder, saved, 4, "the arrow down and Return should choose Save")
        if the_cameras_menu() or not ticked():
            raise Failed(f"after Save by keyboard the menu is closed and the camera's place has a tick: menu {the_cameras_menu()}, tick {ticked()}")
        is_the_window(saved()[-1], plain, "taken by keyboard")
        # The focus is back on the camera: Return opens the menu again, and then chooses Copy, its first row.
        time.sleep(1.8)
        press("\n")
        time.sleep(0.4)
        if the_cameras_menu() != ["Copy", "Save"]:
            raise Failed(f"after the menu has closed the keyboard should be on the camera again, and Return open the menu: {the_cameras_menu()}")
        press("\n")
        time.sleep(0.5)
        if the_cameras_menu() or not ticked() or len(saved()) != 4:
            raise Failed(f"Return on the menu's first row should copy: menu {the_cameras_menu()}, tick {ticked()}, files {saved()}")
    finally:
        app.terminate()
        app.wait()


def a_screenshot_that_cannot_be_saved_says_so():
    """With a file where the screenshots folder should be, Save shows one line that it couldn't save, and no tick. The
    line disappears with the next click on the camera or with another page, and Copy still works."""
    os.makedirs(os.path.join(WORK, "camera-no-folder"))
    with open(os.path.join(WORK, "camera-no-folder", "screenshots"), "w"):
        pass
    app, folder, _ = a_window_with_a_camera("camera-no-folder")
    try:
        time.sleep(0.6)
        click("AppWindow::shot")
        time.sleep(0.3)
        click("ShotButton::save")
        time.sleep(0.8)
        shot("camera-not-saved")
        expect(texts(), "The screenshot couldn't be saved.", "!Saved to " + folder)
        if ticked():
            raise Failed("a screenshot that couldn't be saved gets no tick")
        click("AppWindow::shot")
        time.sleep(0.3)
        expect(texts(), "!couldn't")
        click("ShotButton::copy")
        time.sleep(0.5)
        expect(texts(), "!couldn't")
        if not ticked():
            raise Failed("Copy should get its tick after a Save that failed")
        time.sleep(2)
        click("AppWindow::shot")
        time.sleep(0.3)
        click("ShotButton::save")
        time.sleep(0.8)
        expect(texts(), "The screenshot couldn't be saved.")
        click("AppWindow::about")
        time.sleep(0.3)
        expect(texts(), "!couldn't")
    finally:
        app.terminate()
        app.wait()


def the_camera_takes_a_test_that_runs():
    """While a test runs the camera works in the same way and the test goes on: the chart keeps moving while the menu
    is open, and the file shows the chart."""
    app, folder, saved = a_window_with_a_camera("camera-running")
    try:
        click("AppWindow::start-stop")
        time.sleep(3)
        click("AppWindow::shot")
        time.sleep(0.3)
        if the_cameras_menu() != ["Copy", "Save"]:
            raise Failed(f"a click on the camera while a test runs should open its menu: {the_cameras_menu()}")
        first = the_plots_pixels()
        time.sleep(1)
        if the_plots_pixels() == first:
            raise Failed("the chart should move on while the camera's menu is open")
        click("ShotButton::save")
        wait_for_a_file(folder, saved, 1, "Save should write a file while a test runs and say where")
        shot("camera-running")
        expect(texts(), "Stop", "Running XBAR + SYS + Video", "Saved to " + folder, "!couldn't")
        rows = the_file(folder, saved()[0])
        size = json.loads(tool("get_window_properties", {"windowHandle": ROOT})[0]["text"])["size"]
        if (len(rows[0]), len(rows)) != (size["width"], size["height"]):
            raise Failed(f"the file should have the window's size, {size['width']} x {size['height']}: {len(rows[0])} x {len(rows)}")
        _, corner, plot = the_plot()
        left, top = round(corner["x"]), round(corner["y"])
        if not any(charted(colour) for row in rows[top:top + round(plot["height"])] for colour in row[left:left + round(plot["width"])]):
            raise Failed("the file should have the chart's lines in it")
        if in_warning_yellow(rows) < 40:
            raise Failed("the file should have the mark of a modified test, as the page has it")
        # A second one, of another page, has to be a different picture.
        history()
        click("AppWindow::shot")
        time.sleep(0.3)
        click("ShotButton::save")
        wait_for_a_file(folder, saved, 2, "a second Save should write a second file and say where")
        if differing(the_file(folder, saved()[1]), rows) < 5000:
            raise Failed("the second file should have the history on it, and is as good as the first")
        click("AppWindow::start-stop")
        time.sleep(2)
        expect(texts(), "Start", "No Errors Found")
    finally:
        app.terminate()
        app.wait()


def written_in(rows, ink):
    """How many pixels of a picture belong to letters of this colour: those with the colour itself, or with a mix of
    at least half of it and the window's background. Thin letters have hardly any pixels of the pure colour."""
    def of_it(colour):
        share = (colour[0] - BACKGROUND[0]) / (ink[0] - BACKGROUND[0])
        return share >= 0.5 and all(abs(b + share * (i - b) - c) <= 6 for c, i, b in zip(colour, ink, BACKGROUND))
    return sum(n for colour, n in collections.Counter(colour for row in rows for colour in row).items() if of_it(colour))


def in_warning_yellow(rows):
    """How many pixels of a picture belong to letters in the colour that marks a modified test."""
    return written_in(rows, WARNING)


def a_test_that_variables_are_set_for_is_marked_as_modified():
    """A run with variables set is marked, because it isn't the standard test. Its page has `Modified test` with the
    names of the variables under the result, in a yellow that nothing else in the window has, also before the test is
    started. Its row in the list has `Modified test` after the result. A run without variables has no such mark, and no
    yellow on its page."""
    runs = os.path.join(WORK, "modified")
    a_run_with_known_values(os.path.join(runs, "run_20261219_100000_combined.jsonl"))
    a_short_run(os.path.join(runs, "run_20261219_090000_xbar.jsonl"), "xbar", "2026-12-19 09:00:00")
    # With a third variable, to see that the names are those of the variables that are set. The window's own (for the
    # clipboard) doesn't change a run and isn't named.
    app, _ = start("modified", "xbar=", ["STRESS_HANG_SECS=30"], on="XBAR", runs=runs)
    named = "Modified test: STRESS_FAKE, STRESS_HANG_SECS, STRESS_CLOCKS"
    try:
        time.sleep(0.5)
        expect(texts(), "XBAR | Not started | " + named + " | XBAR | ")
        if in_warning_yellow(pixels(picture())) < 40:
            raise Failed("a test that isn't started, with variables set for it, should be marked in yellow")
        click("AppWindow::start-stop")
        time.sleep(3)
        expect(texts(), "Stop", "Running XBAR | " + named + " | ")
        click("AppWindow::start-stop")
        time.sleep(2)
        shot("modified")
        expect(texts(), "Start", "No Errors Found | " + named + " | ")
        if in_warning_yellow(pixels(picture())) < 40:
            raise Failed("the page of a run that variables were set for should be marked in yellow")
        # The file has them with their values.
        file = sorted(f for f in os.listdir(runs) if f.endswith("_xbar.jsonl"))[-1]
        with open(os.path.join(runs, file)) as f:
            variables = json.loads(f.readline()).get("variables")
        if variables != {"STRESS_FAKE": "xbar=", "STRESS_HANG_SECS": "30", "STRESS_CLOCKS": "fake"}:
            raise Failed(f"the run file's first line should have the three variables of a run that were set, and no other: {variables}")

        # In the list the run of this window is marked, and the one that was saved without variables isn't.
        history("XBAR")
        time.sleep(2.5)
        shot("modified-list")
        rows = listed()
        if len(rows) != 3 or " | XBAR | 0:0" not in rows[0] or " | No Errors Found | Modified test | " not in rows[0]:
            raise Failed(f"the row of a run that variables were set for should say Modified test after its result: {rows}")
        if rows[1:] != ["2026-12-19 10:00 | Combined | 1:40 | Error in SYS: wrong data | SYS | 2,770 MHz", "2026-12-19 09:00 | XBAR | 0:30 | Didn't finish | XBAR | 2,700 MHz"]:
            raise Failed(f"the row of a run that no variable was set for should be as it was: {rows}")
        if in_warning_yellow(pixels(picture())) < 20:
            raise Failed("the row of a run that variables were set for should be marked in yellow")
        # The run without variables, opened in this window, whose own tests are modified.
        click("RunRow::root", 1)
        time.sleep(0.6)
        expect(texts(), "‹ History | Combined  ·  started 2026-12-19 10:00:00", "Error in SYS after 1:40: wrong data.", "!Modified test", "!STRESS_")
        yellow = in_warning_yellow(pixels(picture()))
        if yellow:
            raise Failed(f"nothing on the page of a run that no variable was set for should be in the yellow of a modified test: {yellow} pixels are")
        # This window's run, opened from the list on its test's page, still names its variables.
        click("RunView::to-history")
        time.sleep(0.4)
        click("RunRow::root", 0)
        time.sleep(0.6)
        expect(texts(), "Start | XBAR  ·  started ", "No Errors Found | " + named + " | ")
    finally:
        app.terminate()
        app.wait()


def what_is_set_and_is_no_variable_is_said_on_the_page():
    """A `STRESS_...` name that the program doesn't have, such as a misspelt one, does nothing, and neither does a
    variable with a value that it doesn't take. The page of a test says so under the result, in the yellow of a modified
    test: before the test is started, while it runs, and when its run is opened from the history."""
    runs = os.path.join(WORK, "no-variable")
    app, _ = start("no-variable", "xbar=", ["STRESS_FAK=1", "STRESS_HANG_SECS=soon"], on="XBAR", runs=runs)
    said = "STRESS_FAK isn't a variable of this program.\nSTRESS_HANG_SECS=soon isn't understood. | "
    try:
        time.sleep(0.5)
        shot("no-variable")
        expect(texts(), "XBAR | Not started | Modified test: ", said + "XBAR | ")
        if in_warning_yellow(pixels(picture())) < 120:
            raise Failed("what is set and isn't a variable should be said in yellow before the test is started")
        click("AppWindow::start-stop")
        time.sleep(3)
        expect(texts(), "Stop", "Running XBAR | Modified test: ", said)
        click("AppWindow::start-stop")
        time.sleep(2)
        shot("no-variable-run")
        expect(texts(), "Start", "No Errors Found | Modified test: ", said)
    finally:
        app.terminate()
        app.wait()
    # The run file has both. A window that neither is set for says them from there on the page of the saved run, and
    # nothing of the kind on the page of a test.
    file = os.path.join(runs, sorted(f for f in os.listdir(runs) if f.endswith("_xbar.jsonl"))[-1])
    app, _ = start("no-variable-saved", "xbar=", [f"STRESS_GUI_OPEN={file}"], on=None, runs=runs)
    try:
        time.sleep(0.6)
        expect(texts(), "‹ History | XBAR  ·  started ", "No Errors Found | Modified test: ", said)
        click("Segment::root", AT["XBAR"])
        time.sleep(0.5)
        expect(texts(), "XBAR | Not started | " + MODIFIED + " | XBAR | ", "!isn't a variable", "!isn't understood")
    finally:
        app.terminate()
        app.wait()


def a_long_name_of_the_card_leaves_the_drivers_version_whole():
    """A run's heading ends with the card's name and the driver's version. In a window that is too narrow for the
    line, the name is cut short and the version after it stays whole and on the screen."""
    file = os.path.join(WORK, "long-name", "run_20261219_100000_combined.jsonl")
    a_run_with_known_values(file)
    with open(file) as f:
        lines = f.read().splitlines()
    first = json.loads(lines[0])
    first["gpu"], first["driver"] = "NVIDIA GeForce RTX 4090 Laptop GPU of a maker that adds a long name of its own to it", "610.00"
    with open(file, "w") as f:
        f.write("\n".join([json.dumps(first)] + lines[1:]) + "\n")

    def parts():
        """The left edge and the width of the heading's two texts."""
        found = []
        for name in ("RunView::heading", "RunView::heading-end"):
            handles = json.loads(tool("find_elements_by_id", {"windowHandle": ROOT, "elementsId": name})[0]["text"])["elementHandles"]
            is_at = json.loads(tool("get_element_properties", {"elementHandle": handles[0]})[0]["text"])
            found.append((is_at["absolutePosition"]["x"], is_at["size"]["width"]))
        return found

    seen = {}
    for width in (1700, 831):
        app, _ = start(f"long-name-{width}", "xbar=", [f"STRESS_GUI_OPEN={file}", f"STRESS_GUI_SIZE={width}x700"])
        try:
            time.sleep(0.6)
            shot(f"long-name-{width}")
            expect(texts(), "of its own to it, driver 610.00 | Error in SYS after 1:40: wrong data.")
            seen[width] = parts()
        finally:
            app.terminate()
            app.wait()
    (wide_name, wide_end), (name, end) = seen[1700], seen[831]
    if wide_end[0] != wide_name[0] + wide_name[1] or end[0] != name[0] + name[1]:
        raise Failed(f"the driver's version should come right after the card's name: {seen}")
    if name[1] >= wide_name[1] - 100:
        raise Failed(f"the name should be cut short in the narrow window: {seen}")
    if end[1] != wide_end[1] or end[0] + end[1] > 831 - 16:
        raise Failed(f"the driver's version should be whole and inside the narrow window: {seen}")


def a_double_click_does_one_thing():
    """The top row has one button for Start and Stop. The second click of a double click is ignored: it doesn't stop
    the test that was just started, and after a Stop it doesn't start a new one, which would remove the result from
    the page. The same goes for a click on Stop just after the test has ended."""
    app, runs = start("double", "xbar=;sys=error@3.5", on="XBAR")
    try:
        for _ in range(2):
            click("AppWindow::start-stop")
            time.sleep(0.15)
        time.sleep(2)
        expect(texts(), "Stop", "Running XBAR")
        for _ in range(2):
            click("AppWindow::start-stop")
            time.sleep(0.25)
        time.sleep(1.5)
        expect(texts(), "Start", "No Errors Found")
        if len(os.listdir(runs)) != 1:
            raise Failed(f"there should be one run: {os.listdir(runs)}")
        # A moment later the same button starts the next test, which finds an error just before the click on Stop.
        click("Segment::root", AT["SYS"])
        click("AppWindow::start-stop")
        wait_for(lambda: "Error in SYS after 0:03: wrong data." in texts() or "Error in SYS after 0:04: wrong data." in texts(), "the pretend error should have been found", 8)
        click("AppWindow::start-stop")
        time.sleep(1)
        expect(texts(), "Start", "Error in SYS after 0:0", "!Running")
    finally:
        app.terminate()
        app.wait()


def a_quick_click_starts_the_test():
    """Clicks as soon as the window accepts them: on Start, and on another test and then Start. The window may still
    be finding out which clocks can be measured (measurable.rs). Each starts the chosen test, once, and its page shows
    every reading from the beginning."""
    for test, clicks in (("Core", []), ("XBAR", [AT["XBAR"]]), ("Combined", [AT["Combined"]])):
        app, runs = start(f"quick-{test}", "xbar=", on=None)
        try:
            for nth in clicks:
                click("Segment::root", nth)
            click("AppWindow::start-stop")
            expect(texts(), "Stop", *(f" | {clock} | " for clock in clocks_of(test)))
            wait_for(lambda: f"Running {' + '.join(LOADS[test])}" in texts(), f"{test} should be running")
            if lit() != [test]:
                raise Failed(f"{test} was started and should be the lit button: {lit()}")
            if len(os.listdir(runs)) != 1:
                raise Failed(f"there should be one run: {os.listdir(runs)}")
            time.sleep(1)
            click("AppWindow::start-stop")
            wait_for(lambda: "No Errors Found" in texts(), f"{test} should have stopped without an error")
        finally:
            app.terminate()
            app.wait()


def errors_stay_in_the_row_of_a_load_that_dropped_out():
    """With "Stop on error" off a load can report wrong data and be left out after that. Its row keeps showing the
    errors, while the other loads run and after the run has ended."""
    app, _ = start("dropped-out", "video=counted@0.5,counted@1,shortage@1.5")
    try:
        click("AppWindow::stop-on-error")
        click("AppWindow::start-stop")
        time.sleep(4)
        shot("dropped-out")
        expect(texts(), "Running XBAR + SYS", "Video | isn't running: out of memory, wrong data 2 times")
        click("AppWindow::start-stop")
        time.sleep(1.5)
        shot("dropped-out-ended")
        expect(texts(), "Errors in Video: wrong data 2 times in 0:0", "Video | 0:0", ", then stopped: out of memory, wrong data 2 times", "!didn't run")
    finally:
        app.terminate()
        app.wait()


def an_error_after_counted_wrong_data_leaves_it_in_the_rows():
    """With "Stop on error" off a test counts wrong data and goes on, and an error of another kind can still end it.
    The page then has what each load counted in that load's row, and nowhere else. The history has the error alone."""
    folder = os.path.join(WORK, "counted-then-error", "runs")
    file, longer = os.path.join(folder, "run_20261219_100000_combined.jsonl"), os.path.join(folder, "run_20261219_090000_combined.jsonl")
    a_run_with_known_values(file, {"sys": [50.0, 95.0]}, ended_by=("xbar", "driver_error"))
    a_run_with_known_values(longer, {"xbar": [30.0], "sys": [20.0 + n for n in range(15)]}, logged=True, ended_by=("sys", "crashed"))
    app, _ = start("counted-then-error", "xbar=", [f"STRESS_GUI_OPEN={file}"], runs=folder)
    try:
        time.sleep(0.6)
        shot("counted-then-error")
        expect(texts(), "Error in XBAR after 1:40: the driver reported an error. | Time tested: 1:40 | XBAR | error | 1:40 | SYS | stopped, wrong data 2 times | 1:40", "!What was seen", "!Errors in SYS", "!Windows logged")
        history(OPENS_ON)
        shot("counted-then-error-in-the-list")
        rows = listed()
        if [row.split(" | ")[3] for row in rows] != ["Error in XBAR: driver error", "Error in SYS: ended unexpectedly"]:
            raise Failed(f"the results in the list: {rows}")
    finally:
        app.terminate()
        app.wait()
    # The load with the error has its count in its row too. Under the result is only what Windows logged.
    app, _ = start("counted-then-error-longer", "xbar=", [f"STRESS_GUI_OPEN={longer}"], runs=folder)
    try:
        time.sleep(0.6)
        shot("counted-then-error-longer")
        expect(texts(), "Error in SYS after 1:40: it ended unexpectedly. | Time tested: 1:40 | What was seen | Windows logged a driver error. | XBAR | stopped, wrong data once | 1:40 | SYS | error, wrong data 15 times | 1:40", "!Errors in")
    finally:
        app.terminate()
        app.wait()


def an_error_is_said_as_soon_as_it_is_known():
    """A run ends some time after its error: its loads are stopped, and the Windows log is read, which takes up to 25
    seconds. Here the engine waits for a load that hangs. The page shows the error during that time."""
    app, _ = start("known-error", "sys=error@1.2;xbar=hang@1")
    try:
        click("AppWindow::start-stop")
        time.sleep(4)
        shot("known-error")
        expect(texts(), "Stop", "Error in SYS after 0:01: wrong data. | Stopping ... | ", "SYS | error | 0:01", "!No Errors")
    finally:
        app.terminate()
        app.wait()


def a_window_whose_engine_is_stuck_can_be_closed():
    """An engine that no longer answers, for example because the driver holds it up, is killed with its loads 15
    seconds after a Stop. If the window is closed instead, its program ends then too."""
    def stuck(name, env=()):
        app, runs = start(name, "xbar=", env)
        click("AppWindow::start-stop")
        time.sleep(2)
        engine = children(app.pid)
        loads = [c for e in engine for c in children(e)]
        os.kill(engine[0], signal.SIGSTOP)
        return app, runs, engine + loads

    # Both at once: one test is stopped, and the other's window is closed. The second window has its own port, which
    # isn't used after the click on Start.
    global PORT
    closed, of_closed = None, []
    stopped, runs, of_stopped = stuck("stuck-stopped")
    click("AppWindow::start-stop")
    first, PORT = PORT, str(int(PORT) + 100)
    try:
        closed, _, of_closed = stuck("stuck-closed", ["STRESS_GUI_CLOSE_AFTER=4"])
        PORT = first
        code = closed.wait(timeout=30)
        time.sleep(0.5)
        if code != 0 or any(alive(p) for p in of_closed):
            raise Failed(f"the closed window's program ended with {code}; still alive: {[p for p in of_closed if alive(p)]}")
        shot("stuck-stopped")
        expect(texts(), "Start", "This run didn't finish.", "!Stopping")
        if any(alive(p) for p in of_stopped):
            raise Failed("the stopped test's engine or a load of it is still there")
    finally:
        PORT = first
        for p in of_stopped + of_closed:
            if alive(p):
                os.kill(p, signal.SIGKILL)
        for app in filter(None, [stopped, closed]):
            app.kill()
            app.wait()


def a_pc_that_slept_while_a_test_stopped_gets_its_result():
    """The time that the PC sleeps doesn't count as time in which the engine said nothing. All the processes stand
    still here, as they do then, longer than an engine may be quiet after a Stop. The load is one that hangs, so that
    the engine is still waiting for it when the PC falls asleep."""
    app, _ = start("slept", "core=hang@2", on="Core")
    try:
        click("AppWindow::start-stop")
        time.sleep(4)
        [engine] = children(app.pid)
        all_of_them = [app.pid, engine] + children(engine)
        click("AppWindow::start-stop")
        time.sleep(0.5)
        try:
            for p in all_of_them:
                os.kill(p, signal.SIGSTOP)
            time.sleep(17)
        finally:
            for p in all_of_them:
                if alive(p):
                    os.kill(p, signal.SIGCONT)
                    # The window is the first to look around.
                    time.sleep(0.3)
        wait_for(lambda: "Start" in texts(), "the test should end once the PC is awake again", secs=60)
        shot("slept")
        expect(texts(), "it stopped responding", "!didn't finish")
    finally:
        app.terminate()
        app.wait()


def a_test_that_is_being_stopped_says_so_everywhere():
    """After a click on Stop the button, the test's page and its row in the history say that the test is being stopped,
    also while the engine says nothing."""
    app, _ = start("stopping", "xbar=", on="XBAR")
    engine = None
    try:
        click("AppWindow::start-stop")
        time.sleep(2)
        expect(texts(), "Running XBAR")
        [engine] = children(app.pid)
        os.kill(engine, signal.SIGSTOP)
        click("AppWindow::start-stop")
        time.sleep(0.5)
        shot("stopping")
        if texts().count("Stopping ...") != 2:
            raise Failed(f"the button and the page should both say that the test is being stopped: {' | '.join(texts())}")
        expect(texts(), "!Running XBAR")
        history("XBAR")
        if "| Stopping ... |" not in listed()[0]:
            raise Failed(f"the test's row in the history should say so too: {listed()}")
        os.kill(engine, signal.SIGCONT)
        wait_for(lambda: "| No Errors Found |" in listed()[0], "the engine goes on, and the row has its result")
    finally:
        if engine and alive(engine):
            os.kill(engine, signal.SIGKILL)
        app.terminate()
        app.wait()


def what_a_running_page_shows_is_what_the_run_file_has():
    """The numbers above the chart of a running test are its latest readings, not the first or the highest. Every
    strip of the chart is drawn. An error that comes while the About page is on the screen ends the test: the button
    says Start, and another test can be chosen.

    The stand-in's readings rise for half a second and then fall (sensors-move). So after a while both the first and
    the highest reading are above all recent ones."""
    app, runs = start("live", "video=error@8.5", ["STANDIN=sensors-move"])
    try:
        click("AppWindow::start-stop")
        time.sleep(4.5)
        seen = {}
        while len(seen.setdefault("XBAR clock", [])) < 8:
            screen = " | ".join(texts())
            with open(os.path.join(runs, os.listdir(runs)[0])) as f:
                samples = [json.loads(line) for line in f if '"sample"' in line and line.endswith("\n")]
            for name, unit, key in (("XBAR clock", "MHz", "xbar_mhz"), ("SYS clock", "MHz", "sys_mhz"), ("Video clock", "MHz", "video"), ("Power", "W", "watts"), ("Temperature", "°C", "temp")):
                shown = re.search(rf"([\d,]+) {unit} \| {name} \| ", screen)
                if not shown:
                    raise Failed(f"the page should have a number for {name}:\n  {screen}")
                shown = int(shown.group(1).replace(",", ""))
                # The page is half a second behind the file, and a measured clock is the mean of a second.
                recent = [sample[key] for sample in samples if key in sample and sample["t"] >= samples[-1]["t"] - 2.5]
                if not min(recent) - 1 <= shown <= max(recent) + 1:
                    raise Failed(f"{name}: the page says {shown}, and the latest readings are {recent}")
                first = next(sample[key] for sample in samples if key in sample)
                if key not in ("xbar_mhz", "sys_mhz") and first <= max(recent) + 1:
                    raise Failed(f"{name}: this check can't tell the first reading, {first}, from the latest ones: {recent}")
                seen.setdefault(name, []).append(shown)
            time.sleep(0.1)
        if len(set(seen["XBAR clock"]) | set(seen["SYS clock"])) < 3:
            raise Failed(f"the numbers of the measured clocks should change with their readings: {seen}")
        shot("live")
        rows = the_plots_pixels()
        strip = (len(rows) - 7 * 6) // 8
        undrawn = [i for i in range(8) if not any(charted(colour) for row in rows[i * (strip + 6):i * (strip + 6) + strip] for colour in row)]
        if undrawn:
            raise Failed(f"while the test runs each of the eight strips should be drawn, and these aren't, from the top: {[i + 1 for i in undrawn]}")
        about()
        wait_for(lambda: "Start" in texts(), "with the About page up the error should end the test", secs=10)
        expect(texts(), "#MadeWithSlint")
        click("Segment::root", AT["SYS"])
        time.sleep(0.4)
        out_of_the_history(not_started("SYS"), test="SYS")
        click("Segment::root", AT["Combined"])
        time.sleep(0.4)
        expect(texts(), "Error in Video after 0:0", "Video | error | 0:0")
        app.terminate()
        app.wait()

        # A load that doesn't react to the stop: the page says that the test is stopping, and the button can't be
        # clicked until the test has ended.
        app, runs = start("stopping", "xbar=hang@1", ["STRESS_HANG_SECS=30"], on="XBAR")
        click("AppWindow::start-stop")
        time.sleep(2.2)
        click("AppWindow::start-stop")
        # Both the button and the status beside the spinner say so.
        wait_for(lambda: "| About | Stopping ... | " in " | ".join(texts()), "after Stop the button should say Stopping", secs=2)
        click("AppWindow::start-stop")
        time.sleep(1.5)
        expect(texts(), "| About | Stopping ... | ", "Stopping ... | " + MODIFIED.replace("STRESS_CLOCKS", "STRESS_HANG_SECS, STRESS_CLOCKS"))
        wait_for(lambda: "Start" in texts(), "a load that doesn't stop should be ended", secs=15)
        expect(texts(), "Error in XBAR", "it stopped responding")
        if len(os.listdir(runs)) != 1:
            raise Failed(f"there should be the one run: {os.listdir(runs)}")
    finally:
        app.terminate()
        app.wait()


def the_known_pages():
    """Four pages on which every value is known, as pixels:
    - run: a run that ended with an error, with the pointer on its chart.
    - list: the history.
    - clean: a run of Core without errors.
    - counted: a run with errors in two loads and an entry in Windows' log, so with the box under the result."""
    runs = os.path.join(WORK, "kept")
    file = os.path.join(runs, "run_20261219_100000_combined.jsonl")
    a_run_with_known_values(file)
    a_short_run(os.path.join(runs, "run_20261219_090000_xbar.jsonl"), "xbar", "2026-12-19 09:00:00", {"result": "no_errors", "tested_secs": {"xbar": 30.0}, "left_out": []})
    a_short_run(os.path.join(runs, "run_20261219_080000_sys.jsonl"), "sys", "2026-12-19 08:00:00")
    app, _ = start("kept", "xbar=", [f"STRESS_GUI_OPEN={file}"], runs=runs)
    point = lambda x, y: tool("move_pointer", {"windowHandle": ROOT, "position": {"x": x, "y": y}})
    try:
        time.sleep(0.6)
        _, corner, _ = the_plot()
        point(corner["x"] + 250, corner["y"] + 60)
        time.sleep(0.5)
        shot("kept-run")
        pages = {"run": picture()}
        history(OPENS_ON)
        point(5, 500)
        time.sleep(0.5)
        shot("kept-list")
        pages["list"] = picture()
    finally:
        app.terminate()
        app.wait()
    # These are in folders of their own, so that they aren't in the history above.
    clean = os.path.join(WORK, "kept-clean", "run_20261219_070000_core.jsonl")
    a_short_run(clean, "core", "2026-12-19 07:00:00", {"result": "no_errors", "tested_secs": {"core": 30.0}, "left_out": []})
    counted = os.path.join(WORK, "kept-counted", "run_20261219_100000_combined.jsonl")
    a_run_with_known_values(counted, {"xbar": [80.0], "sys": [50.0, 95.0]}, logged=True)
    for name, file in (("clean", clean), ("counted", counted)):
        app, _ = start("kept-" + name, "xbar=", [f"STRESS_GUI_OPEN={file}"])
        try:
            time.sleep(0.6)
            shot("kept-" + name)
            pages[name] = picture()
        finally:
            app.terminate()
            app.wait()
    return pages


def known_pages_look_as_in_the_kept_pictures():
    others = []
    for name, page in the_known_pages().items():
        with open(os.path.join(KEPT, name + ".png"), "rb") as f:
            kept, now = pixels(f.read()), pixels(page)
        places = [(x, y) for y, (row, other) in enumerate(zip(now, kept)) for x, (a, b) in enumerate(zip(row, other)) if a != b]
        if places or len(now) != len(kept) or len(now[0]) != len(kept[0]):
            across, down = [x for x, _ in places], [y for _, y in places]
            others.append(f"the page isn't as in kept/{name}.png: {len(places)} pixels differ, " + (f"from {min(across)}, {min(down)} to {max(across)}, {max(down)}" if places else "and so does the size")
                          + f". Saved with --shots as kept-{name}.png")
    if others:
        raise Failed("\n  ".join([*others, "If the look was meant to change, make new ones with --keep-pictures"]))


def keep_pictures():
    os.makedirs(KEPT, exist_ok=True)
    for name, page in the_known_pages().items():
        with open(os.path.join(KEPT, name + ".png"), "wb") as f:
            f.write(page)
        print(f"kept    {os.path.join(KEPT, name + '.png')}")


def rows_of_the_list():
    """The start of each run in the rows of the history that are on the screen."""
    return [line.split(" | ")[0] for line in listed()]


def the_history_can_be_used_with_the_keyboard():
    """Tab reaches the list. The arrows, Page Down, End and Home reach every run in it, and Return opens one. The
    focus is then on the way back, and Return on that leads back to the same run in the list."""
    runs = os.path.join(WORK, "keys", "runs")
    os.makedirs(runs)
    for n in range(60):
        started = f"2026-12-{1 + n // 24:02} {n % 24:02}:00:00"
        a_short_run(os.path.join(runs, f"run_{started.replace('-', '').replace(' ', '_').replace(':', '')}_xbar.jsonl"), "xbar", started, end={"result": "no_errors"})
    app, _ = start("keys", "xbar=", runs=runs, on=None)
    try:
        history("Core")
        # From the History button, Tab goes to About, to Start, and then to the list.
        click("AppWindow::history")
        for _ in range(3):
            press("\t")
        first = "2026-12-03 11:00"
        if rows_of_the_list()[0] != first:
            raise Failed(f"the newest run should be first: {rows_of_the_list()[:3]}")

        def opened(started, keys):
            for key in keys:
                press(key)
            time.sleep(0.3)
            shot("keys")
            press("\n")
            wait_for(lambda: f"started {started}:00" in " ".join(texts()), f"after {keys!r} Return should open the run of {started}")
            press("\n")
            wait_for(lambda: "Highest clock" in texts(), "Return on the way back should lead to the list")

        opened(first, [])
        opened("2026-12-03 09:00", [DOWN, DOWN])
        opened("2026-12-03 10:00", [UP])
        opened("2026-12-01 00:00", [END])
        if "2026-12-01 00:00" not in rows_of_the_list() or first in rows_of_the_list():
            raise Failed(f"the list should be at its end, as it was left: {rows_of_the_list()}")
        opened("2026-12-01 01:00", [UP])
        opened(first, [HOME, UP])
        press(PAGE_DOWN)
        press("\n")
        # 21 rows are on the screen, and Page Down moves by 20, so that one row stays on the screen.
        wait_for(lambda: "·  started 2026-12-02 15:00:00" in " ".join(texts()), "a page down should be twenty runs on")
    finally:
        app.terminate()
        app.wait()


def a_long_time_has_room_in_the_list():
    """The list shows how long a run tested to its last digit, also for more than a hundred hours."""
    runs = os.path.join(WORK, "long", "runs")
    os.makedirs(runs)
    for n, secs in enumerate([372_891, 372_896]):  # 103:34:51 and 103:34:56
        a_short_run(os.path.join(runs, f"run_20261219_10000{n}_xbar.jsonl"), "xbar", f"2026-12-19 10:00:0{n}", end={"result": "no_errors", "tested_secs": {"xbar": secs}})
    app, _ = start("long", "xbar=", runs=runs, on=None)
    try:
        history("Core")
        shot("long")
        rows = where("RunRow")
        image = pixels(picture())
        height = int(rows[0][3])
        a, b = [[line[:360] for line in image[int(y):int(y) + height]] for _, y, _, _ in rows]
        if "103:34:56" not in " ".join(listed()) or a == b:
            raise Failed(f"the last digits of a long time aren't drawn: {listed()}")
    finally:
        app.terminate()
        app.wait()


def the_scroll_bar_of_the_list_covers_no_clock():
    """The scroll bar of the list is wider while the pointer is on it. There is still space between it and the clocks."""
    runs = os.path.join(WORK, "bar", "runs")
    os.makedirs(runs)
    for n in range(40):
        a_short_run(os.path.join(runs, f"run_20261219_10{n:02}00_xbar.jsonl"), "xbar", f"2026-12-19 10:{n:02}:00", end={"result": "no_errors", "tested_secs": {"xbar": 30.0}})
    app, _ = start("bar", "xbar=", runs=runs, on=None)
    try:
        history("Core")
        if not all(row.endswith("XBAR | 2,700 MHz") for row in listed()):
            raise Failed(f"every row should have its clock: {listed()}")
        left, top, width, height = where("RunRow")[0]
        right, rows = int(left + width), slice(int(top), int(top + 10 * height))

        def the_end_of_the_rows(x):
            tool("move_pointer", {"windowHandle": ROOT, "position": {"x": x, "y": top + 5 * height}})
            time.sleep(0.6)
            return [line[right - 80:right] for line in pixels(picture())[rows]]

        without, with_it = the_end_of_the_rows(2), the_end_of_the_rows(right - 7)
        shot("bar")
        # The clocks are brighter than the bar.
        clocks_end = max(x for line in without for x, colour in enumerate(line) if max(colour) > 120)
        changed = [x for line, other in zip(without, with_it) for x, (a, b) in enumerate(zip(line, other)) if a != b]
        if not changed:
            raise Failed("the scroll bar should be wider with the pointer on it")
        if min(changed) - clocks_end < 8:
            raise Failed(f"the scroll bar begins {min(changed) - clocks_end} pixels after the end of the clocks")
    finally:
        app.terminate()
        app.wait()


def a_low_window_scrolls_to_the_rest_of_the_page():
    """On a small screen the window can be lower than a run's page needs. The page can then be scrolled, also with the
    pointer on the chart."""
    app, _ = start("low", "xbar=", ["STRESS_GUI_SIZE=900x520"])
    try:
        height = len(pixels(picture()))
        if height > 521:
            raise Failed(f"the window should be as low as it was told to be: {height}")
        chart = lambda: where("ChartArea")[0]
        if chart()[1] + chart()[3] <= 520:
            raise Failed("the page fits, and this check has nothing to scroll")
        shot("low")
        turn_the_wheel(450, 200, -2000)
        time.sleep(0.4)
        shot("low-scrolled")
        if chart()[1] + chart()[3] > 520:
            raise Failed(f"the chart's lower end should have come on the screen: {chart()}")
        turn_the_wheel(450, 90, 2000)
        click("AppWindow::start-stop")
        time.sleep(3.5)
        expect(texts(), "Running XBAR + SYS + Video")
        # The wheel over the chart: a turn that the chart has no use for scrolls the page. All that there is to see of
        # the test is in view already, so that is a turn towards the user. The other way it zooms in.
        def the_wheel(delta, scrolls, what):
            before, plot = chart()[1], the_plot()[1:]
            turn_the_wheel(plot[0]["x"] + 40, plot[0]["y"] + 40, delta)
            time.sleep(0.3)
            if (chart()[1] != before) != scrolls:
                raise Failed(f"{what} should {'scroll the page' if scrolls else 'leave the page where it is'}: the chart was at {before} and is at {chart()[1]}")
        # As long as the first minute isn't over, the whole test is in view.
        the_wheel(-60, True, "zooming out of the whole test")
        the_wheel(120, False, "zooming in")
        the_wheel(-120, False, "zooming out again")
        the_wheel(-60, True, "zooming out of the whole test again")
    finally:
        app.terminate()
        app.wait()


def the_smallest_window_has_room_for_the_top_row_and_the_about_page():
    """At the smallest size that the window can have (`min-width` and `min-height` in ui/app.slint) the top row is
    whole, also while a test is being stopped, and so is the About page. A run's page scrolls."""
    width, height = 831, 440
    app, _ = start("smallest", "xbar=hang@0.5", [f"STRESS_GUI_SIZE={width}x{height}"], on="XBAR")
    def the_top_row(when):
        parts = sorted((x, x + w) for kind in ("Segment", "Toggle", "ShotButton", "StartButton") for x, _, w, _ in where(kind))
        if parts[0][0] != 16 or parts[-1][1] != width - 16 or any(right > left + 1 for (_, right), (left, _) in itertools.pairwise(parts)):
            raise Failed(f"the top row should be from 16 to {width - 16}, with no part over another, {when}: {parts}")
    try:
        the_top_row("before a test")
        click("AppWindow::start-stop")
        time.sleep(1.5)
        the_top_row("while a test runs")
        click("AppWindow::start-stop")
        wait_for(lambda: "Stopping ..." in texts(), "the button should say that the test is being stopped")
        the_top_row("while it is being stopped")
        click("AppWindow::about")
        time.sleep(0.4)
        shot("smallest-about")
        _, y, _, h = where("AboutSlint")[0]
        if y + h > height - 16:
            raise Failed(f"the About page doesn't fit: Slint's notice ends at {y + h} of {height}")
    finally:
        app.terminate()
        app.wait()


def the_scroll_bar_of_a_low_window_covers_no_time():
    """The bar with which the page of a low window is scrolled lies in the window's margin, beside the test's clock and
    the loads' times, and the page's right edge is that of the top row, as in a window that needs no bar."""
    file = os.path.join(WORK, "low-bar", "known.jsonl")
    a_run_with_known_values(file)
    app, _ = start("low-bar", "xbar=", [f"STRESS_GUI_OPEN={file}", "STRESS_GUI_SIZE=900x520"])
    try:
        time.sleep(0.5)
        # The pointer is in the margin, on the bar, which is wider then.
        tool("move_pointer", {"windowHandle": ROOT, "position": {"x": 893, "y": 300}})
        time.sleep(0.5)
        shot("low-bar")
        x, _, width, _ = where("ScrollBar")[0]
        edge = max(x + width for x, _, width, _ in where("LoadRow"))
        button = max(x + width for x, _, width, _ in where("StartButton"))
        if x < edge or x + width > 900 or edge != button:
            raise Failed(f"the bar is from {x} to {x + width}, the loads' times end at {edge} and the top row at {button}")
        # The bar works there.
        before = where("LoadRow")[0][1]
        turn_the_wheel(893, 300, -60)
        time.sleep(0.4)
        if where("LoadRow")[0][1] != before - 60:
            raise Failed(f"the wheel on the bar should have scrolled the page by 60: from {before} to {where('LoadRow')[0][1]}")
    finally:
        app.terminate()
        app.wait()


def a_low_window_has_every_line_under_a_result():
    """The lines under a result are all on the page, also in a window that is lower than the page."""
    file = os.path.join(WORK, "low-lines", "known.jsonl")
    a_run_with_known_values(file, {"xbar": [30.0], "sys": [20.0, 40.0]}, logged=True, finished=False)
    app, _ = start("low-lines", "xbar=", [f"STRESS_GUI_OPEN={file}", "STRESS_GUI_SIZE=900x520"])
    try:
        time.sleep(0.5)
        shot("low-lines")
        expect(texts(), "What was seen | Errors in SYS: wrong data 2 times in 1:40.\nThis run didn't finish.\nWindows logged a driver error. | XBAR | ")
        text = next(json.loads(tool("get_element_properties", {"elementHandle": handle})[0]["text"])
                    for handle in json.loads(tool("find_elements_by_id", {"windowHandle": ROOT, "elementsId": "RunView::details"})[0]["text"])["elementHandles"])
        end = text["absolutePosition"]["y"] + text["size"]["height"]
        # The text's box has 8 pixels under it, and the first load comes 16 pixels after the box.
        load = where("LoadRow")[0][1]
        if end + 8 + 16 > load + 1:
            raise Failed(f"the last of the three lines ends at {end:.0f}, and the first load is already at {load:.0f}")
    finally:
        app.terminate()
        app.wait()


def the_texts_that_tab_stops_at_are_marked():
    """The two texts of a run that can be copied are stops for Tab. The one that has the keyboard focus has a line
    around it or under it, as buttons and links have. After a click it only has its cursor."""
    file = os.path.join(WORK, "texts", "known.jsonl")
    a_run_with_known_values(file, {"xbar": [30.0], "sys": [20.0, 40.0]}, logged=True, ended_by=("sys", "crashed"))
    app, _ = start("texts", "xbar=", [f"STRESS_GUI_OPEN={file}"])
    try:
        time.sleep(0.5)
        plain = pixels(picture())

        def lines():
            """The longest stretch of changed pixels in each row that differs from the picture without the focus."""
            found = {}
            for y, (now, before) in enumerate(zip(pixels(picture()), plain)):
                longest = run = 0
                for a, b in zip(now, before):
                    run = run + 1 if a != b else 0
                    longest = max(longest, run)
                if longest > 40:
                    found[y] = longest
            return found

        tree = json.loads(tool("get_element_tree", {"elementHandle": ROOT, "maxElements": 2000})[0]["text"])
        places = {element["accessibleLabel"]: (element["absolutePosition"]["y"], element["size"]["height"]) for element in tree["elements"] if element.get("accessibleLabel") in ("What was seen", "Run file")}
        seen = {}
        for _ in range(14):
            press("\t")
            time.sleep(0.15)
            for name, (y, height) in places.items():
                near = {row: long for row, long in lines().items() if y - 12 <= row <= y + height + 12}
                if near:
                    seen[name] = near
                    shot("tab-" + name.split()[0].lower())
        if set(seen) != set(places):
            raise Failed(f"each of the two texts should have a line while Tab is on it: {seen}")
        if len(seen["What was seen"]) != 2 or min(seen["What was seen"].values()) < 850:
            raise Failed(f"the text in the box should have a line above and below: {seen}")
        if len(seen["Run file"]) != 1:
            raise Failed(f"the run file's name should have a line under it: {seen}")
        for name, text in (("What was seen", "RunView::details"), ("Run file", "RunView::saved-to")):
            y, height = places[name]
            click(text)
            time.sleep(0.3)
            near = {row: long for row, long in lines().items() if y - 12 <= row <= y + height + 12}
            if near:
                raise Failed(f"after a click {name} should only have its cursor: {near}")
    finally:
        app.terminate()
        app.wait()


SPECIAL = {f.__name__.replace("_", "-"): f for f in [closing_the_window_stops_the_test, a_window_that_is_killed_leaves_no_test_running, an_engine_that_is_killed_is_an_unfinished_run,
                                                      a_run_that_cannot_be_saved_says_so, the_other_tests_cannot_be_chosen_while_one_runs,
                                                      each_test_has_a_page_with_its_last_run,
                                                      the_window_opens_on_the_chosen_test_with_nothing_in_it, nothing_moves_when_a_test_is_started,
                                                      a_window_without_the_measured_clocks_shows_none, a_driver_that_does_not_answer_leaves_the_window_usable, without_a_card_no_test_can_be_started,
                                                      the_lit_button_has_its_line_on_every_side, only_the_keyboard_draws_its_line_on_a_button,
                                                      the_switch_and_start_can_be_used_with_the_keyboard,
                                                      a_saved_run_is_charted, a_time_without_readings_is_empty_up_to_the_charts_edge, errors_that_crowd_are_a_band_under_the_readings, only_what_was_read_in_the_test_has_a_strip, nothing_is_charted_before_the_test_begins, the_chart_of_a_running_test_moves_along,
                                                      the_chart_of_a_running_test_moves_evenly, the_crosshair_of_a_running_test_moves_evenly,
                                                      the_spinner_the_clocks_and_the_chart_move_together,
                                                      an_axis_of_a_running_test_glides_to_its_new_top,
                                                      the_chart_of_a_running_test_can_be_zoomed, a_zoomed_chart_of_a_running_test_ends_where_the_test_does,
                                                      the_runs_saved_on_windows_are_charted,
                                                      the_runs_folder_is_listed, a_file_that_takes_long_to_read_keeps_no_run_before_it_off_the_list, a_folder_that_cannot_be_read_is_not_called_empty, a_narrow_window_lists_the_runs_without_the_clock, the_list_has_this_windows_run_while_it_goes_on,
                                                      the_about_page_has_slints_notice, stop_on_error_can_be_switched_off,
                                                      the_camera_copies_or_saves_the_window_as_it_was_at_the_click, a_screenshot_that_cannot_be_saved_says_so, the_camera_takes_a_test_that_runs,
                                                      a_run_in_another_window_is_not_taken_for_one_that_did_not_finish, a_window_is_not_opened_on_a_run_that_still_goes_on, the_runs_saved_on_windows_are_listed,
                                                      a_test_that_variables_are_set_for_is_marked_as_modified, what_is_set_and_is_no_variable_is_said_on_the_page, a_long_name_of_the_card_leaves_the_drivers_version_whole,
                                                      a_double_click_does_one_thing, a_quick_click_starts_the_test, errors_stay_in_the_row_of_a_load_that_dropped_out, an_error_after_counted_wrong_data_leaves_it_in_the_rows, an_error_is_said_as_soon_as_it_is_known, a_window_whose_engine_is_stuck_can_be_closed, a_pc_that_slept_while_a_test_stopped_gets_its_result, a_test_that_is_being_stopped_says_so_everywhere,
                                                      the_history_can_be_used_with_the_keyboard, a_long_time_has_room_in_the_list, the_scroll_bar_of_the_list_covers_no_clock, a_low_window_scrolls_to_the_rest_of_the_page, the_scroll_bar_of_a_low_window_covers_no_time, the_smallest_window_has_room_for_the_top_row_and_the_about_page, a_low_window_has_every_line_under_a_result, the_texts_that_tab_stops_at_are_marked, what_a_running_page_shows_is_what_the_run_file_has,
                                                      known_pages_look_as_in_the_kept_pictures]}
# Run only when named.
ON_A_DESKTOP = {f.__name__.replace("_", "-"): f for f in [a_saved_run_is_charted_on_a_scaled_screen, the_chart_of_a_running_test_moves_along_for_a_real_minute]}

# These take the longest, so they are started first.
LONG = ["the-runs-saved-on-windows-are-charted", "the-camera-copies-or-saves-the-window-as-it-was-at-the-click", "only-the-keyboard-draws-its-line-on-a-button",
        "each-test-has-a-page-with-its-last-run", "the-list-has-this-windows-run-while-it-goes-on", "the-spinner-the-clocks-and-the-chart-move-together"]


def parts_of(name):
    """In how many parts this check runs side by side. The first of LONG has up to four, since a folder can have many
    runs."""
    return max(1, min(4, len(saved_runs()[1]))) if name == LONG[0] else 1


# These time how something moves, so they can fail on a PC that is busy for a moment. Only they get a second try.
MOVEMENTS = ["nothing-moves-when-a-test-is-started", "the-chart-of-a-running-test-moves-along", "the-chart-of-a-running-test-moves-evenly", "the-crosshair-of-a-running-test-moves-evenly",
             "the-spinner-the-clocks-and-the-chart-move-together", "an-axis-of-a-running-test-glides-to-its-new-top"]
assert all(name in SPECIAL for name in LONG + MOVEMENTS)


def here(name):
    """Runs one check in this process. Returns the exit code for it: 0 if it passed, 1 if it failed, or SKIPPED.

    A check fails if a window or an engine crashed, even if everything else was as expected: a window can go on after
    one of its threads has crashed."""
    problem = None
    try:
        run(name) if name in RUNS else (SPECIAL | ON_A_DESKTOP)[name]()
    except Skipped as why:
        print(f"skipped {name}: {why}")
        return SKIPPED
    except Exception as e:
        problem = str(e) if isinstance(e, Failed) else f"{type(e).__name__}: {e}"
    finally:
        end_what_was_started()
    with open(SAID, errors="replace") if os.path.exists(SAID) else open(os.devnull) as f:
        said = f.read().splitlines()
    # The first crash: the line with its place, and its message, which ends where the hint about a backtrace begins.
    crash = next((i for i, line in enumerate(said) if "panicked at" in line), None)
    if problem is None and crash is None:
        print(f"ok      {name}")
        return 0
    print(f"FAILED  {name}: {problem or 'the program crashed, and everything else was as expected'}")
    if crash is None:
        lines = [line for line in said if "Error" in line][-3:]
    else:
        lines = list(itertools.takewhile(lambda line: not line.startswith(("note: ", "stack backtrace:")), said[crash:crash + 5]))
    for line in lines:
        print(f"        the window said: {line}")
    return 1


def side_by_side(names, n):
    """Runs each check in its own process, `n` at a time, and prints what it said, except for a failure that gets a
    second try. Returns those that failed, each with its output, and the names of those that were skipped."""
    todo, failed, skipped, saying = queue.Queue(), [], [], threading.Lock()
    for name in sorted(names, key=lambda name: LONG.index(name) if name in LONG else len(LONG)):
        for part in range(parts_of(name)):
            todo.put((name, f"{part + 1}/{parts_of(name)}"))
    running = set()

    def worker():
        while True:
            try:
                name, part = todo.get_nowait()
            except queue.Empty:
                return
            code, said = in_a_process(name, part, running)
            with saying:
                if code == SKIPPED:
                    skipped.append(name)
                elif code:
                    failed.append((name, part, said))
                if code in (0, SKIPPED) or name not in MOVEMENTS:
                    print(said, flush=True)
    workers = [threading.Thread(target=worker, daemon=True) for _ in range(n)]
    try:
        [w.start() for w in workers]
        while any(w.is_alive() for w in workers):
            time.sleep(0.1)
    finally:
        while not todo.empty():
            todo.get_nowait()
        # Each of them ends the processes that it has started.
        for process in list(running):
            process.terminate()
        [w.join(timeout=10) for w in workers]
    return failed, skipped


def in_a_process(name, part, running):
    with socket.socket() as free:
        free.bind(("127.0.0.1", 0))
        port = free.getsockname()[1]
    process = subprocess.Popen([sys.executable, os.path.abspath(__file__), "--built", *(["--shots", SHOTS] if SHOTS else []), name],
                               env=dict(os.environ, CHECK_PORT=str(port), CHECK_PART=part), stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    running.add(process)
    said = process.communicate()[0].rstrip()
    running.discard(process)
    return process.returncode, said


def main(args):
    global SHOTS
    built = "--built" in args
    n = max(1, min(7, len(os.sched_getaffinity(0)) // 2))
    names = []
    args = [arg for arg in args if arg != "--built"]
    while args:
        arg = args.pop(0)
        if arg in ("--shots", "--side-by-side"):
            if not args:
                sys.exit(f"{arg} needs a value after it.")
            value = args.pop(0)
            if arg == "--shots":
                SHOTS = os.path.abspath(value)
                os.makedirs(SHOTS, exist_ok=True)
            else:
                n = max(1, int(value))
        else:
            names.append(arg)
    everything = list(RUNS) + list(SPECIAL)
    unknown = [name for name in names if name not in everything and name not in ON_A_DESKTOP and name != "--keep-pictures"]
    if unknown:
        sys.exit(f"There is no check named {', '.join(unknown)}. There are:\n  " + "\n  ".join(everything + list(ON_A_DESKTOP)))
    if "--keep-pictures" in names and len(names) > 1:
        sys.exit("--keep-pictures makes the kept pictures and runs no check, so it can't be given with a check's name.")
    if not built:
        made = subprocess.run(["cargo", "build", "--locked", "--features", "slint/mcp", "--target-dir", os.path.join("target", "check")], cwd=os.path.join(HERE, ".."), env=dict(os.environ, SLINT_EMIT_DEBUG_INFO="1"))
        if made.returncode != 0 or not os.path.exists(APP):
            sys.exit("The program couldn't be built for the check.")
        os.makedirs(STANDIN, exist_ok=True)
        library = os.path.join(STANDIN, "libnvidia-ml.so.1")
        made = subprocess.run(["rustc", "--edition", "2021", "--crate-type", "cdylib", "--crate-name", "standin", "-C", "strip=symbols", "-o", library + ".new", os.path.join("tests", "standin", "driver.rs")], cwd=os.path.join(HERE, ".."))
        if made.returncode != 0:
            sys.exit("The stand-in for the driver couldn't be built.")
        os.replace(library + ".new", library)
    if names == ["--keep-pictures"]:
        return keep_pictures()
    names = list(dict.fromkeys(names)) or everything
    if len(names) == 1 and (built or parts_of(names[0]) == 1):
        sys.exit(here(names[0]))
    # Only one check at a time can have its window on the desktop.
    failed, skipped = side_by_side(names, 1 if any(name in ON_A_DESKTOP for name in names) else n)
    still, alone = {name for name, _, _ in failed if name not in MOVEMENTS}, set()
    for name, part, said in failed:
        if name in MOVEMENTS:
            code, again = in_a_process(name, part, set())
            (still if code else alone).add(name)
            print(again + "\n        That was on its own. Beside the others:\n        " + said.replace("\n", "\n        "), flush=True)
    print(f"{len(names) - len(skipped)} checks: " + ("all passed" if not failed else f"{len(still)} failed, {len(alone)} passed only when run alone") + (f", {len(skipped)} skipped" if skipped else ""))
    sys.exit(1 if still else 0)


if __name__ == "__main__":
    # When it is ended from outside, for example by a time limit, it cleans up as after an error.
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    try:
        main(sys.argv[1:])
    finally:
        end_what_was_started()
        shutil.rmtree(WORK, ignore_errors=True)
