//! switchmonitor: PURE RUST with dbus-rs (synchronous)
//! Direct D-Bus communication - NO subprocesses, NO async complexity!

use anyhow::{Context, Result};
use clap::Parser;
use dbus::arg::{RefArg, Variant};
use dbus::blocking::{BlockingSender, Connection};
use std::collections::HashMap;
use std::time::Duration;

const HDMI_OUTPUT: &str = "HDMI-1";
const EDP_OUTPUT: &str = "eDP-1";
const HDMI_WIDTH: i32 = 2560;
const HDMI_HEIGHT: i32 = 1440;
const EDP_WIDTH: i32 = 1920;
const EDP_HEIGHT: i32 = 1080;

#[derive(Parser)]
#[command(name = "switchmonitor")]
#[command(about = "GNOME display tool - Pure Rust, Direct D-Bus (sync)", long_about = None)]
struct Cli {
    /// Show current display configuration
    #[arg(long)]
    current: bool,

    /// Configure specific output
    #[arg(long)]
    output: Option<String>,

    /// Set mode (WIDTHxHEIGHT)
    #[arg(long, requires = "output")]
    mode: Option<String>,

    /// Turn off output
    #[arg(long, requires = "output")]
    off: bool,
}

struct DisplayState {
    serial: u32,
    monitors: Vec<MonitorInfo>,
}

struct MonitorInfo {
    connector: String,
    vendor: String,
    product: String,
    serial_num: String,
    modes: Vec<ModeInfo>,
    active: bool,
}

struct ModeInfo {
    id: String,
    width: i32,
    height: i32,
    refresh: f64,
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    // If no arguments, do simple toggle
    if !cli.current && cli.output.is_none() {
        return simple_toggle();
    }

    // Get current state
    let state = get_display_state()?;

    if cli.current {
        print_current(&state);
        return Ok(());
    }

    // Handle output configuration
    if let Some(output_name) = &cli.output {
        configure_output(&state, output_name, &cli)?;
    }

    Ok(())
}

fn simple_toggle() -> Result<()> {
    let state = get_display_state()?;

    // Check if HDMI is active
    let hdmi_active = state
        .monitors
        .iter()
        .any(|m| m.connector == HDMI_OUTPUT && m.active);

    let (target, _other, width, height) = if hdmi_active {
        println!("HDMI-1 active → Switching to eDP-1");
        (EDP_OUTPUT, HDMI_OUTPUT, EDP_WIDTH, EDP_HEIGHT)
    } else {
        println!("eDP-1 active → Switching to HDMI-1");
        (HDMI_OUTPUT, EDP_OUTPUT, HDMI_WIDTH, HDMI_HEIGHT)
    };

    // Find target monitor and mode
    let target_monitor = state
        .monitors
        .iter()
        .find(|m| m.connector == target)
        .context(format!("Monitor {} not found", target))?;

    let mode = find_mode(target_monitor, width, height)
        .context(format!("No mode {}x{} found", width, height))?;

    // Apply: enable target monitor
    apply_single_monitor(state.serial, target, &mode.id)?;

    println!("✓ Switched to {}", target);
    Ok(())
}

fn get_display_state() -> Result<DisplayState> {
    let conn = Connection::new_session().context("Failed to connect to D-Bus")?;

    // Call GetCurrentState using the blocking API
    // We'll use the connection directly to get the Message
    use dbus::Message;

    let method_msg = Message::new_method_call(
        "org.gnome.Mutter.DisplayConfig",
        "/org/gnome/Mutter/DisplayConfig",
        "org.gnome.Mutter.DisplayConfig",
        "GetCurrentState",
    )
    .map_err(|e| anyhow::anyhow!("Failed to create method call: {}", e))?;

    let reply = conn
        .send_with_reply_and_block(method_msg, Duration::from_millis(5000))
        .context("GetCurrentState D-Bus call failed")?;

    // Use get_items to get MessageItems from the reply
    use dbus::arg::messageitem::MessageItem;
    let items = reply.get_items();

    if items.len() < 3 {
        anyhow::bail!("Expected at least 3 return values from GetCurrentState");
    }

    // First argument: serial (u32)
    let serial = if let MessageItem::UInt32(s) = items[0] {
        s
    } else {
        anyhow::bail!("Expected u32 for serial");
    };

    // Second argument: monitors array
    let monitors_array = if let MessageItem::Array(ref arr) = items[1] {
        arr
    } else {
        anyhow::bail!("Expected array for monitors");
    };

    // Third argument: logical monitors array
    let logical_monitors_array = if let MessageItem::Array(ref arr) = items[2] {
        arr
    } else {
        anyhow::bail!("Expected array for logical monitors");
    };

    // Parse monitors
    let mut monitors = parse_monitors_from_items(monitors_array)?;

    // Mark active monitors
    mark_active_monitors_from_items(&mut monitors, logical_monitors_array)?;

    Ok(DisplayState { serial, monitors })
}

fn parse_monitors_from_items(monitors_array: &[dbus::arg::messageitem::MessageItem]) -> Result<Vec<MonitorInfo>> {
    use dbus::arg::messageitem::MessageItem;
    let mut monitors = Vec::new();

    for monitor_item in monitors_array {
        // Each monitor is a struct
        let monitor_struct = if let MessageItem::Struct(ref fields) = monitor_item {
            fields
        } else {
            continue;
        };

        if monitor_struct.len() < 2 {
            continue;
        }

        // Field 0: connector info (name, vendor, product, serial) - a struct
        let conn_info = if let MessageItem::Struct(ref fields) = monitor_struct[0] {
            fields
        } else {
            continue;
        };

        let connector = if let MessageItem::Str(ref s) = conn_info[0] {
            s.clone()
        } else {
            String::new()
        };
        let vendor = if let MessageItem::Str(ref s) = conn_info[1] {
            s.clone()
        } else {
            String::new()
        };
        let product = if let MessageItem::Str(ref s) = conn_info[2] {
            s.clone()
        } else {
            String::new()
        };
        let serial_num = if let MessageItem::Str(ref s) = conn_info[3] {
            s.clone()
        } else {
            String::new()
        };

        // Field 1: modes array
        let modes = if let MessageItem::Array(ref modes_array) = monitor_struct[1] {
            parse_modes_from_items(modes_array)?
        } else {
            Vec::new()
        };

        monitors.push(MonitorInfo {
            connector,
            vendor,
            product,
            serial_num,
            modes,
            active: false,
        });
    }

    Ok(monitors)
}

fn parse_modes_from_items(modes_array: &[dbus::arg::messageitem::MessageItem]) -> Result<Vec<ModeInfo>> {
    use dbus::arg::messageitem::MessageItem;
    let mut modes = Vec::new();

    for mode_item in modes_array {
        let mode_fields = if let MessageItem::Struct(ref fields) = mode_item {
            fields
        } else {
            continue;
        };

        if mode_fields.len() < 4 {
            continue;
        }

        let id = if let MessageItem::Str(ref s) = mode_fields[0] {
            s.clone()
        } else {
            String::new()
        };
        let width = if let MessageItem::Int32(w) = mode_fields[1] {
            w
        } else {
            0
        };
        let height = if let MessageItem::Int32(h) = mode_fields[2] {
            h
        } else {
            0
        };
        let refresh = if let MessageItem::Double(r) = mode_fields[3] {
            r
        } else {
            0.0
        };

        modes.push(ModeInfo {
            id,
            width,
            height,
            refresh,
        });
    }

    Ok(modes)
}

fn mark_active_monitors_from_items(
    monitors: &mut [MonitorInfo],
    logical_monitors_array: &[dbus::arg::messageitem::MessageItem],
) -> Result<()> {
    use dbus::arg::messageitem::MessageItem;

    for lm_item in logical_monitors_array {
        let lm_fields = if let MessageItem::Struct(ref fields) = lm_item {
            fields
        } else {
            continue;
        };

        // Field 5 is physical monitors array
        if lm_fields.len() <= 5 {
            continue;
        }

        if let MessageItem::Array(ref phys_monitors) = lm_fields[5] {
            for phys_item in phys_monitors.iter() {
                if let MessageItem::Struct(ref phys_fields) = phys_item {
                    if !phys_fields.is_empty() {
                        if let MessageItem::Str(ref connector_name) = phys_fields[0] {
                            // Mark this monitor as active
                            if let Some(monitor) =
                                monitors.iter_mut().find(|m| m.connector == connector_name.as_str())
                            {
                                monitor.active = true;
                            }
                        }
                    }
                }
            }
        }
    }

    Ok(())
}

fn apply_single_monitor(serial: u32, connector: &str, mode_id: &str) -> Result<()> {
    let conn = Connection::new_session()?;
    let proxy = conn.with_proxy(
        "org.gnome.Mutter.DisplayConfig",
        "/org/gnome/Mutter/DisplayConfig",
        Duration::from_millis(5000),
    );

    // Build logical monitor configuration
    // Structure: Array of (x, y, scale, transform, is_primary, outputs)
    // outputs: Array of (connector, mode_id, properties)

    let x: i32 = 0;
    let y: i32 = 0;
    let scale: f64 = 1.0;
    let transform: u32 = 0;
    let is_primary: bool = true;

    let output_props: HashMap<String, Variant<Box<dyn RefArg>>> = HashMap::new();
    let outputs = vec![(connector, mode_id, output_props)];

    let logical_monitor = (x, y, scale, transform, is_primary, outputs);
    let logical_monitors = vec![logical_monitor];

    let method: u32 = 1; // 1 = temporary, 2 = persistent
    let global_props: HashMap<String, Variant<Box<dyn RefArg>>> = HashMap::new();

    // Call ApplyMonitorsConfig
    let _: () = proxy
        .method_call(
            "org.gnome.Mutter.DisplayConfig",
            "ApplyMonitorsConfig",
            (serial, method, logical_monitors, global_props),
        )
        .context("ApplyMonitorsConfig failed")?;

    Ok(())
}

fn find_mode(monitor: &MonitorInfo, width: i32, height: i32) -> Option<&ModeInfo> {
    monitor
        .modes
        .iter()
        .filter(|m| m.width == width && m.height == height)
        .max_by(|a, b| a.refresh.partial_cmp(&b.refresh).unwrap())
}

fn configure_output(state: &DisplayState, output_name: &str, cli: &Cli) -> Result<()> {
    let monitor = state
        .monitors
        .iter()
        .find(|m| m.connector == output_name)
        .context(format!("Monitor {} not found", output_name))?;

    if cli.off {
        println!("Turning off {} not yet implemented", output_name);
        return Ok(());
    }

    if let Some(mode_str) = &cli.mode {
        let parts: Vec<&str> = mode_str.split('x').collect();
        if parts.len() != 2 {
            anyhow::bail!("Invalid mode format. Use WIDTHxHEIGHT");
        }

        let width: i32 = parts[0].parse()?;
        let height: i32 = parts[1].parse()?;

        let mode = find_mode(monitor, width, height)
            .context(format!("Mode {}x{} not found", width, height))?;

        apply_single_monitor(state.serial, &monitor.connector, &mode.id)?;
        println!("✓ Configured {}", output_name);
    }

    Ok(())
}

fn print_current(state: &DisplayState) {
    println!("Display Configuration:\n");
    println!("Serial: {}\n", state.serial);

    for mon in &state.monitors {
        let status = if mon.active { "✓ active" } else { "  inactive" };
        println!(
            "{} {} ({} {})",
            status, mon.connector, mon.vendor, mon.product
        );

        if !mon.modes.is_empty() {
            println!("  Modes:");
            for mode in mon.modes.iter().take(10) {
                println!(
                    "    {}x{} @ {:.2}Hz",
                    mode.width, mode.height, mode.refresh
                );
            }
            if mon.modes.len() > 10 {
                println!("    ... and {} more", mon.modes.len() - 10);
            }
        }
        println!();
    }
}
