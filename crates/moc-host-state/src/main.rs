use moc_host_state::config::{load_host_file, load_plugin_config};
use moc_host_state::load::{LoadEnv, collect};
use moc_host_state::output::{host_load_json_line, to_json_line};
use moc_host_state::platform::Platform;
use moc_host_state::probe::{ProbeEnv, ProbeOptions};
use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn unknown_argument() -> ! {
    let _ = std::io::stderr().write_all(b"moc-host-state: unknown argument\n");
    std::process::exit(2);
}

fn write_line(line: &str) -> ! {
    let mut stdout = std::io::stdout();
    if let Err(e) = stdout
        .write_all(line.as_bytes())
        .and_then(|_| stdout.flush())
    {
        let _ = std::io::stderr().write_all(format!("{e}\n").as_bytes());
        std::process::exit(1);
    }
    std::process::exit(0);
}

/// `host-load` reports live facts only, so it reads no configuration. The
/// running binary still names the data filesystem to measure, best-effort.
fn run_host_load() {
    let exe = std::env::current_exe()
        .ok()
        .and_then(|exe| std::fs::canonicalize(exe).ok());
    let env = LoadEnv {
        platform: Platform::current(),
        loginctl: "loginctl".to_string(),
        systemctl: "systemctl".to_string(),
        user_runtime_dir: moc_host_state::load::user_runtime_dir(),
        monotonic_secs: moc_host_state::load::monotonic_secs,
        now_ms,
        owner_home: moc_host_state::load::owner_home,
    };
    write_line(&host_load_json_line(&collect(&env, exe.as_deref())));
}

fn main() {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|os| os.to_string_lossy().into_owned())
        .collect();
    let args = if args.first().is_some_and(|a| a == "--") {
        args[1..].to_vec()
    } else {
        args
    };

    let mut command: Option<String> = None;
    let mut facts_path: Option<String> = None;
    let mut scenario: Option<String> = None;

    let mut idx = 0usize;
    while idx < args.len() {
        let arg = &args[idx];
        if arg == "--facts" {
            if idx + 1 < args.len() {
                facts_path = Some(args[idx + 1].clone());
                idx += 2;
                continue;
            } else {
                unknown_argument();
            }
        } else if arg == "--scenario" {
            if idx + 1 < args.len() {
                scenario = Some(args[idx + 1].clone());
                idx += 2;
                continue;
            } else {
                unknown_argument();
            }
        } else if arg == "host-state" || arg == "host-load" {
            if command.is_some() {
                unknown_argument();
            }
            command = Some(arg.clone());
            idx += 1;
            continue;
        } else {
            unknown_argument();
        }
    }

    if command.as_deref() == Some("host-load") {
        // The scenario flags belong to host-state; a caller that passes them
        // with host-load is told so instead of being ignored.
        if facts_path.is_some() || scenario.is_some() {
            unknown_argument();
        }
        run_host_load();
    }

    let config_dir = match std::env::current_exe() {
        Ok(exe) => {
            let exe = match std::fs::canonicalize(&exe) {
                Ok(c) => c,
                Err(e) => {
                    let msg = format!("{e}\n");
                    let _ = std::io::stderr().write_all(msg.as_bytes());
                    std::process::exit(1);
                }
            };
            let parent = exe
                .parent()
                .and_then(|p| p.parent())
                .map(|p| p.to_path_buf());
            match parent {
                Some(base) => base.join("config"),
                None => PathBuf::from("/").join("config"),
            }
        }
        Err(e) => {
            let msg = format!("{}\n", e);
            let _ = std::io::stderr().write_all(msg.as_bytes());
            std::process::exit(1);
        }
    };

    let plugin_config_path = config_dir.join("plugin.json");
    let plugin_config_str = plugin_config_path.to_string_lossy().to_string();

    let resolve_host = || {
        let plugin_cfg = load_plugin_config(&plugin_config_str)?;
        load_host_file(&plugin_cfg.hostFile)
    };

    let opts = ProbeOptions {
        config_dir: config_dir.clone(),
        facts_path: facts_path.map(PathBuf::from),
        scenario,
    };

    let env = ProbeEnv {
        platform: Platform::current(),
        loginctl: "loginctl".to_string(),
        nvidia_smi: "nvidia-smi".to_string(),
        local_minutes: moc_host_state::time::local_minutes,
        now_ms,
    };

    match moc_host_state::probe::run_probe(&opts, &env, &resolve_host) {
        Ok(output) => {
            write_line(&to_json_line(&output));
        }
        Err(msg) => {
            let mut stderr = std::io::stderr();
            let _ = stderr.write_all(msg.as_bytes());
            let _ = stderr.write_all(b"\n");
            std::process::exit(1);
        }
    }
}
