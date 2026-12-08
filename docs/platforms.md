# Platform notes

RepoMap ships two executables: `repomap` (CLI) and `repomap-desktop` (GUI).
The CLI has no runtime dependencies beyond the C runtime. The desktop app is a
native window drawn with OpenGL through `egui`/`eframe`; it never embeds a
browser engine.

## Supported platforms

| OS | Primary (P0) | Secondary (P1) | Desktop windowing |
|---|---|---|---|
| Windows | x64 | ARM64 | Win32 |
| macOS | Apple Silicon | Intel | Cocoa |
| Linux (glibc) | x64 | ARM64 | X11 or Wayland |

Priorities follow [requirements.md](requirements.md#platforms).

## Linux runtime libraries

The desktop app loads these libraries at runtime. Most desktop distributions
install them by default; minimal or container images may not.

| Purpose | Debian / Ubuntu package | Fedora package |
|---|---|---|
| Keyboard handling | `libxkbcommon0`, `libxkbcommon-x11-0` | `libxkbcommon`, `libxkbcommon-x11` |
| OpenGL / EGL | `libgl1`, `libegl1` (Mesa) | `mesa-libGL`, `mesa-libEGL` |
| X11 (when not on Wayland) | `libx11-6`, `libxcursor1`, `libxrandr2`, `libxi6` | `libX11`, `libXcursor`, `libXrandr`, `libXi` |
| Folder dialog | `xdg-desktop-portal` and a backend (`-gtk`, `-gnome`, or `-kde`) | same |

Without a portal the **Open folder…** dialog cannot appear; type the folder
path on the start screen instead. A machine without GPU drivers can run the
app with Mesa's software renderer (`LIBGL_ALWAYS_SOFTWARE=1`).

## Display scaling

The app follows the display's scale factor reported by the operating system
and applies the **interface scale** from Settings on top of it
(`Ctrl` + `+` / `-` / `0` change it too). The value is clamped to 0.5–3.0 and
remembered between sessions.

## Themes

**System** follows the operating system's light or dark preference where the
windowing system reports it; **Light** and **Dark** override it.

## Data locations

| OS | Index data | Configuration (`config.toml`, `desktop.json`) |
|---|---|---|
| Windows | `%LOCALAPPDATA%\RepoMap` | `%APPDATA%\RepoMap` |
| macOS | `~/Library/Application Support/RepoMap` | `~/Library/Application Support/RepoMap` |
| Linux | `$XDG_DATA_HOME/RepoMap` or `~/.local/share/RepoMap` | `$XDG_CONFIG_HOME/RepoMap` or `~/.config/RepoMap` |

`REPOMAP_DATA_DIR` and `REPOMAP_CONFIG_DIR` override both, for portable
installs.

## Verifying the desktop app

`repomap-desktop --smoke-test [PROJECT]` opens a real window, indexes the
project (the current directory when omitted) on the background task queue,
renders the architecture view, and exits with status 0 once frames have been
drawn from the new snapshot, or 1 on any failure or after two minutes. It
uses the same data directories as a normal run, so point `REPOMAP_DATA_DIR`
at a scratch directory when trying it.

| Platform | How the GUI is verified on every push |
|---|---|
| Linux x64 | `--smoke-test` under Xvfb with Mesa's software renderer |
| macOS (Apple Silicon) | `--smoke-test` in the runner's desktop session |
| Windows x64 | Built and unit-tested (including the headless UI tests); hosted runners lack an OpenGL 3 driver, so `--smoke-test` is run by hand before each release |

The CLI suites, including the AT-13 golden comparison, run on all three.
