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

## Installing a release

Each [GitHub Release](https://github.com/mutantsue/RepoMap/releases) has one
archive per target, a `.sha256` file per archive, and a combined
`SHA256SUMS`:

| Target | Archive |
|---|---|
| Linux x64 (glibc 2.35+) | `repomap-<version>-x86_64-unknown-linux-gnu.tar.gz` |
| Linux ARM64 (glibc 2.35+) | `repomap-<version>-aarch64-unknown-linux-gnu.tar.gz` |
| macOS Apple Silicon | `repomap-<version>-aarch64-apple-darwin.tar.gz` |
| macOS Intel | `repomap-<version>-x86_64-apple-darwin.tar.gz` |
| Windows x64 | `repomap-<version>-x86_64-pc-windows-msvc.zip` |
| Windows ARM64 | `repomap-<version>-aarch64-pc-windows-msvc.zip` |

An archive holds `repomap` and `repomap-desktop` (`.exe` on Windows), the
README, license, changelog, security policy, example configuration, and the
CLI, platform, and language reference. Nothing is installed system-wide:
put the two binaries anywhere on your `PATH`.

Verify the download before running it:

```bash
sha256sum --check --ignore-missing SHA256SUMS
```

On macOS use `shasum -a 256 --check --ignore-missing SHA256SUMS`; on
Windows, compare the output of
`Get-FileHash repomap-<version>-x86_64-pc-windows-msvc.zip` with the
archive's `.sha256` file.

The binaries are not code-signed yet. On **macOS**, Gatekeeper blocks
programs downloaded from the internet that are not notarized; after
verifying the checksum, remove the quarantine attribute from the extracted
folder with `xattr -dr com.apple.quarantine repomap-<version>-<target>`. On
**Windows**, SmartScreen may warn on first launch; choose **More info → Run
anyway** after verifying the checksum. Release archives are built by the
public workflow in `.github/workflows/release.yml` from the tagged commit.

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
