# switchmonitor

A lightweight GNOME display toggle tool written in pure Rust. Switches between monitors using direct D-Bus communication — no subprocesses, no async complexity.

## Features

- **Quick toggle** between two monitors with a single command
- **Show current display state** with all connected monitors and available modes
- **Configure specific outputs** by connector name and resolution
- Pure Rust, synchronous D-Bus — minimal dependencies, small binary

## Requirements

- Linux with a GNOME desktop environment (Mutter)
- D-Bus session access
- `libdbus-1` development libraries (for building)

## Installation

### Build from source

```sh
# Install libdbus-1 (Debian/Ubuntu)
sudo apt install libdbus-1-dev

# Arch Linux
sudo pacman -S dbus

# Build
cargo build --release

# Install
cp target/release/switchmonitor ~/.local/bin/
```

## Usage

### Quick toggle (default)

```sh
switchmonitor
```

Toggles between HDMI-1 and eDP-1 based on which is currently active.

Hardcoded defaults:

| Output | Resolution |
|--------|------------|
| HDMI-1 | 2560×1440  |
| eDP-1  | 1920×1080  |

### Show current configuration

```sh
switchmonitor --current
```

Example output:

```text
Serial: 42
  ✓ HDMI-1 (Dell U2722D)
    Modes: 2560x1440@60 2560x1440@30 1920x1080@60 ...
    eDP-1 (BOE 0x0964)
    Modes: 1920x1080@60 1920x1080@48 ...
```

### Configure a specific output

```sh
switchmonitor --output HDMI-1 --mode 2560x1440
```

Activates HDMI-1 at 2560×1440 using the highest available refresh rate.

### Turn off an output

```sh
switchmonitor --output eDP-1 --off
```

## Customization

The default toggle targets are compile-time constants in `src/main.rs`:

```rust
const HDMI_OUTPUT: &str = "HDMI-1";
const EDP_OUTPUT: &str  = "eDP-1";
const HDMI_WIDTH: i32   = 2560;
const HDMI_HEIGHT: i32  = 1440;
const EDP_WIDTH: i32    = 1920;
const EDP_HEIGHT: i32   = 1080;
```

Edit these to match your connector names and preferred resolutions, then rebuild.

Use `switchmonitor --current` to discover your connector names.

## How it works

switchmonitor communicates directly with the GNOME Mutter display configuration API over D-Bus:

1. `GetCurrentState()` — queries connected monitors, their available modes, and which are active
2. `ApplyMonitorsConfig()` — applies the new configuration

No external tools (like `xrandr` or `gnome-randr`) are invoked.

## Development

```sh
cargo test    # run unit tests
cargo build   # debug build
cargo build --release  # optimized, stripped binary
```

## License

MIT
