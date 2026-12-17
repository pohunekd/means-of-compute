use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../")
}

fn tmp_dir(prefix: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "moc-binary-test-{}-{}-{}",
        prefix,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .subsec_nanos()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn copy_binary_and_config(tmp: &Path) -> (PathBuf, PathBuf) {
    let bin_src = PathBuf::from(env!("CARGO_BIN_EXE_moc-host-state"));
    let bin_dst_dir = tmp.join("bin");
    fs::create_dir_all(&bin_dst_dir).unwrap();
    let bin_dst = bin_dst_dir.join("moc-host-state");
    fs::copy(&bin_src, &bin_dst).unwrap();
    // Flush the copy before anyone executes it: while the data of a freshly
    // written executable is still dirty, a filesystem with compressed writeback
    // answers an exec with `ETXTBSY` (Text file busy).
    fs::File::open(&bin_dst).unwrap().sync_all().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&bin_dst).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&bin_dst, perms).unwrap();
    }

    let config_dst = tmp.join("config");
    fs::create_dir_all(config_dst.join("scenarios")).unwrap();
    let root = workspace_root();
    fs::copy(
        root.join("config/plugin.json"),
        config_dst.join("plugin.json"),
    )
    .unwrap();
    fs::copy(
        root.join("config/probe.json"),
        config_dst.join("probe.json"),
    )
    .unwrap();
    for entry in fs::read_dir(root.join("config/scenarios")).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if name.to_string_lossy().ends_with(".json") {
            fs::copy(entry.path(), config_dst.join("scenarios").join(&name)).unwrap();
        }
    }
    (bin_dst, config_dst)
}

fn minify_json(text: &str) -> String {
    let mut out = String::new();
    let mut in_str = false;
    let mut escape = false;
    for ch in text.chars() {
        if in_str {
            out.push(ch);
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_str = false;
            }
        } else if ch == '"' {
            in_str = true;
            out.push(ch);
        } else if ch.is_whitespace() {
            continue;
        } else {
            out.push(ch);
        }
    }
    out
}

fn run_bin(bin: &Path, args: &[&str]) -> std::process::Output {
    let mut cmd = Command::new(bin);
    cmd.args(args);
    cmd.env("TZ", "UTC");
    cmd.output()
        .unwrap_or_else(|e| panic!("run {bin:?} {args:?}: {e}"))
}

fn assert_percent_or_null(value: &serde_json::Value, what: &str) {
    if value.is_null() {
        return;
    }
    let n = value
        .as_f64()
        .unwrap_or_else(|| panic!("{what} is a number or null, got {value}"));
    assert!((0.0..=100.0).contains(&n), "{what} in 0..=100, got {n}");
}

fn assert_count_or_null(value: &serde_json::Value, what: &str) {
    if value.is_null() {
        return;
    }
    assert!(value.is_u64(), "{what} is a count or null, got {value}");
}

/// Compare one disk fact of two runs. Free space of a live filesystem moves
/// between two samples, so allow one rounding step of drift; a fact that only
/// one run can read stays a difference, and a null against a number fails.
fn assert_percent_near(left: &serde_json::Value, right: &serde_json::Value, what: &str) {
    match (left.as_f64(), right.as_f64()) {
        (Some(left), Some(right)) => assert!(
            (left - right).abs() <= 0.5,
            "{what}: {left} and {right} are not the same disk"
        ),
        (None, None) if left.is_null() && right.is_null() => {}
        _ => panic!("{what}: {left} and {right} disagree"),
    }
}

/// The two scope shapes a heavy run holds: the `run-<suffix>.scope` unit
/// systemd names a scope started without `--unit`, and the
/// `pohunek-heavy-<slot>-<pid>.scope` unit `heavy-run` starts.
fn assert_heavy_run_unit(unit: &str) {
    let name = unit
        .strip_suffix(".scope")
        .unwrap_or_else(|| panic!("heavy run unit ends with .scope: {unit}"));
    if let Some(rest) = name.strip_prefix("pohunek-heavy-") {
        let parts: Vec<&str> = rest.split('-').collect();
        assert!(
            parts.len() >= 2
                && parts
                    .iter()
                    .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit())),
            "heavy run unit: {unit}"
        );
        return;
    }
    let rest = name
        .strip_prefix("run-")
        .unwrap_or_else(|| panic!("heavy run unit starts with run- or pohunek-heavy-: {unit}"));
    assert!(
        !rest.is_empty()
            && rest
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.'),
        "heavy run unit: {unit}"
    );
}

/// The wire contract of the host-load line: one line, this version, these keys
/// and nothing else, every fact in range.
fn assert_host_load_line(line: &str) -> serde_json::Value {
    assert!(line.ends_with('\n'), "line ends with a newline: {line}");
    let text = &line[..line.len() - 1];
    assert!(
        !text.contains('\n'),
        "host-load prints exactly one line: {line}"
    );
    assert!(
        text.starts_with("{\"schemaVersion\":\"host-load-v1\",\"timestamp\":"),
        "schemaVersion and timestamp come first: {text}"
    );
    let value: serde_json::Value = serde_json::from_str(text).expect("host-load line is JSON");
    let obj = value.as_object().expect("host-load line is an object");
    let mut keys: Vec<&str> = obj.keys().map(|k| k.as_str()).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec![
            "disks",
            "heavyRuns",
            "psiSomeAvg300",
            "schemaVersion",
            "sessions",
            "swapUsedPercent",
            "timestamp",
        ]
    );
    assert_eq!(obj["schemaVersion"], "host-load-v1");
    let timestamp = obj["timestamp"].as_str().expect("timestamp is a string");
    assert_eq!(timestamp.len(), 24, "timestamp: {timestamp}");
    assert!(timestamp.ends_with('Z'), "timestamp: {timestamp}");

    assert_percent_or_null(&obj["swapUsedPercent"], "swapUsedPercent");

    let psi = obj["psiSomeAvg300"].as_object().expect("psi object");
    assert_eq!(psi.len(), 3);
    for kind in ["memory", "io", "cpu"] {
        assert_percent_or_null(&psi[kind], &format!("psiSomeAvg300.{kind}"));
    }

    let disks = obj["disks"].as_object().expect("disks object");
    assert_eq!(disks.len(), 2);
    for key in ["pohunekDataFreePercent", "homeFreePercent"] {
        assert_percent_or_null(&disks[key], &format!("disks.{key}"));
    }

    let sessions = obj["sessions"].as_object().expect("sessions object");
    assert_eq!(sessions.len(), 2);
    for key in ["user", "pohunek"] {
        assert_count_or_null(&sessions[key], &format!("sessions.{key}"));
    }

    let runs = obj["heavyRuns"].as_array().expect("heavyRuns array");
    for run in runs {
        let run = run.as_object().expect("heavy run object");
        assert_eq!(run.len(), 2);
        let unit = run["unit"].as_str().expect("heavy run unit is a string");
        assert_heavy_run_unit(unit);
        assert!(
            run["ageSeconds"].is_u64(),
            "heavy run age: {}",
            run["ageSeconds"]
        );
    }
    value
}

#[test]
fn host_state_positional_matches_the_default_command() {
    let tmp = tmp_dir("positional");
    let (bin, _config) = copy_binary_and_config(&tmp);
    let missing_host = tmp.join("absent").join("host.json");
    let plugin_path = tmp.join("config").join("plugin.json");
    fs::write(
        &plugin_path,
        format!("{{\"hostFile\":\"{}\"}}", missing_host.to_string_lossy()),
    )
    .unwrap();

    let default = run_bin(&bin, &["--scenario", "desktop-mains"]);
    assert_eq!(default.status.code(), Some(0));
    assert_eq!(default.stderr.len(), 0);

    for args in [
        ["host-state", "--scenario", "desktop-mains"].as_slice(),
        ["--scenario", "desktop-mains", "host-state"].as_slice(),
        ["--", "host-state", "--scenario", "desktop-mains"].as_slice(),
    ] {
        let out = run_bin(&bin, args);
        assert_eq!(
            out.status.code(),
            Some(0),
            "{args:?} exit 0, stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(out.stderr.len(), 0, "{args:?} stderr empty");
        assert_eq!(out.stdout, default.stdout, "{args:?} output mismatch");
    }

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn host_load_prints_one_contract_line() {
    let bin = PathBuf::from(env!("CARGO_BIN_EXE_moc-host-state"));
    let out = run_bin(&bin, &["host-load"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "host-load exit 0, stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stderr.len(), 0, "host-load writes nothing to stderr");
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_host_load_line(&stdout);
    // The leading `--` is dropped for both commands (Bun argv parity).
    let out = run_bin(&bin, &["--", "host-load"]);
    assert_eq!(out.status.code(), Some(0));
    assert_host_load_line(&String::from_utf8(out.stdout).unwrap());
}

#[test]
fn host_load_reads_the_host_not_the_sandbox() {
    let bin = PathBuf::from(env!("CARGO_BIN_EXE_moc-host-state"));
    let plain = run_bin(&bin, &["host-load"]);
    let plain = assert_host_load_line(&String::from_utf8(plain.stdout).unwrap());

    // A package command runs with the sandbox's own HOME and XDG_RUNTIME_DIR.
    // The facts must come from the host either way: the home disk from the
    // password database, the user manager from /run/user/<uid>.
    let tmp = tmp_dir("sandbox");
    let sandboxed = Command::new(&bin)
        .arg("host-load")
        .env("HOME", tmp.join("home"))
        .env("XDG_RUNTIME_DIR", tmp.join("runtime"))
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
        .output()
        .unwrap();
    assert_eq!(sandboxed.status.code(), Some(0));
    let sandboxed = assert_host_load_line(&String::from_utf8(sandboxed.stdout).unwrap());
    // A sandbox HOME that does not exist cannot answer statfs at all, so the
    // facts have to come from the password database either way.
    for key in ["homeFreePercent", "pohunekDataFreePercent"] {
        assert_percent_near(
            &sandboxed["disks"][key],
            &plain["disks"][key],
            &format!("disks.{key} is the host disk, not the sandbox HOME"),
        );
    }
    if !plain["sessions"]["pohunek"].is_null() {
        assert!(
            !sandboxed["sessions"]["pohunek"].is_null(),
            "the user manager is reachable from the package sandbox"
        );
    }
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn host_load_rejects_host_state_arguments() {
    let bin = PathBuf::from(env!("CARGO_BIN_EXE_moc-host-state"));
    for args in [
        ["host-load", "--scenario", "desktop-mains"].as_slice(),
        ["--scenario", "desktop-mains", "host-load"].as_slice(),
        ["--facts", "f.json", "host-load"].as_slice(),
        ["host-load", "--facts"].as_slice(),
        ["host-load", "host-load"].as_slice(),
        ["host-state", "host-load"].as_slice(),
        ["host-state", "host-state"].as_slice(),
        ["bogus"].as_slice(),
    ] {
        let out = run_bin(&bin, args);
        assert_eq!(out.status.code(), Some(2), "{args:?} exit 2");
        assert_eq!(out.stdout.len(), 0, "{args:?} no stdout");
        assert_eq!(
            String::from_utf8(out.stderr).unwrap(),
            "moc-host-state: unknown argument\n",
            "{args:?} stderr"
        );
    }
}

#[test]
fn binary_runs_in_package_layout() {
    let tmp = tmp_dir("layout");
    let (bin, _config) = copy_binary_and_config(&tmp);
    // Override plugin.json to point at missing host file so the run never
    // depends on the machine's /etc content (facts contain hostAlias).
    let missing_host = tmp.join("absent").join("host.json");
    let plugin_path = tmp.join("config").join("plugin.json");
    fs::write(
        &plugin_path,
        format!("{{\"hostFile\":\"{}\"}}", missing_host.to_string_lossy()),
    )
    .unwrap();

    let root = workspace_root();
    let golden_path = root.join("tests/fixtures/probe/scenarios/desktop-mains.json");
    let golden_text = fs::read_to_string(&golden_path).unwrap();
    let minified = minify_json(&golden_text);
    let expected = minified + "\n";

    // --scenario desktop-mains
    let out = run_bin(&bin, &["--scenario", "desktop-mains"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "scenario exit 0, stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stderr.len(), 0, "stderr empty for success");
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(stdout, expected, "scenario desktop-mains mismatch");

    // --facts <desktop-mains> --scenario login-active (facts win)
    let scenario_path = tmp
        .join("config")
        .join("scenarios")
        .join("desktop-mains.json");
    let out2 = run_bin(
        &bin,
        &[
            "--facts",
            scenario_path.to_str().unwrap(),
            "--scenario",
            "login-active",
        ],
    );
    assert_eq!(
        out2.status.code(),
        Some(0),
        "facts+scenario exit 0, stderr: {}",
        String::from_utf8_lossy(&out2.stderr)
    );
    assert_eq!(out2.stderr.len(), 0);
    let stdout2 = String::from_utf8(out2.stdout).unwrap();
    assert_eq!(stdout2, expected, "facts win mismatch");

    // -- --scenario desktop-mains (leading -- dropped, Bun argv parity)
    let out3 = run_bin(&bin, &["--", "--scenario", "desktop-mains"]);
    assert_eq!(
        out3.status.code(),
        Some(0),
        "leading -- exit 0, stderr: {}",
        String::from_utf8_lossy(&out3.stderr)
    );
    assert_eq!(out3.stderr.len(), 0);
    let stdout3 = String::from_utf8(out3.stdout).unwrap();
    assert_eq!(stdout3, expected, "leading -- scenario mismatch");

    // --scenario x/../desktop-mains (path.join lexical normalization)
    let out4 = run_bin(&bin, &["--scenario", "x/../desktop-mains"]);
    assert_eq!(
        out4.status.code(),
        Some(0),
        "x/../ exit 0, stderr: {}",
        String::from_utf8_lossy(&out4.stderr)
    );
    assert_eq!(out4.stderr.len(), 0);
    let stdout4 = String::from_utf8(out4.stdout).unwrap();
    assert_eq!(stdout4, expected, "x/../desktop-mains mismatch");

    // last-wins and empty-as-absent: --facts "" --scenario login-active --scenario desktop-mains
    let out5 = run_bin(
        &bin,
        &[
            "--facts",
            "",
            "--scenario",
            "login-active",
            "--scenario",
            "desktop-mains",
        ],
    );
    assert_eq!(
        out5.status.code(),
        Some(0),
        "last-wins exit 0, stderr: {}",
        String::from_utf8_lossy(&out5.stderr)
    );
    assert_eq!(out5.stderr.len(), 0);
    let stdout5 = String::from_utf8(out5.stdout).unwrap();
    assert_eq!(stdout5, expected, "last-wins mismatch");

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn binary_exit_codes() {
    let tmp = tmp_dir("exit");
    let (bin, _config) = copy_binary_and_config(&tmp);

    // For exit code cases, also point plugin.json at missing host file
    let missing_host = tmp.join("absent").join("host.json");
    let plugin_path = tmp.join("config").join("plugin.json");
    fs::write(
        &plugin_path,
        format!("{{\"hostFile\":\"{}\"}}", missing_host.to_string_lossy()),
    )
    .unwrap();

    // --bogus
    let out = run_bin(&bin, &["--bogus"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(out.stdout.len(), 0);
    assert_eq!(
        String::from_utf8(out.stderr).unwrap(),
        "moc-host-state: unknown argument\n"
    );

    // trailing --facts without value
    let out = run_bin(&bin, &["--facts"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(out.stdout.len(), 0);
    assert_eq!(
        String::from_utf8(out.stderr).unwrap(),
        "moc-host-state: unknown argument\n"
    );

    // --scenario alone
    let out = run_bin(&bin, &["--scenario"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(out.stdout.len(), 0);
    assert_eq!(
        String::from_utf8(out.stderr).unwrap(),
        "moc-host-state: unknown argument\n"
    );

    // missing host file (no hostAlias fact, plugin.json points at absent)
    let empty_facts = tmp.join("empty.json");
    fs::write(&empty_facts, "{}").unwrap();
    let out = run_bin(&bin, &["--facts", empty_facts.to_str().unwrap()]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "missing host should exit 1, stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stdout.len(), 0);
    assert!(
        !out.stderr.is_empty(),
        "stderr should contain error for missing host"
    );

    // invalid facts file
    let bad_facts = tmp.join("bad.json");
    fs::write(&bad_facts, "{ not json").unwrap();
    let out = run_bin(&bin, &["--facts", bad_facts.to_str().unwrap()]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "invalid facts should exit 1, stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stdout.len(), 0);
    assert!(!out.stderr.is_empty());

    // --facts --scenario (flag takes next argument whatever it is)
    let out = run_bin(&bin, &["--facts", "--scenario"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(out.stdout.len(), 0);
    assert_eq!(
        String::from_utf8(out.stderr).unwrap(),
        "--scenario: ENOENT\n"
    );

    let _ = fs::remove_dir_all(&tmp);
}
