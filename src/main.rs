use clap::Parser;
use std::borrow::Cow;
use std::fs;
use std::process::Command;
use zbus::{Connection, Variant, block_on};

const DEFAULT_CENTER_DELAY: u64 = 1000;

#[derive(Parser, toml_spanner::Toml, Debug)]
#[toml(rename_all = "kebab-case", deny_unknown_fields)]
#[command(
    about = "Utility to launch a window (or raise it, if it was minimized), or to show information about the active window, or to perform other operations with windows in KDE Plasma. It interacts with KWin using KWin scripts and it is compatible with X11 and Wayland.",
    version = env!("KWINCTRL_VERSION"),
    arg_required_else_help = true
)]
struct Args {
    /// Show information about the active window
    #[toml(default)]
    #[arg(short = 'i', long = "info-active")]
    info_active: bool,

    /// Filter by window class (exact match)
    #[arg(short = 'f', long = "filter")]
    filter: Option<String>,

    /// Filter by window title (caption)
    #[arg(short = 'a', long = "filter-alternative")]
    filter_alternative: Option<String>,

    /// Filter by window class using regex pattern
    #[arg(short = 'r', long = "filter-regex")]
    filter_regex: Option<String>,

    /// Operate on the currently focused window
    #[toml(default)]
    #[arg(short = 'F', long = "filter-focused")]
    filter_focused: bool,

    /// Also minimize the window if it is already active
    #[toml(default)]
    #[arg(short = 't', long = "toggle")]
    toggle: bool,

    /// Center the window on screen (optional: "always" or "initial")
    #[arg(short = 'c', long = "center", num_args = 0..=1, default_missing_value = "always")]
    center: Option<String>,

    /// Delay in ms before centering after launch
    #[toml(default = DEFAULT_CENTER_DELAY)]
    #[arg(long = "center-delay", default_value_t = DEFAULT_CENTER_DELAY)]
    center_delay: u64,

    /// Scale factor for center-scale
    #[arg(long = "scale-factor")]
    scale_factor: Option<f64>,

    /// Maximum aspect ratio for center-scale
    #[arg(long = "max-aspect")]
    max_aspect: Option<f64>,

    /// Window width (pixels or percentage, e.g. "800" or "80%")
    #[arg(long = "width")]
    width: Option<String>,

    /// Window height (pixels or percentage, e.g. "600" or "80%")
    #[arg(long = "height")]
    height: Option<String>,

    /// Minimum window width (pixels or percentage)
    #[arg(long = "min-width")]
    min_width: Option<String>,

    /// Maximum window width (pixels or percentage)
    #[arg(long = "max-width")]
    max_width: Option<String>,

    /// Minimum window height (pixels or percentage)
    #[arg(long = "min-height")]
    min_height: Option<String>,

    /// Maximum window height (pixels or percentage)
    #[arg(long = "max-height")]
    max_height: Option<String>,

    /// Command to run if no process is found
    #[toml(default)]
    #[arg(trailing_var_arg = true)]
    command: Vec<String>,

    /// Override the process name used when checking if running
    #[arg(short = 'p', long = "process")]
    process: Option<String>,

    /// Regex to match against raw /proc/PID/cmdline (null-separated argv)
    #[arg(long = "process-regex")]
    process_regex: Option<String>,

    /// Only search processes of the current user (requires loginctl)
    #[toml(default)]
    #[arg(short = 'u', long = "current-user")]
    current_user: bool,
}

#[allow(clippy::too_many_arguments)]
fn build_script(
    filter: &str,
    filter_alternative: &str,
    filter_regex: &str,
    toggle: bool,
    center: Option<&str>,
    scale_factor: Option<f64>,
    max_aspect: Option<f64>,
    width: Option<&str>,
    height: Option<&str>,
    min_width: Option<&str>,
    max_width: Option<&str>,
    min_height: Option<&str>,
    max_height: Option<&str>,
    filter_focused: bool,
) -> String {
    let needs_resize = width.is_some()
        || height.is_some()
        || scale_factor.is_some()
        || min_width.is_some()
        || max_width.is_some()
        || min_height.is_some()
        || max_height.is_some();
    let do_center = center.is_some();

    let parse_size_fn = if needs_resize {
        concat!(
            "function parseSize(v, s) {",
            "if (v === null || v === '') return null;",
            "var t = String(v);",
            "if (t.endsWith('%')) return s * (parseFloat(t.slice(0, -1)) / 100);",
            "return parseFloat(t);",
            "}",
        )
    } else {
        ""
    };

    let geom_init = if needs_resize || do_center {
        concat!(
            "var scr = workspace.activeScreen;",
            "var sw = scr.geometry.width, sh = scr.geometry.height;",
            "var w = c.frameGeometry.width, h = c.frameGeometry.height;",
        )
    } else {
        ""
    };

    let scale_block = match (scale_factor, max_aspect) {
        (Some(sf), Some(ma)) => format!(
            concat!(
                "var wsW = sw, wsH = sh;",
                "if ((wsW / wsH) > {ma}) {{",
                "wsH = Math.min(wsW, wsH);",
                "wsW = wsH * {ma};",
                "}}",
                "w = wsW * {sf};",
                "h = wsH * {sf};",
            ),
            ma = ma,
            sf = sf,
        ),
        (Some(sf), None) => format!(
            concat!(
                "var wsW = sw, wsH = sh;",
                "w = wsW * {sf};",
                "h = wsH * {sf};",
            ),
            sf = sf,
        ),
        (None, _) => {
            let mut s = String::new();
            if let Some(w_val) = width {
                s.push_str(&format!("w = parseSize('{w_val}', sw) || w;"));
            }
            if let Some(h_val) = height {
                s.push_str(&format!("h = parseSize('{h_val}', sh) || h;"));
            }
            s
        }
    };

    let constraints = {
        let mut s = String::new();
        if let Some(v) = min_width {
            s.push_str(&format!(
                concat!(
                    "var minW = parseSize('{v}', sw);",
                    "if (minW) w = Math.max(minW, w);",
                ),
                v = v,
            ));
        }
        if let Some(v) = max_width {
            s.push_str(&format!(
                concat!(
                    "var maxW = parseSize('{v}', sw);",
                    "if (maxW) w = Math.min(maxW, w);",
                ),
                v = v,
            ));
        }
        if let Some(v) = min_height {
            s.push_str(&format!(
                concat!(
                    "var minH = parseSize('{v}', sh);",
                    "if (minH) h = Math.max(minH, h);",
                ),
                v = v,
            ));
        }
        if let Some(v) = max_height {
            s.push_str(&format!(
                concat!(
                    "var maxH = parseSize('{v}', sh);",
                    "if (maxH) h = Math.min(maxH, h);",
                ),
                v = v,
            ));
        }
        s
    };

    let position_block = if needs_resize || do_center {
        let pos = if do_center {
            concat!(
                "var x = scr.geometry.x + (sw - w) / 2;",
                "var y = scr.geometry.y + (sh - h) / 2;",
            )
        } else {
            "var x = c.frameGeometry.x, y = c.frameGeometry.y;"
        };
        format!("{pos}c.frameGeometry = {{ x: x, y: y, width: w, height: h }};")
    } else {
        String::new()
    };

    let main_block = if filter_focused {
        concat!(
            "var aw = workspace.activeClient || workspace.activeWindow;",
            "if (aw) setActiveClient(aw);",
        )
        .to_string()
    } else {
        let match_block = if !filter.is_empty() {
            format!(
                concat!(
                    "for (var i = 0; i < cs.length; i++)",
                    "if (cs[i].resourceClass == '{filter}') m.push(cs[i]);",
                ),
                filter = filter,
            )
        } else if !filter_regex.is_empty() {
            format!(
                concat!(
                    "var re = new RegExp('{filter_regex}');",
                    "for (var i = 0; i < cs.length; i++)",
                    "if (re.exec(cs[i].resourceClass)) m.push(cs[i]);",
                ),
                filter_regex = filter_regex,
            )
        } else if !filter_alternative.is_empty() {
            format!(
                concat!(
                    "var re = new RegExp('{filter_alternative}', 'i');",
                    "for (var i = 0; i < cs.length; i++)",
                    "if (re.exec(cs[i].caption)) m.push(cs[i]);",
                ),
                filter_alternative = filter_alternative,
            )
        } else {
            String::new()
        };

        let toggle_branch = if toggle {
            "else c.minimized = !c.minimized;"
        } else {
            ""
        };

        format!(
            concat!(
                "var aw = workspace.activeClient || workspace.activeWindow;",
                "var cs = workspace.clientList ? workspace.clientList() : workspace.windowList();",
                "var m = [];",
                "{match_block}",
                "if (m.length === 1) {{",
                "var c = m[0];",
                "if (aw !== c) setActiveClient(c);",
                "{toggle_branch}",
                "}} else if (m.length > 1) {{",
                "m.sort(function (a, b) {{ return a.stackingOrder - b.stackingOrder; }});",
                "setActiveClient(m[0]);",
                "}}",
            ),
            match_block = match_block,
            toggle_branch = toggle_branch,
        )
    };

    format!(
        concat!(
            "{parse_size_fn}",
            "function setActiveClient(c) {{",
            "c.minimized = false;",
            "if (c.fullScreen) c.fullScreen = false;",
            "if (c.maximizeMode && c.maximizeMode !== 0 && typeof c.setMaximize === 'function')",
            "c.setMaximize(false, false);",
            "{geom_init}",
            "{scale_block}",
            "{constraints}",
            "{position_block}",
            "if (workspace.activeClient !== undefined) workspace.activeClient = c;",
            "else workspace.activeWindow = c;",
            "}}",
            "{main_block}",
        ),
        parse_size_fn = parse_size_fn,
        geom_init = geom_init,
        scale_block = scale_block,
        constraints = constraints,
        position_block = position_block,
        main_block = main_block,
    )
}

fn get_connection() -> Result<Connection, String> {
    block_on(Connection::session()).map_err(|e| e.to_string())
}

fn kwin_support_information(conn: &Connection) -> Result<String, String> {
    block_on(conn.call_method(
        Some("org.kde.KWin"),
        "/KWin",
        Some("org.kde.KWin"),
        "supportInformation",
        &(),
    ))
    .map_err(|e| e.to_string())?
    .body()
    .deserialize::<String>()
    .map_err(|e| e.to_string())
}

fn kwin_load_script(conn: &Connection, path: &str, name: &str) -> Result<i32, String> {
    block_on(conn.call_method(
        Some("org.kde.KWin"),
        "/Scripting",
        Some("org.kde.kwin.Scripting"),
        "loadScript",
        &(path, name),
    ))
    .map_err(|e| e.to_string())?
    .body()
    .deserialize::<i32>()
    .map_err(|e| e.to_string())
}

fn kwin_script_run(conn: &Connection, path: &str, interface: &str) -> Result<(), String> {
    block_on(conn.call_method(Some("org.kde.KWin"), path, Some(interface), "run", &()))
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn kwin_script_stop(conn: &Connection, path: &str, interface: &str) -> Result<(), String> {
    block_on(conn.call_method(Some("org.kde.KWin"), path, Some(interface), "stop", &()))
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn get_kwin_version(conn: &Connection) -> Result<String, String> {
    let support_info = kwin_support_information(conn)?;
    for line in support_info.lines() {
        if line.contains("KWin version:") {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 3 {
                return Ok(parts[2].to_string());
            }
        }
    }
    Err("Could not determine KWin version".to_string())
}

fn parse_version(v: &str) -> Vec<u32> {
    v.split('.').filter_map(|s| s.parse().ok()).collect()
}

fn ver_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let va = parse_version(a);
    let vb = parse_version(b);
    va.cmp(&vb)
}

fn ver_between(min: &str, actual: &str, max: &str) -> bool {
    ver_cmp(min, actual) != std::cmp::Ordering::Greater
        && ver_cmp(actual, max) != std::cmp::Ordering::Greater
}

fn ver_lt(a: &str, b: &str) -> bool {
    ver_cmp(a, b) == std::cmp::Ordering::Less
}

fn format_value(value: &Variant) -> String {
    match value {
        Variant::Str(s) => s.to_string(),
        Variant::Bool(b) => b.to_string(),
        Variant::I32(n) => n.to_string(),
        Variant::F64(n) => n.to_string(),
        Variant::Array(arr) => {
            let items: Vec<String> = arr.iter().map(|v| format_value(v)).collect();
            items.join(", ")
        }
        other => format!("{:?}", other),
    }
}

fn get_active_window_uuid(conn: &Connection) -> Result<String, String> {
    let marker = format!("kwinctrl_{}", rand::random::<u32>() % 100000);
    let js_file = tempfile::NamedTempFile::new().map_err(|e| e.to_string())?;
    let script = format!(
        "var aw = workspace.activeWindow; if (aw) print('{}:' + aw.internalId);",
        marker
    );
    fs::write(js_file.path(), script).map_err(|e| e.to_string())?;

    let js_path = js_file.path().to_str().ok_or("Invalid temp path")?;
    let random_name = format!("ww_info{}", rand::random::<u32>() % 10000);
    let script_id = kwin_load_script(conn, js_path, &random_name)?;
    let script_path = format!("/Scripting/Script{}", script_id);
    let _ = kwin_script_run(conn, &script_path, "org.kde.kwin.Script");
    let _ = kwin_script_stop(conn, &script_path, "org.kde.kwin.Script");

    // Read the script's print() output from journal
    std::thread::sleep(std::time::Duration::from_millis(100));
    let output = std::process::Command::new("journalctl")
        .args([
            "--user",
            "-t",
            "kwin_wayland",
            "--since",
            "5 seconds ago",
            "--no-pager",
            "-o",
            "cat",
            "--grep",
            &marker,
        ])
        .output()
        .map_err(|e| e.to_string())?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    for line in stdout.lines() {
        if let Some(uuid) = line.strip_prefix(&format!("{}:", marker)) {
            return Ok(uuid.trim().to_string());
        }
    }

    Err("Could not get active window UUID from KWin script output".to_string())
}

fn info_active(conn: &Connection) -> Result<(), String> {
    let uuid = get_active_window_uuid(conn)?;

    let reply = block_on(conn.call_method(
        Some("org.kde.KWin"),
        "/KWin",
        Some("org.kde.KWin"),
        "getWindowInfo",
        &uuid.as_str(),
    ))
    .map_err(|e| e.to_string())?;

    let body = reply.body();
    let props: std::collections::HashMap<String, Variant> =
        body.deserialize().map_err(|e| e.to_string())?;

    let mut keys: Vec<&String> = props.keys().collect();
    keys.sort();
    for key in keys {
        println!("{}: {}", key, format_value(&props[key]));
    }

    Ok(())
}

fn get_user_filter() -> Option<String> {
    let status = fs::read_to_string("/proc/self/status").ok()?;
    for line in status.lines() {
        if line.starts_with("Uid:") {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() > 1 {
                return Some(parts[1].to_string());
            }
        }
    }
    None
}

fn get_ancestors() -> Vec<u32> {
    let mut ancestors = Vec::new();
    let mut current_pid = std::process::id();

    while current_pid != 0 {
        ancestors.push(current_pid);
        let stat_path = format!("/proc/{}/stat", current_pid);
        if let Ok(stat) = fs::read_to_string(&stat_path) {
            // Format: pid (comm) state ppid ...
            // Find closing paren then get ppid
            if let Some(paren_end) = stat.rfind(')') {
                let after_comm = &stat[paren_end + 2..];
                let parts: Vec<&str> = after_comm.split_whitespace().collect();
                if parts.len() > 1
                    && let Ok(ppid) = parts[1].parse::<u32>()
                {
                    current_pid = ppid;
                    continue;
                }
            }
        }
        break;
    }

    ancestors
}

fn is_process_running(process: &str, user_filter: Option<&str>) -> bool {
    let ancestors = get_ancestors();
    let Ok(entries) = fs::read_dir("/proc") else {
        return false;
    };

    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };

        // Only process numeric directories (PIDs)
        let Ok(pid) = name.parse::<u32>() else {
            continue;
        };

        // Skip our own process and ancestors
        if ancestors.contains(&pid) {
            continue;
        }

        // Check user filter if specified
        if let Some(uid) = user_filter {
            let status_path = path.join("status");
            if let Ok(status) = fs::read_to_string(&status_path) {
                let mut matches_uid = false;
                for line in status.lines() {
                    if line.starts_with("Uid:") {
                        let parts: Vec<&str> = line.split_whitespace().collect();
                        if parts.len() > 1 && parts[1] == uid {
                            matches_uid = true;
                        }
                        break;
                    }
                }
                if !matches_uid {
                    continue;
                }
            } else {
                continue;
            }
        }

        // Check cmdline for process match
        let cmdline_path = path.join("cmdline");
        if let Ok(cmdline) = fs::read_to_string(&cmdline_path) {
            let cmdline = cmdline.replace('\0', " ");
            if cmdline.contains(process) {
                return true;
            }
        }
    }

    false
}

fn is_process_running_regex(re: &regex::Regex, user_filter: Option<&str>) -> bool {
    let ancestors = get_ancestors();
    let Ok(entries) = fs::read_dir("/proc") else {
        return false;
    };

    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };

        let Ok(pid) = name.parse::<u32>() else {
            continue;
        };

        if ancestors.contains(&pid) {
            continue;
        }

        if let Some(uid) = user_filter {
            let status_path = path.join("status");
            if let Ok(status) = fs::read_to_string(&status_path) {
                let mut matches_uid = false;
                for line in status.lines() {
                    if line.starts_with("Uid:") {
                        let parts: Vec<&str> = line.split_whitespace().collect();
                        if parts.len() > 1 && parts[1] == uid {
                            matches_uid = true;
                        }
                        break;
                    }
                }
                if !matches_uid {
                    continue;
                }
            } else {
                continue;
            }
        }

        let cmdline_path = path.join("cmdline");
        if let Ok(cmdline) = fs::read_to_string(&cmdline_path)
            && re.is_match(&cmdline)
        {
            return true;
        }
    }

    false
}

#[allow(clippy::too_many_arguments)]
fn create_script(
    filter: &str,
    filter_alternative: &str,
    filter_regex: &str,
    toggle: bool,
    center: Option<&str>,
    scale_factor: Option<f64>,
    max_aspect: Option<f64>,
    width: Option<&str>,
    height: Option<&str>,
    min_width: Option<&str>,
    max_width: Option<&str>,
    min_height: Option<&str>,
    max_height: Option<&str>,
    filter_focused: bool,
) -> Result<tempfile::NamedTempFile, String> {
    let content = build_script(
        filter,
        filter_alternative,
        filter_regex,
        toggle,
        center,
        scale_factor,
        max_aspect,
        width,
        height,
        min_width,
        max_width,
        min_height,
        max_height,
        filter_focused,
    );

    let file = tempfile::NamedTempFile::new().map_err(|e| e.to_string())?;
    fs::write(file.path(), content).map_err(|e| e.to_string())?;
    Ok(file)
}

/// `kwinctrl --script FILE [ARGS...]` (as invoked by a
/// `#!/usr/bin/kwinctrl --script` shebang): deserializes Args from the TOML
/// in FILE (the `#!` line is a TOML comment), expands `~` and `$VAR`/`${VAR}`
/// in `command` items, and appends ARGS to `command`.
fn script_args() -> Result<Option<Args>, String> {
    let mut argv = std::env::args().skip(1);
    if argv.next().as_deref() != Some("--script") {
        return Ok(None);
    }
    let path = argv.next().ok_or("--script requires a file path")?;
    let contents = fs::read_to_string(&path).map_err(|e| format!("failed to read {path}: {e}"))?;
    let mut args: Args = toml_spanner::from_str(&contents).map_err(|e| format!("{path}: {e}"))?;
    for w in &mut args.command {
        if let Cow::Owned(s) = shellexpand::full(w).map_err(|e| format!("{path}: {e}"))? {
            *w = s;
        }
    }
    args.command.extend(argv);
    Ok(Some(args))
}

fn main() -> Result<(), String> {
    let args = match script_args()? {
        Some(args) => args,
        None => Args::parse(),
    };
    let conn = get_connection()?;

    if args.info_active {
        return info_active(&conn);
    }

    let filter = args.filter.as_deref().unwrap_or("");
    let filter_alternative = args.filter_alternative.as_deref().unwrap_or("");
    let filter_regex = args.filter_regex.as_deref().unwrap_or("");

    if !args.filter_focused
        && filter.is_empty()
        && filter_alternative.is_empty()
        && filter_regex.is_empty()
    {
        eprintln!(
            "If you want that this program find a window, you need to specify a window filter — either by class (`-f`), by title (`-fa`), by regex (`-fr`), or use `--filter-focused`. More information can be seen if this script is called using the `--help` parameter."
        );
        std::process::exit(1);
    }

    let process = args
        .process
        .as_deref()
        .or(args.command.first().map(|s| s.as_str()))
        .unwrap_or("");

    let user_filter = if args.current_user {
        get_user_filter()
    } else {
        None
    };

    let is_running = if let Some(ref re) = args.process_regex {
        let re = regex::Regex::new(re).map_err(|e| e.to_string())?;
        is_process_running_regex(&re, user_filter.as_deref())
    } else if process.is_empty() {
        false
    } else {
        is_process_running(process, user_filter.as_deref())
    };

    // Helper closure to run a kwin script
    let run_script = |center: Option<&str>, toggle: bool| -> Result<(), String> {
        let script_file = create_script(
            filter,
            filter_alternative,
            filter_regex,
            toggle,
            center,
            args.scale_factor,
            args.max_aspect,
            args.width.as_deref(),
            args.height.as_deref(),
            args.min_width.as_deref(),
            args.max_width.as_deref(),
            args.min_height.as_deref(),
            args.max_height.as_deref(),
            args.filter_focused,
        )?;
        let script_path = script_file.path().to_string_lossy();

        let random_name = format!("ww{}", rand::random::<u32>() % 10000);

        let id = kwin_load_script(&conn, &script_path, &random_name)?;

        let kwin_version = get_kwin_version(&conn)?;

        let (script_api_path, dbus_path) = if ver_between("5.21.90", &kwin_version, "5.27.79") {
            ("org.kde.kwin.Script", format!("/{}", id))
        } else if ver_lt("5.27.80", &kwin_version) {
            ("org.kde.kwin.Script", format!("/Scripting/Script{}", id))
        } else {
            ("org.kde.kwin.Scripting", format!("/{}", id))
        };

        let _ = kwin_script_run(&conn, &dbus_path, script_api_path);
        let _ = kwin_script_stop(&conn, &dbus_path, script_api_path);
        Ok(())
    };

    if is_running || args.filter_focused {
        // For "initial" mode, don't center when raising existing window
        let effective_center = if args.center.as_deref() == Some("initial") {
            None
        } else {
            args.center.as_deref()
        };
        run_script(effective_center, args.toggle)?;
    } else if !args.command.is_empty() {
        Command::new(&args.command[0])
            .args(&args.command[1..])
            .spawn()
            .map_err(|e| e.to_string())?;

        // For centering after spawn, operate on the now-active window
        if args.center.is_some() {
            std::thread::sleep(std::time::Duration::from_millis(args.center_delay));
            let script_file = create_script(
                "",
                "",
                "",
                false,
                Some("always"),
                args.scale_factor,
                args.max_aspect,
                args.width.as_deref(),
                args.height.as_deref(),
                args.min_width.as_deref(),
                args.max_width.as_deref(),
                args.min_height.as_deref(),
                args.max_height.as_deref(),
                true, // filter_focused - operate on active window
            )?;
            let script_path = script_file.path().to_string_lossy();
            let random_name = format!("ww{}", rand::random::<u32>() % 10000);
            let id = kwin_load_script(&conn, &script_path, &random_name)?;
            let kwin_version = get_kwin_version(&conn)?;
            let (script_api_path, dbus_path) = if ver_between("5.21.90", &kwin_version, "5.27.79") {
                ("org.kde.kwin.Script", format!("/{}", id))
            } else if ver_lt("5.27.80", &kwin_version) {
                ("org.kde.kwin.Script", format!("/Scripting/Script{}", id))
            } else {
                ("org.kde.kwin.Scripting", format!("/{}", id))
            };
            let _ = kwin_script_run(&conn, &dbus_path, script_api_path);
            let _ = kwin_script_stop(&conn, &dbus_path, script_api_path);
        }
    }

    Ok(())
}
