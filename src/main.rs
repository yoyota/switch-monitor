//! switchmonitor: PURE RUST with dbus-rs (synchronous)
//! Direct D-Bus communication - NO subprocesses, NO async complexity!

use anyhow::{Context, Result};
use clap::Parser;
use dbus::Message;
use dbus::arg::messageitem::MessageItem;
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

    if !cli.current && cli.output.is_none() {
        return simple_toggle();
    }

    let state = get_display_state()?;

    if cli.current {
        print_current(&state);
        return Ok(());
    }

    if let Some(output_name) = &cli.output {
        configure_output(&state, output_name, &cli)?;
    }

    Ok(())
}

fn simple_toggle() -> Result<()> {
    let state = get_display_state()?;

    let hdmi_active = state
        .monitors
        .iter()
        .any(|m| m.connector == HDMI_OUTPUT && m.active);

    let (target, width, height) = if hdmi_active {
        println!("HDMI-1 active → Switching to eDP-1");
        (EDP_OUTPUT, EDP_WIDTH, EDP_HEIGHT)
    } else {
        println!("eDP-1 active → Switching to HDMI-1");
        (HDMI_OUTPUT, HDMI_WIDTH, HDMI_HEIGHT)
    };

    let target_monitor = state
        .monitors
        .iter()
        .find(|m| m.connector == target)
        .with_context(|| format!("Monitor {} not found", target))?;

    let mode = find_mode(target_monitor, width, height)
        .with_context(|| format!("No mode {}x{} found", width, height))?;

    apply_single_monitor(state.serial, target, &mode.id)?;

    println!("✓ Switched to {}", target);
    Ok(())
}

fn configure_output(state: &DisplayState, output_name: &str, cli: &Cli) -> Result<()> {
    let monitor = state
        .monitors
        .iter()
        .find(|m| m.connector == output_name)
        .with_context(|| format!("Monitor {} not found", output_name))?;

    if cli.off {
        println!("Turning off {} not yet implemented", output_name);
        return Ok(());
    }

    if let Some(mode_str) = &cli.mode {
        let (width_str, height_str) = mode_str
            .split_once('x')
            .context("Invalid mode format. Use WIDTHxHEIGHT")?;

        let width: i32 = width_str.parse()?;
        let height: i32 = height_str.parse()?;

        let mode = find_mode(monitor, width, height)
            .with_context(|| format!("Mode {}x{} not found", width, height))?;

        apply_single_monitor(state.serial, &monitor.connector, &mode.id)?;
        println!("✓ Configured {}", output_name);
    }

    Ok(())
}

fn find_mode(monitor: &MonitorInfo, width: i32, height: i32) -> Option<&ModeInfo> {
    monitor
        .modes
        .iter()
        .filter(|m| m.width == width && m.height == height)
        .max_by(|a, b| a.refresh.partial_cmp(&b.refresh).unwrap_or(std::cmp::Ordering::Equal))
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
                println!("    {}x{} @ {:.2}Hz", mode.width, mode.height, mode.refresh);
            }
            if mon.modes.len() > 10 {
                println!("    ... and {} more", mon.modes.len() - 10);
            }
        }
        println!();
    }
}

fn get_display_state() -> Result<DisplayState> {
    let conn = Connection::new_session().context("Failed to connect to D-Bus")?;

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

    let items = reply.get_items();

    if items.len() < 3 {
        anyhow::bail!("Expected at least 3 return values from GetCurrentState");
    }

    let MessageItem::UInt32(serial) = items[0] else {
        anyhow::bail!("Expected u32 for serial");
    };

    let MessageItem::Array(ref monitors_array) = items[1] else {
        anyhow::bail!("Expected array for monitors");
    };

    let MessageItem::Array(ref logical_monitors_array) = items[2] else {
        anyhow::bail!("Expected array for logical monitors");
    };

    let mut monitors = parse_monitors_from_items(monitors_array)?;
    mark_active_monitors_from_items(&mut monitors, logical_monitors_array)?;

    Ok(DisplayState { serial, monitors })
}

fn parse_monitors_from_items(monitors_array: &[MessageItem]) -> Result<Vec<MonitorInfo>> {
    let mut monitors = Vec::new();

    for monitor_item in monitors_array {
        let MessageItem::Struct(ref monitor_struct) = monitor_item else { continue };
        if monitor_struct.len() < 2 {
            continue;
        }

        let MessageItem::Struct(ref conn_info) = monitor_struct[0] else { continue };
        if conn_info.len() < 4 {
            continue;
        }

        let connector = extract_str(&conn_info[0]);
        let vendor = extract_str(&conn_info[1]);
        let product = extract_str(&conn_info[2]);
        let serial_num = extract_str(&conn_info[3]);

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

fn parse_modes_from_items(modes_array: &[MessageItem]) -> Result<Vec<ModeInfo>> {
    let mut modes = Vec::new();

    for mode_item in modes_array {
        let MessageItem::Struct(ref mode_fields) = mode_item else { continue };
        if mode_fields.len() < 4 {
            continue;
        }

        let id = extract_str(&mode_fields[0]);
        let width = if let MessageItem::Int32(w) = mode_fields[1] { w } else { 0 };
        let height = if let MessageItem::Int32(h) = mode_fields[2] { h } else { 0 };
        let refresh = if let MessageItem::Double(r) = mode_fields[3] { r } else { 0.0 };

        modes.push(ModeInfo { id, width, height, refresh });
    }

    Ok(modes)
}

fn mark_active_monitors_from_items(
    monitors: &mut [MonitorInfo],
    logical_monitors_array: &[MessageItem],
) -> Result<()> {
    for lm_item in logical_monitors_array {
        let MessageItem::Struct(ref lm_fields) = lm_item else { continue };
        if lm_fields.len() <= 5 {
            continue;
        }
        let MessageItem::Array(ref phys_monitors) = lm_fields[5] else { continue };

        for phys_item in phys_monitors.iter() {
            let MessageItem::Struct(ref phys_fields) = phys_item else { continue };
            let Some(MessageItem::Str(ref connector_name)) = phys_fields.first() else { continue };
            if let Some(monitor) = monitors.iter_mut().find(|m| m.connector == connector_name.as_str()) {
                monitor.active = true;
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

    let output_props: HashMap<String, Variant<Box<dyn RefArg>>> = HashMap::new();
    let logical_monitors = vec![(0i32, 0i32, 1.0f64, 0u32, true, vec![(connector, mode_id, output_props)])];
    let global_props: HashMap<String, Variant<Box<dyn RefArg>>> = HashMap::new();

    let _: () = proxy
        .method_call(
            "org.gnome.Mutter.DisplayConfig",
            "ApplyMonitorsConfig",
            (serial, 1u32, logical_monitors, global_props),
        )
        .context("ApplyMonitorsConfig failed")?;

    Ok(())
}

fn extract_str(item: &MessageItem) -> String {
    if let MessageItem::Str(s) = item { s.clone() } else { String::new() }
}
