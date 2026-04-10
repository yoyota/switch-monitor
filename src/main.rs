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
        let modes = if let MessageItem::Array(ref modes_array) = monitor_struct[1] {
            parse_modes_from_items(modes_array)?
        } else {
            Vec::new()
        };

        monitors.push(MonitorInfo {
            connector,
            vendor,
            product,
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

#[cfg(test)]
mod tests {
    use super::*;
    use dbus::arg::messageitem::MessageItem;

    // --- Helpers ---

    fn make_mode_info(id: &str, width: i32, height: i32, refresh: f64) -> ModeInfo {
        ModeInfo {
            id: id.to_string(),
            width,
            height,
            refresh,
        }
    }

    fn make_monitor_info(connector: &str, modes: Vec<ModeInfo>) -> MonitorInfo {
        MonitorInfo {
            connector: connector.to_string(),
            vendor: "TestVendor".to_string(),
            product: "TestProduct".to_string(),
            modes,
            active: false,
        }
    }

    /// Build a well-formed MessageItem::Struct representing a single mode.
    fn mode_struct(id: &str, width: i32, height: i32, refresh: f64) -> MessageItem {
        MessageItem::Struct(vec![
            MessageItem::Str(id.to_string()),
            MessageItem::Int32(width),
            MessageItem::Int32(height),
            MessageItem::Double(refresh),
        ])
    }

    /// Build a MessageItem::Array from a non-empty Vec of same-type items.
    fn make_array(items: Vec<MessageItem>) -> MessageItem {
        MessageItem::new_array(items).expect("failed to build test array")
    }

    /// Build a placeholder modes array containing a single Str item.
    ///
    /// `parse_modes_from_items` skips non-struct items, so this array
    /// results in an empty modes vec — suitable whenever the test does not
    /// care about modes content but needs the monitor struct to be well-formed.
    fn placeholder_modes_array() -> MessageItem {
        make_array(vec![MessageItem::Str("_placeholder_".to_string())])
    }

    /// Build a well-formed monitor MessageItem::Struct.
    ///
    /// Structure: ( (connector, vendor, product, serial), [modes...] )
    ///
    /// When `modes` is empty the field is a placeholder array of Str items,
    /// which `parse_modes_from_items` ignores, producing an empty modes vec.
    fn monitor_struct(
        connector: &str,
        vendor: &str,
        product: &str,
        serial: &str,
        modes: Vec<MessageItem>,
    ) -> MessageItem {
        let conn_info = MessageItem::Struct(vec![
            MessageItem::Str(connector.to_string()),
            MessageItem::Str(vendor.to_string()),
            MessageItem::Str(product.to_string()),
            MessageItem::Str(serial.to_string()),
        ]);
        let modes_field = if modes.is_empty() {
            placeholder_modes_array()
        } else {
            make_array(modes)
        };
        MessageItem::Struct(vec![conn_info, modes_field])
    }

    /// Build a physical-monitor struct used inside a logical monitor entry.
    fn phys_monitor_struct(connector: &str) -> MessageItem {
        MessageItem::Struct(vec![MessageItem::Str(connector.to_string())])
    }

    /// Build a logical monitor MessageItem::Struct with 6 fields where field[5]
    /// is an Array of physical monitor structs.
    fn logical_monitor_struct(connectors: Vec<&str>) -> MessageItem {
        let phys_items: Vec<MessageItem> = connectors
            .into_iter()
            .map(phys_monitor_struct)
            .collect();
        let phys_array = make_array(phys_items);
        // Fields 0-4 are placeholders; field 5 is the physical monitors array.
        MessageItem::Struct(vec![
            MessageItem::Int32(0),    // x
            MessageItem::Int32(0),    // y
            MessageItem::Double(1.0), // scale
            MessageItem::UInt32(0),   // transform
            MessageItem::Bool(true),  // primary
            phys_array,
        ])
    }

    // =========================================================================
    // find_mode tests
    // =========================================================================

    mod find_mode_tests {
        use super::*;

        #[test]
        fn happy_path_single_matching_mode() {
            let monitor = make_monitor_info(
                "DP-1",
                vec![make_mode_info("mode1", 1920, 1080, 60.0)],
            );
            let result = find_mode(&monitor, 1920, 1080);
            assert!(result.is_some());
            let m = result.unwrap();
            assert_eq!(m.id, "mode1");
            assert_eq!(m.width, 1920);
            assert_eq!(m.height, 1080);
        }

        #[test]
        fn happy_path_multiple_refresh_rates_returns_highest() {
            let monitor = make_monitor_info(
                "DP-1",
                vec![
                    make_mode_info("mode_60", 2560, 1440, 60.0),
                    make_mode_info("mode_144", 2560, 1440, 144.0),
                    make_mode_info("mode_75", 2560, 1440, 75.0),
                ],
            );
            let result = find_mode(&monitor, 2560, 1440);
            assert!(result.is_some());
            assert_eq!(result.unwrap().id, "mode_144");
        }

        #[test]
        fn edge_no_modes_returns_none() {
            let monitor = make_monitor_info("DP-1", vec![]);
            assert!(find_mode(&monitor, 1920, 1080).is_none());
        }

        #[test]
        fn edge_no_matching_resolution_returns_none() {
            let monitor = make_monitor_info(
                "DP-1",
                vec![make_mode_info("mode1", 1280, 720, 60.0)],
            );
            assert!(find_mode(&monitor, 1920, 1080).is_none());
        }

        #[test]
        fn edge_all_same_refresh_rate_does_not_panic() {
            let monitor = make_monitor_info(
                "DP-1",
                vec![
                    make_mode_info("mode_a", 1920, 1080, 60.0),
                    make_mode_info("mode_b", 1920, 1080, 60.0),
                ],
            );
            // Should return one result without panicking; correctness does not
            // depend on which one is chosen when refresh rates are equal.
            assert!(find_mode(&monitor, 1920, 1080).is_some());
        }

        #[test]
        fn edge_width_matches_but_height_does_not_returns_none() {
            let monitor = make_monitor_info(
                "DP-1",
                vec![make_mode_info("mode1", 1920, 1080, 60.0)],
            );
            // Correct width, wrong height
            assert!(find_mode(&monitor, 1920, 720).is_none());
        }

        #[test]
        fn edge_height_matches_but_width_does_not_returns_none() {
            let monitor = make_monitor_info(
                "DP-1",
                vec![make_mode_info("mode1", 1920, 1080, 60.0)],
            );
            // Wrong width, correct height
            assert!(find_mode(&monitor, 1280, 1080).is_none());
        }
    }

    // =========================================================================
    // extract_str tests
    // =========================================================================

    mod extract_str_tests {
        use super::*;

        #[test]
        fn happy_path_str_variant_returns_string() {
            let item = MessageItem::Str("hello".to_string());
            assert_eq!(extract_str(&item), "hello");
        }

        #[test]
        fn happy_path_empty_str_returns_empty_string() {
            let item = MessageItem::Str(String::new());
            assert_eq!(extract_str(&item), "");
        }

        #[test]
        fn edge_int32_returns_empty_string() {
            let item = MessageItem::Int32(42);
            assert_eq!(extract_str(&item), "");
        }

        #[test]
        fn edge_double_returns_empty_string() {
            let item = MessageItem::Double(3.14);
            assert_eq!(extract_str(&item), "");
        }

        #[test]
        fn edge_uint32_returns_empty_string() {
            let item = MessageItem::UInt32(0);
            assert_eq!(extract_str(&item), "");
        }
    }

    // =========================================================================
    // parse_modes_from_items tests
    // =========================================================================

    mod parse_modes_from_items_tests {
        use super::*;

        #[test]
        fn happy_path_single_well_formed_struct() {
            let items = vec![mode_struct("1080p60", 1920, 1080, 60.0)];
            let result = parse_modes_from_items(&items).unwrap();
            assert_eq!(result.len(), 1);
            assert_eq!(result[0].id, "1080p60");
            assert_eq!(result[0].width, 1920);
            assert_eq!(result[0].height, 1080);
            assert_eq!(result[0].refresh, 60.0);
        }

        #[test]
        fn happy_path_multiple_structs_preserves_order() {
            let items = vec![
                mode_struct("mode_a", 1920, 1080, 60.0),
                mode_struct("mode_b", 2560, 1440, 144.0),
            ];
            let result = parse_modes_from_items(&items).unwrap();
            assert_eq!(result.len(), 2);
            assert_eq!(result[0].id, "mode_a");
            assert_eq!(result[1].id, "mode_b");
        }

        #[test]
        fn edge_empty_slice_returns_empty_vec() {
            let result = parse_modes_from_items(&[]).unwrap();
            assert!(result.is_empty());
        }

        #[test]
        fn edge_struct_with_fewer_than_4_fields_is_skipped() {
            // 3-field struct: id, width, height — refresh is missing
            let item = MessageItem::Struct(vec![
                MessageItem::Str("short".to_string()),
                MessageItem::Int32(1920),
                MessageItem::Int32(1080),
            ]);
            let result = parse_modes_from_items(&[item]).unwrap();
            assert!(result.is_empty());
        }

        #[test]
        fn edge_non_struct_item_is_skipped_no_panic() {
            let item = MessageItem::Str("not_a_struct".to_string());
            let result = parse_modes_from_items(&[item]).unwrap();
            assert!(result.is_empty());
        }

        #[test]
        fn edge_wrong_field_types_default_to_zero() {
            // Str where Int32/Double are expected → width=0, height=0, refresh=0.0
            let item = MessageItem::Struct(vec![
                MessageItem::Str("id_ok".to_string()),
                MessageItem::Str("not_int".to_string()),    // width field
                MessageItem::Str("not_int".to_string()),    // height field
                MessageItem::Str("not_double".to_string()), // refresh field
            ]);
            let result = parse_modes_from_items(&[item]).unwrap();
            assert_eq!(result.len(), 1);
            assert_eq!(result[0].id, "id_ok");
            assert_eq!(result[0].width, 0);
            assert_eq!(result[0].height, 0);
            assert_eq!(result[0].refresh, 0.0);
        }
    }

    // =========================================================================
    // parse_monitors_from_items tests
    // =========================================================================

    mod parse_monitors_from_items_tests {
        use super::*;

        #[test]
        fn happy_path_single_well_formed_monitor() {
            let item = monitor_struct("HDMI-1", "LG", "27GL850", "SN123", vec![]);
            let result = parse_monitors_from_items(&[item]).unwrap();
            assert_eq!(result.len(), 1);
            assert_eq!(result[0].connector, "HDMI-1");
            assert_eq!(result[0].vendor, "LG");
            assert_eq!(result[0].product, "27GL850");
            assert!(!result[0].active);
        }

        #[test]
        fn happy_path_monitor_active_defaults_to_false() {
            let item = monitor_struct("eDP-1", "BOE", "NV156", "0000", vec![]);
            let result = parse_monitors_from_items(&[item]).unwrap();
            assert!(!result[0].active);
        }

        #[test]
        fn happy_path_monitor_with_empty_modes_array_produces_empty_modes() {
            // The modes field is a placeholder array whose items parse_modes_from_items skips,
            // resulting in an empty modes vec.
            let item = monitor_struct("eDP-1", "BOE", "NV156", "0000", vec![]);
            let result = parse_monitors_from_items(&[item]).unwrap();
            assert!(result[0].modes.is_empty());
        }

        #[test]
        fn happy_path_monitor_with_populated_modes() {
            let modes = vec![
                mode_struct("m1", 1920, 1080, 60.0),
                mode_struct("m2", 1920, 1080, 144.0),
            ];
            let item = monitor_struct("eDP-1", "BOE", "NV156", "0000", modes);
            let result = parse_monitors_from_items(&[item]).unwrap();
            assert_eq!(result[0].modes.len(), 2);
            assert_eq!(result[0].modes[0].id, "m1");
            assert_eq!(result[0].modes[1].id, "m2");
        }

        #[test]
        fn edge_empty_slice_returns_empty_vec() {
            let result = parse_monitors_from_items(&[]).unwrap();
            assert!(result.is_empty());
        }

        #[test]
        fn edge_top_level_struct_with_fewer_than_2_fields_is_skipped() {
            // Struct with only the conn_info field — no modes field (len == 1 < 2)
            let conn_info = MessageItem::Struct(vec![
                MessageItem::Str("HDMI-1".to_string()),
                MessageItem::Str("LG".to_string()),
                MessageItem::Str("27GL850".to_string()),
                MessageItem::Str("SN123".to_string()),
            ]);
            let item = MessageItem::Struct(vec![conn_info]);
            let result = parse_monitors_from_items(&[item]).unwrap();
            assert!(result.is_empty());
        }

        #[test]
        fn edge_conn_info_struct_with_fewer_than_4_fields_is_skipped() {
            // conn_info has only 2 fields (connector + vendor), missing product and serial
            let conn_info = MessageItem::Struct(vec![
                MessageItem::Str("HDMI-1".to_string()),
                MessageItem::Str("LG".to_string()),
            ]);
            // Use a Str as the second field so the outer struct has 2 fields
            // (satisfies len >= 2) but conn_info.len() < 4 triggers the skip.
            let item = MessageItem::Struct(vec![
                conn_info,
                MessageItem::Str("modes_placeholder".to_string()),
            ]);
            let result = parse_monitors_from_items(&[item]).unwrap();
            assert!(result.is_empty());
        }

        #[test]
        fn edge_non_struct_item_is_skipped_no_panic() {
            let item = MessageItem::Int32(99);
            let result = parse_monitors_from_items(&[item]).unwrap();
            assert!(result.is_empty());
        }

        #[test]
        fn edge_modes_field_not_array_defaults_to_empty_modes() {
            // When the second field of the monitor struct is not an Array,
            // the function falls back to Vec::new() for modes.
            let conn_info = MessageItem::Struct(vec![
                MessageItem::Str("HDMI-1".to_string()),
                MessageItem::Str("LG".to_string()),
                MessageItem::Str("27GL850".to_string()),
                MessageItem::Str("SN123".to_string()),
            ]);
            let item = MessageItem::Struct(vec![
                conn_info,
                MessageItem::Str("not_an_array".to_string()),
            ]);
            let result = parse_monitors_from_items(&[item]).unwrap();
            assert_eq!(result.len(), 1);
            assert!(result[0].modes.is_empty());
        }
    }

    // =========================================================================
    // mark_active_monitors_from_items tests
    // =========================================================================

    mod mark_active_monitors_from_items_tests {
        use super::*;

        #[test]
        fn happy_path_known_connector_is_marked_active() {
            let mut monitors = vec![make_monitor_info("HDMI-1", vec![])];
            let lm = logical_monitor_struct(vec!["HDMI-1"]);
            mark_active_monitors_from_items(&mut monitors, &[lm]).unwrap();
            assert!(monitors[0].active);
        }

        #[test]
        fn happy_path_multiple_logical_monitors_mark_multiple_connectors() {
            let mut monitors = vec![
                make_monitor_info("HDMI-1", vec![]),
                make_monitor_info("eDP-1", vec![]),
            ];
            let lm1 = logical_monitor_struct(vec!["HDMI-1"]);
            let lm2 = logical_monitor_struct(vec!["eDP-1"]);
            mark_active_monitors_from_items(&mut monitors, &[lm1, lm2]).unwrap();
            assert!(monitors[0].active);
            assert!(monitors[1].active);
        }

        #[test]
        fn edge_unknown_connector_leaves_monitors_unchanged() {
            let mut monitors = vec![make_monitor_info("HDMI-1", vec![])];
            let lm = logical_monitor_struct(vec!["DP-2"]); // not in monitors list
            mark_active_monitors_from_items(&mut monitors, &[lm]).unwrap();
            assert!(!monitors[0].active);
        }

        #[test]
        fn edge_empty_logical_monitors_array_no_change() {
            let mut monitors = vec![make_monitor_info("HDMI-1", vec![])];
            mark_active_monitors_from_items(&mut monitors, &[]).unwrap();
            assert!(!monitors[0].active);
        }

        #[test]
        fn edge_logical_monitor_struct_with_5_or_fewer_fields_is_skipped() {
            let mut monitors = vec![make_monitor_info("HDMI-1", vec![])];
            // Exactly 5 fields: lm_fields.len() == 5, satisfies the <= 5 guard → skipped
            let lm = MessageItem::Struct(vec![
                MessageItem::Int32(0),
                MessageItem::Int32(0),
                MessageItem::Double(1.0),
                MessageItem::UInt32(0),
                MessageItem::Bool(true),
            ]);
            mark_active_monitors_from_items(&mut monitors, &[lm]).unwrap();
            assert!(!monitors[0].active);
        }

        // Note: a zero-field Struct inside a MessageItem::Array is rejected by libdbus
        // validation ("Struct has no fields"), making it impossible to construct
        // MessageItem::Array(vec![MessageItem::Struct(vec![])]) in a test.
        // The `phys_fields.first() == None` path is therefore unreachable via valid
        // MessageItem::Array values; the behaviour is preserved by the type system.
        // The equivalent observable skip — non-struct item in the physical monitors
        // array — is exercised by `edge_physical_monitor_item_not_struct_is_skipped`.

        #[test]
        fn edge_physical_monitor_item_not_struct_is_skipped() {
            // A non-Struct item in the physical-monitors array is skipped via
            // `let MessageItem::Struct(ref phys_fields) = phys_item else { continue }`.
            let mut monitors = vec![make_monitor_info("HDMI-1", vec![])];
            let phys_non_struct = MessageItem::Str("not_a_struct".to_string());
            let phys_array = make_array(vec![phys_non_struct]);
            let lm = MessageItem::Struct(vec![
                MessageItem::Int32(0),
                MessageItem::Int32(0),
                MessageItem::Double(1.0),
                MessageItem::UInt32(0),
                MessageItem::Bool(true),
                phys_array,
            ]);
            mark_active_monitors_from_items(&mut monitors, &[lm]).unwrap();
            assert!(!monitors[0].active);
        }

        #[test]
        fn edge_physical_monitor_first_field_not_str_is_skipped() {
            // First field of physical-monitor struct is Int32 instead of Str →
            // the `Some(MessageItem::Str(...))` pattern fails → skipped.
            let mut monitors = vec![make_monitor_info("HDMI-1", vec![])];
            let phys_non_str = MessageItem::Struct(vec![MessageItem::Int32(0)]);
            let phys_array = make_array(vec![phys_non_str]);
            let lm = MessageItem::Struct(vec![
                MessageItem::Int32(0),
                MessageItem::Int32(0),
                MessageItem::Double(1.0),
                MessageItem::UInt32(0),
                MessageItem::Bool(true),
                phys_array,
            ]);
            mark_active_monitors_from_items(&mut monitors, &[lm]).unwrap();
            assert!(!monitors[0].active);
        }
    }
}
