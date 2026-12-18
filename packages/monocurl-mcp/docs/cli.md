# Monocurl Binary and CLI

The `monocurl` executable is both the desktop application and the command-line
interface.

- `monocurl` with no arguments launches the GUI.
- `monocurl ...` with command-line arguments runs the CLI path from the same
  binary.

The MCP server's `check_scene` and `render_frame` tools use this binary headless
when the desktop app is not running, and the app's live bridge when it is. The
commands below are what they run; you can also call them directly.

## Finding The Binary

If `monocurl` is on `PATH`, invoke it directly. Packaged installs commonly put
the GUI executable in one of these locations:

```sh
/Applications/Monocurl.app/Contents/MacOS/monocurl
/Applications/Monocurl.app/Contents/MacOS/Monocurl
```

On Windows, common packaged install locations are:

```text
C:\Program Files\Monocurl\monocurl.exe
C:\Program Files\Monocurl\Monocurl.exe
%LOCALAPPDATA%\Programs\Monocurl\monocurl.exe
```

Use the same executable for GUI and CLI. Launching it with no arguments opens
the desktop app; launching it with arguments runs the CLI command.

## General Usage

```sh
monocurl
monocurl help
monocurl help image
monocurl help video
monocurl help transcript
```

## Image Export

```sh
monocurl image <scene path> [options]
monocurl image lesson.mcs
monocurl image lesson.mcs --slide 2 --time 1.25 --resolution large
```

Options:

- `-o, --output <path>`: output path; extension is forced to `.png`.
- `-r, --resolution <preset>`: `small`, `medium`, or `large`.
- `--slide <index>`: zero-based visible slide index to capture.
- `--time <seconds>`: time within the selected slide.

If neither timestamp option is provided, image export captures the final frame.
If only one timestamp option is provided, the missing slide or time defaults to
`0`.

## Video Export

```sh
monocurl video <scene path> [options]
monocurl video lesson.mcs --resolution medium --fps 30
```

Options:

- `-o, --output <path>`: output path; extension is forced to `.mp4`.
- `-r, --resolution <preset>`: `small`, `medium`, or `large`.
- `--fps <number>`: frames per second.

## Transcript Inspection

```sh
monocurl transcript <scene path> [options]
monocurl transcript lesson.mcs
monocurl transcript lesson.mcs --slide 0 --time 0.5
```

The transcript command parses, compiles, seeks the scene, and prints only
Monocurl `print` output to stdout. Progress and runtime errors are written to
stderr.

Transcript seeking is strict by default. Strict seeking evaluates the normal
`Lerp` interpolation path even for completed animations before snapping to the
destination, and verifies scene snapshots after seek steps so invalid mesh,
camera, or background states are reported. Pass `--fast-seek` or `-fast-seek`
to use the GUI-style fast seek behavior that bypasses these extra checks

Options:

- `--slide <index>`: zero-based visible slide index to seek.
- `--time <seconds>`: time within the selected slide.
- `--fast-seek`, `-fast-seek`: skip strict transcript seek validation.

If neither timestamp option is provided, transcript inspection seeks to the
scene end. If only one timestamp option is provided, the missing slide or time
defaults to `0`.

## Talking To The Running App

When the desktop app is open it listens on a local socket (the live bridge, see
`monocurl://docs/live-protocol`). `monocurl live` is its command-line client:

```sh
monocurl live status                          # running apps and open files
monocurl live diagnostics lesson.mcs --end    # errors after running the whole scene
monocurl live diagnostics lesson.mcs --wait   # errors at the app's playhead, after it reloads the file
monocurl live watch                           # every change as one JSON line
monocurl live seek lesson.mcs 2 0.5           # slide 2 (slides count from 1), 0.5 s in
monocurl live capture lesson.mcs -o frame.png --slide 2
monocurl live call document/get '{"path": "/abs/lesson.mcs"}'
```

`diagnostics` prints `path:line:col: severity: message` and exits 1 when there
are errors. It opens the file in a background tab if needed. Runtime errors only
cover code the playhead has passed, so use `--end` to check a whole scene.
