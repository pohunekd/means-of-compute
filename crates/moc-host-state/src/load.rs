//! Host load facts for the `host-load` command.
//!
//! The line is a versioned shape of its own (`host-load-v1`), a sibling of the
//! `host-state` line: a watcher polls it on a schedule, so every reader is
//! best-effort and a fact the host does not expose is `null` (or an empty
//! list), never an error. Reasons a fact is unavailable:
//!
//! - the file or program does not exist on this platform (`/proc/pressure`,
//!   `loginctl` and `systemctl` are Linux);
//! - the host has no swap, so a used percentage is undefined;
//! - the caller has no reachable user systemd manager, which a package command
//!   only has when the host's own `XDG_RUNTIME_DIR` is passed to the child;
//! - neither the Pohunek data directory nor the package store the command runs
//!   from is on a filesystem `statfs` can read.

use crate::js::{JS_WS_CLASS, js_number, js_round, js_trim};
use crate::output::{DiskFreePercent, HeavyRun, HostLoad, PsiSomeAvg300, SessionCounts};
use crate::platform::Platform;
use crate::proc::{StderrMode, run_with_env};
use crate::time::format_timestamp;
use regex::Regex;
use std::path::Path;

pub const SCHEMA_VERSION: &str = "host-load-v1";

/// Locations, programs and clocks the collector reads. Tests drive the
/// collector through this struct instead of the live host.
pub struct LoadEnv {
    pub platform: Platform,
    pub loginctl: String,
    pub systemctl: String,
    /// The host's own `XDG_RUNTIME_DIR`, or `None` when there is none. Both
    /// user-manager facts stay unavailable without it.
    pub user_runtime_dir: Option<String>,
    /// The clock systemd stamps unit timestamps with.
    pub monotonic_secs: fn() -> Option<f64>,
    pub now_ms: fn() -> i64,
    pub owner_home: fn() -> Option<String>,
}

pub fn collect(env: &LoadEnv, exe: Option<&Path>) -> HostLoad {
    let linux = env.platform == Platform::Linux;
    HostLoad {
        schemaVersion: SCHEMA_VERSION.to_string(),
        timestamp: format_timestamp((env.now_ms)()),
        swapUsedPercent: if linux {
            linux_swap_used_percent()
        } else {
            None
        },
        psiSomeAvg300: if linux {
            PsiSomeAvg300 {
                memory: pressure_some_avg300("memory"),
                io: pressure_some_avg300("io"),
                cpu: pressure_some_avg300("cpu"),
            }
        } else {
            PsiSomeAvg300 {
                memory: None,
                io: None,
                cpu: None,
            }
        },
        disks: DiskFreePercent {
            pohunekDataFreePercent: pohunek_data_free_percent(env, exe),
            homeFreePercent: (env.owner_home)().and_then(|home| filesystem_free_percent(&home)),
        },
        sessions: SessionCounts {
            user: count_user_sessions_of(env),
            pohunek: count_pohunek_sessions_of(env),
        },
        heavyRuns: running_heavy_runs(env),
    }
}

fn round2(value: f64) -> Option<f64> {
    if !value.is_finite() {
        return None;
    }
    Some(js_round(value * 100.0) / 100.0)
}

fn linux_swap_used_percent() -> Option<f64> {
    let text = crate::linux::read_file_if_exists("/proc/meminfo")
        .ok()
        .flatten()?;
    swap_used_percent(&text)
}

/// Used swap as a percentage of total swap. `None` when the host has no swap,
/// where the percentage is undefined.
pub fn swap_used_percent(meminfo: &str) -> Option<f64> {
    let total = meminfo_kb(meminfo, "SwapTotal")?;
    let free = meminfo_kb(meminfo, "SwapFree")?;
    if total <= 0.0 {
        return None;
    }
    round2((total - free).max(0.0) / total * 100.0)
}

fn meminfo_kb(meminfo: &str, key: &str) -> Option<f64> {
    let re = Regex::new(&format!(r"(?m)^{}:[{}]+([0-9]+)", key, JS_WS_CLASS)).unwrap();
    let value = js_number(re.captures(meminfo)?.get(1)?.as_str());
    if value.is_finite() { Some(value) } else { None }
}

fn pressure_some_avg300(kind: &str) -> Option<f64> {
    let path = format!("/proc/pressure/{kind}");
    let text = crate::linux::read_file_if_exists(&path).ok().flatten()?;
    parse_pressure_some_avg300(&text)
}

/// The `some avg300` field of a `/proc/pressure/*` file. The system-wide files
/// hold one `some` line and, for memory and io, one `full` line.
pub fn parse_pressure_some_avg300(text: &str) -> Option<f64> {
    let re = Regex::new(&format!(
        r"^some[{}]+avg10=[0-9.]+[{}]+avg60=[0-9.]+[{}]+avg300=([0-9.]+)",
        JS_WS_CLASS, JS_WS_CLASS, JS_WS_CLASS
    ))
    .unwrap();
    for line in text.split('\n') {
        if let Some(cap) = re.captures(line) {
            let value = js_number(&cap[1]);
            if value.is_finite() {
                return Some(value);
            }
        }
    }
    None
}

/// Free percent of the filesystem that holds `path`. `f_bavail` counts the
/// blocks an unprivileged writer can use, which is what a watcher cares about.
#[cfg(unix)]
pub fn filesystem_free_percent(path: &str) -> Option<f64> {
    let c_path = std::ffi::CString::new(path).ok()?;
    let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statfs(c_path.as_ptr(), &mut stat) } != 0 {
        return None;
    }
    let blocks = stat.f_blocks as f64;
    if blocks <= 0.0 {
        return None;
    }
    round2(stat.f_bavail as f64 / blocks * 100.0)
}

#[cfg(not(unix))]
pub fn filesystem_free_percent(_path: &str) -> Option<f64> {
    None
}

/// The Pohunek data directory of the host user under the default XDG layout,
/// which is where the daemon keeps its data unless the host moves it with
/// `XDG_DATA_HOME`. The environment cannot answer this: a package command runs
/// with the sandbox's own `XDG_DATA_HOME`.
pub fn pohunek_data_dir(home: &str) -> String {
    format!("{}/.local/share/pohunek", home.trim_end_matches('/'))
}

/// Free percent of the filesystem that holds the Pohunek data. A host that
/// moved its data directory elsewhere has no such directory under the user's
/// home, so the running package answers instead: the package store is the
/// other Pohunek-owned location the command can name, and it is on a real disk
/// either way.
fn pohunek_data_free_percent(env: &LoadEnv, exe: Option<&Path>) -> Option<f64> {
    if let Some(home) = (env.owner_home)() {
        let dir = pohunek_data_dir(&home);
        if Path::new(&dir).is_dir() {
            return filesystem_free_percent(&dir);
        }
    }
    exe.and_then(|path| path.to_str())
        .and_then(filesystem_free_percent)
}

/// The host user's home directory, from the password database. The environment
/// cannot answer this: a package command runs with the sandbox's own `HOME`.
#[cfg(unix)]
pub fn owner_home() -> Option<String> {
    let mut buf = vec![0 as libc::c_char; 4096];
    let mut pwd: libc::passwd = unsafe { std::mem::zeroed() };
    let mut result: *mut libc::passwd = std::ptr::null_mut();
    let rc = unsafe {
        libc::getpwuid_r(
            libc::getuid(),
            &mut pwd,
            buf.as_mut_ptr(),
            buf.len(),
            &mut result,
        )
    };
    if rc != 0 || result.is_null() || pwd.pw_dir.is_null() {
        return None;
    }
    let home = unsafe { std::ffi::CStr::from_ptr(pwd.pw_dir) }
        .to_string_lossy()
        .into_owned();
    if home.is_empty() { None } else { Some(home) }
}

#[cfg(not(unix))]
pub fn owner_home() -> Option<String> {
    None
}

/// The host's own `XDG_RUNTIME_DIR`, where the user systemd manager listens.
/// The environment cannot answer this either: a package command runs with the
/// sandbox's private `XDG_RUNTIME_DIR`, and a `systemctl --user` child that
/// keeps it cannot reach the manager at all.
#[cfg(unix)]
pub fn user_runtime_dir() -> Option<String> {
    let path = format!("/run/user/{}", unsafe { libc::getuid() });
    if std::fs::metadata(&path)
        .map(|meta| meta.is_dir())
        .unwrap_or(false)
    {
        Some(path)
    } else {
        None
    }
}

#[cfg(not(unix))]
pub fn user_runtime_dir() -> Option<String> {
    None
}

fn run_user_manager(env: &LoadEnv, args: &[&str]) -> Option<String> {
    let runtime_dir = env.user_runtime_dir.as_deref()?;
    let mut full: Vec<String> = Vec::with_capacity(args.len() + 1);
    full.push("--user".to_string());
    full.extend(args.iter().map(|arg| (*arg).to_string()));
    match run_with_env(
        &env.systemctl,
        &full,
        StderrMode::Null,
        &[("XDG_RUNTIME_DIR", runtime_dir)],
    ) {
        Ok((Some(0), stdout)) => Some(stdout),
        _ => None,
    }
}

fn count_user_sessions_of(env: &LoadEnv) -> Option<u64> {
    let args: Vec<String> = vec!["list-sessions".to_string(), "--no-legend".to_string()];
    match crate::proc::run(&env.loginctl, &args, StderrMode::Null) {
        Ok((Some(0), stdout)) => Some(count_user_sessions(&stdout)),
        _ => None,
    }
}

/// Rows of `loginctl list-sessions --no-legend`: an id, then a uid, then the
/// user. A row whose first field is not a numeric id is not a session (a header
/// line from a `loginctl` that ignored `--no-legend`).
pub fn count_user_sessions(text: &str) -> u64 {
    text.split('\n')
        .filter(|line| {
            let mut fields = js_trim(line).split_whitespace();
            let (Some(first), Some(_second)) = (fields.next(), fields.next()) else {
                return false;
            };
            !first.is_empty() && first.chars().all(|c| c.is_ascii_digit())
        })
        .count() as u64
}

fn count_pohunek_sessions_of(env: &LoadEnv) -> Option<u64> {
    let stdout = run_user_manager(
        env,
        &[
            "list-units",
            "--type=service",
            "--state=running",
            "--no-legend",
            "--plain",
            "pohunek-*-worker-*.service",
        ],
    )?;
    Some(count_running_units(&stdout))
}

pub fn count_running_units(stdout: &str) -> u64 {
    stdout
        .split('\n')
        .filter(|l| !js_trim(l).is_empty())
        .count() as u64
}

fn running_heavy_runs(env: &LoadEnv) -> Vec<HeavyRun> {
    // agent-managers `heavy-run` starts `pohunek-heavy-<slot>-<pid>.scope`; a
    // plain `systemd-run --user --scope` without `--unit` lets systemd name the
    // scope `run-<suffix>.scope`, which is how the shell wrapper starts work.
    let Some(stdout) = run_user_manager(
        env,
        &[
            "show",
            "-p",
            "Id",
            "-p",
            "ActiveState",
            "-p",
            "ActiveEnterTimestampMonotonic",
            "pohunek-heavy-*.scope",
            "run-*.scope",
        ],
    ) else {
        return Vec::new();
    };
    let now_monotonic = (env.monotonic_secs)().unwrap_or(0.0);
    heavy_runs(&parse_show_units(&stdout), now_monotonic)
}

/// One property block of `systemctl show`.
#[derive(Debug, Clone, PartialEq)]
pub struct UnitProps {
    pub id: String,
    pub active_state: String,
    pub active_enter_monotonic_us: Option<f64>,
}

pub fn parse_show_units(text: &str) -> Vec<UnitProps> {
    let mut units: Vec<UnitProps> = Vec::new();
    let mut id: Option<String> = None;
    let mut active_state = String::new();
    let mut monotonic_us: Option<f64> = None;
    for line in text.split('\n') {
        if js_trim(line).is_empty() {
            flush_unit(&mut id, &mut active_state, &mut monotonic_us, &mut units);
            continue;
        }
        match line.split_once('=') {
            Some(("Id", value)) => id = Some(value.to_string()),
            Some(("ActiveState", value)) => active_state = value.to_string(),
            Some(("ActiveEnterTimestampMonotonic", value)) => {
                let value = js_number(value);
                monotonic_us = if value.is_finite() && value > 0.0 {
                    Some(value)
                } else {
                    None
                };
            }
            _ => {}
        }
    }
    flush_unit(&mut id, &mut active_state, &mut monotonic_us, &mut units);
    units
}

fn flush_unit(
    id: &mut Option<String>,
    active_state: &mut String,
    monotonic_us: &mut Option<f64>,
    units: &mut Vec<UnitProps>,
) {
    let state = std::mem::take(active_state);
    let stamp = monotonic_us.take();
    if let Some(id) = id.take() {
        units.push(UnitProps {
            id,
            active_state: state,
            active_enter_monotonic_us: stamp,
        });
    }
}

/// The active heavy-run scopes, one per heavy test scope agent-managers
/// `heavy-run` starts.
pub fn heavy_runs(units: &[UnitProps], now_monotonic_secs: f64) -> Vec<HeavyRun> {
    let mut runs = Vec::new();
    for unit in units {
        // A running scope is `active`; systemd reports the sub state `running`
        // only in `list-units`.
        if unit.active_state != "active" || !is_heavy_run_unit(&unit.id) {
            continue;
        }
        let Some(monotonic_us) = unit.active_enter_monotonic_us else {
            continue;
        };
        runs.push(HeavyRun {
            unit: unit.id.clone(),
            ageSeconds: age_seconds(now_monotonic_secs, monotonic_us),
        });
    }
    runs
}

/// Whether a unit is one of the scopes a heavy run holds: the
/// `pohunek-heavy-<slot>-<pid>.scope` unit `heavy-run` starts, or the
/// `run-<suffix>.scope` systemd names a scope started without `--unit`.
pub fn is_heavy_run_unit(id: &str) -> bool {
    let Some(name) = id.strip_suffix(".scope") else {
        return false;
    };
    if let Some(rest) = name.strip_prefix("pohunek-heavy-") {
        return rest.contains('-')
            && rest
                .split('-')
                .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()));
    }
    let Some(rest) = name.strip_prefix("run-") else {
        return false;
    };
    !rest.is_empty()
        && rest
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
}

/// Age of a scope from the monotonic timestamp systemd recorded when the unit
/// entered `active` and the current monotonic clock. Clamped to zero when they
/// disagree, so a stale stamp never reports a negative age.
pub fn age_seconds(now_monotonic_secs: f64, active_enter_monotonic_us: f64) -> u64 {
    let age = now_monotonic_secs - active_enter_monotonic_us / 1_000_000.0;
    if !age.is_finite() || age < 0.0 {
        0
    } else {
        age.floor() as u64
    }
}

/// `CLOCK_MONOTONIC`, the clock systemd stamps `ActiveEnterTimestampMonotonic`
/// with. `/proc/uptime` is a different clock: it diverges from the monotonic
/// clock by the time the host spent suspended.
#[cfg(unix)]
pub fn monotonic_secs() -> Option<f64> {
    let mut ts: libc::timespec = unsafe { std::mem::zeroed() };
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) } != 0 {
        return None;
    }
    Some(ts.tv_sec as f64 + ts.tv_nsec as f64 / 1_000_000_000.0)
}

#[cfg(not(unix))]
pub fn monotonic_secs() -> Option<f64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const MEMINFO: &str = "MemTotal:       32538340 kB\n\
                           SwapTotal:       8191996 kB\n\
                           SwapFree:        3431264 kB\n";

    #[test]
    fn swap_used_percent_is_used_of_total() {
        // (8191996 - 3431264) / 8191996 * 100 = 58.11...
        assert_eq!(swap_used_percent(MEMINFO), Some(58.11));
    }

    #[test]
    fn swap_without_swap_is_unavailable() {
        let meminfo = "MemTotal:       32538340 kB\nSwapTotal:       0 kB\nSwapFree:       0 kB\n";
        assert_eq!(swap_used_percent(meminfo), None);
    }

    #[test]
    fn swap_without_keys_is_unavailable() {
        assert_eq!(swap_used_percent("MemTotal:       32538340 kB\n"), None);
    }

    #[test]
    fn swap_used_percent_never_goes_negative() {
        let meminfo = "SwapTotal: 1000 kB\nSwapFree: 2000 kB\n";
        assert_eq!(swap_used_percent(meminfo), Some(0.0));
    }

    #[test]
    fn pressure_uses_the_some_avg300_field() {
        let text = "some avg10=0.00 avg60=0.00 avg300=89.18 total=2535617997\n\
                    full avg10=0.00 avg60=0.00 avg300=80.08 total=2000000000\n";
        assert_eq!(parse_pressure_some_avg300(text), Some(89.18));
    }

    #[test]
    fn pressure_without_avg300_is_unavailable() {
        assert_eq!(
            parse_pressure_some_avg300("some avg10=0.00 avg60=0.00 total=1\n"),
            None
        );
        assert_eq!(parse_pressure_some_avg300(""), None);
    }

    #[test]
    fn pressure_full_line_alone_is_unavailable() {
        assert_eq!(
            parse_pressure_some_avg300("full avg10=0.00 avg60=0.00 avg300=1.00 total=1\n"),
            None
        );
    }

    #[test]
    fn filesystem_free_percent_is_a_percentage() {
        let percent = filesystem_free_percent("/").expect("root filesystem");
        assert!((0.0..=100.0).contains(&percent), "{percent}");
    }

    #[test]
    fn filesystem_free_percent_of_a_missing_path_is_unavailable() {
        assert_eq!(
            filesystem_free_percent("/nonexistent/pohunek/host-load"),
            None
        );
    }

    fn no_home() -> Option<String> {
        None
    }

    fn temp_home() -> Option<String> {
        Some(
            std::env::temp_dir()
                .join("moc-host-load-home")
                .to_string_lossy()
                .into_owned(),
        )
    }

    fn test_env(home: fn() -> Option<String>) -> LoadEnv {
        LoadEnv {
            platform: Platform::Linux,
            loginctl: "loginctl".to_string(),
            systemctl: "systemctl".to_string(),
            user_runtime_dir: None,
            monotonic_secs: || None,
            now_ms: || 0,
            owner_home: home,
        }
    }

    #[test]
    fn pohunek_data_dir_is_the_default_xdg_data_directory() {
        assert_eq!(pohunek_data_dir("/home/u"), "/home/u/.local/share/pohunek");
        assert_eq!(pohunek_data_dir("/home/u/"), "/home/u/.local/share/pohunek");
        assert_eq!(pohunek_data_dir("/"), "/.local/share/pohunek");
    }

    #[test]
    fn the_data_disk_is_the_data_directory_when_the_user_has_one() {
        let home = std::env::temp_dir().join("moc-host-load-home");
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join(".local/share/pohunek")).unwrap();
        // The data directory answers even when the command runs outside a
        // package store.
        assert!(pohunek_data_free_percent(&test_env(temp_home), None).is_some());
        let _ = std::fs::remove_dir_all(&home);
        // Without the directory the fact falls back to the running package.
        assert_eq!(pohunek_data_free_percent(&test_env(temp_home), None), None);
        assert!(pohunek_data_free_percent(&test_env(temp_home), Some(Path::new("/"))).is_some());
    }

    #[test]
    fn the_data_disk_is_unavailable_without_a_home_or_a_package() {
        assert_eq!(pohunek_data_free_percent(&test_env(no_home), None), None);
    }

    #[test]
    fn user_sessions_count_data_rows_only() {
        let text = " 1 1000 user-a -     2697    manager -    no -\n\
                     2 1000 user-a seat0 3612    user    tty1 no -\n";
        assert_eq!(count_user_sessions(text), 2);
        assert_eq!(count_user_sessions("SESSION UID USER SEAT TTY\n"), 0);
        assert_eq!(count_user_sessions(""), 0);
    }

    #[test]
    fn running_units_count_skips_blank_lines() {
        assert_eq!(
            count_running_units("pohunek-a-worker-1-1.service loaded active running\n\n"),
            1
        );
        assert_eq!(count_running_units("\n"), 0);
    }

    #[test]
    fn show_output_is_read_per_property_block() {
        let text = "Id=run-r1.scope\nActiveState=active\nActiveEnterTimestampMonotonic=371083782123\n\
                    \nId=run-r2.scope\nActiveState=failed\nActiveEnterTimestampMonotonic=0\n";
        let units = parse_show_units(text);
        assert_eq!(units.len(), 2);
        assert_eq!(units[0].id, "run-r1.scope");
        assert_eq!(units[0].active_state, "active");
        assert_eq!(units[0].active_enter_monotonic_us, Some(371083782123.0));
        assert_eq!(units[1].id, "run-r2.scope");
        assert_eq!(units[1].active_enter_monotonic_us, None);
    }

    #[test]
    fn heavy_runs_reports_active_scopes_with_their_age() {
        let units = parse_show_units(
            "Id=run-r1.scope\nActiveState=active\nActiveEnterTimestampMonotonic=100000000\n\
             \nId=run-r2.scope\nActiveState=failed\nActiveEnterTimestampMonotonic=100000000\n\
             \nId=other.scope\nActiveState=active\nActiveEnterTimestampMonotonic=100000000\n",
        );
        let runs = heavy_runs(&units, 120.5);
        assert_eq!(
            runs,
            vec![HeavyRun {
                unit: "run-r1.scope".to_string(),
                ageSeconds: 20,
            }]
        );
    }

    #[test]
    fn heavy_runs_read_the_scopes_heavy_run_starts() {
        let units = parse_show_units(
            "Id=pohunek-heavy-1-4242.scope\nActiveState=active\nActiveEnterTimestampMonotonic=100000000\n\
             \nId=pohunek-heavy-2-4243.scope\nActiveState=failed\nActiveEnterTimestampMonotonic=100000000\n\
             \nId=pohunek-heavy-1.scope\nActiveState=active\nActiveEnterTimestampMonotonic=100000000\n",
        );
        let runs = heavy_runs(&units, 120.5);
        assert_eq!(
            runs,
            vec![HeavyRun {
                unit: "pohunek-heavy-1-4242.scope".to_string(),
                ageSeconds: 20,
            }]
        );
    }

    #[test]
    fn heavy_run_units_are_the_scopes_heavy_run_starts() {
        assert!(is_heavy_run_unit("pohunek-heavy-1-4242.scope"));
        assert!(is_heavy_run_unit("pohunek-heavy-12-4242.scope"));
        assert!(!is_heavy_run_unit("pohunek-heavy-1.scope"));
        assert!(!is_heavy_run_unit("pohunek-heavy-1-abc.scope"));
        assert!(!is_heavy_run_unit("pohunek-heavy-.scope"));
        assert!(!is_heavy_run_unit("pohunek-heavy-1-4242.service"));
        assert!(is_heavy_run_unit("run-r1a2b3c.scope"));
        assert!(is_heavy_run_unit("run-heavy_test-1.scope"));
        assert!(!is_heavy_run_unit("run-r1a2b3c.service"));
        assert!(!is_heavy_run_unit("run-.scope"));
        assert!(!is_heavy_run_unit("other.scope"));
    }

    #[test]
    fn unit_age_never_goes_negative() {
        assert_eq!(age_seconds(10.0, 20_000_000.0), 0);
        assert_eq!(age_seconds(10.0, f64::NAN), 0);
        assert_eq!(age_seconds(10.9, 1_000_000.0), 9);
    }
}
