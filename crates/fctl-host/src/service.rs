//! Running the host as a service: launchd on macOS, systemd (user) on Linux;
//! and, on Linux, finding a host that runs outside it ([`outside`]).

use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};

pub const LABEL: &str = "sh.fctl.host";

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// The file launchd writes the host's output to, on macOS.
fn log_path() -> PathBuf {
    home().join("Library/Logs/fctl/host.log")
}

/// How `journalctl` picks out the host's log on Linux, where systemd sends
/// the unit's output to the journal. `--user-unit` rather than `--user -u`:
/// journald keeps a journal for each user only on persistent storage, and
/// otherwise the system journal has the log, for those who may read it.
const USER_UNIT: &str = "--user-unit=fctl-host.service";

/// Where the host's log is, as people find it: the file on macOS, the
/// command that shows it on Linux.
pub fn log_location() -> String {
    if cfg!(target_os = "macos") {
        log_path().display().to_string()
    } else {
        format!("journalctl {USER_UNIT}")
    }
}

/// The last `lines` lines of the host's log, or `None` when there is none
/// that this user can read.
pub fn log_tail(lines: usize) -> Result<Option<Vec<String>>> {
    if !cfg!(target_os = "macos") {
        // The unit of your own that runs the host, where the host service
        // doesn't.
        let unit = (!status().1)
            .then(outside)
            .flatten()
            .and_then(|o| o.journal());
        return journal_tail("journalctl", unit.as_deref().unwrap_or(USER_UNIT), lines);
    }
    let path = log_path();
    match std::fs::read_to_string(&path) {
        Ok(text) => Ok(Some(last(&text, lines))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// Why a host has no log, when [`log_tail`] finds none.
pub fn why_no_log() -> String {
    let (installed, running) = status();
    if !running && let Some(o) = outside() {
        match &o.unit {
            Some(Unit { name, system: true }) => format!(
                "The journal has nothing from {name} that you can read: `sudo journalctl -u {name}` shows the host's log"
            ),
            Some(Unit { name, .. }) => format!(
                "The journal has nothing from {name} that you can read: where journald keeps no persistent journal, `sudo journalctl _SYSTEMD_USER_UNIT={name}` shows the host's log"
            ),
            None => format!(
                "The host runs {}, and prints its log where it was started",
                o.how()
            ),
        }
    } else if !installed {
        "The host service isn't installed, so there's no log: `fctl host run` prints the host's log as it runs".into()
    } else if cfg!(target_os = "macos") {
        format!("No log at {}", log_path().display())
    } else {
        "The journal has nothing from fctl-host.service that you can read: where journald keeps no persistent journal, `sudo journalctl _SYSTEMD_USER_UNIT=fctl-host.service` shows the host's log".into()
    }
}

/// The last `lines` lines of the journal's log of the unit that `unit`
/// (`--user-unit=…` or `--unit=…`) picks out.
fn journal_tail(journalctl: &str, unit: &str, lines: usize) -> Result<Option<Vec<String>>> {
    if lines == 0 {
        return Ok(Some(Vec::new()));
    }
    let n = lines.to_string();
    let args = [unit, "--output=cat", "--lines", &n, "--quiet", "--no-pager"];
    match sh(journalctl, &args) {
        Ok(text) => {
            let tail: Vec<String> = text.lines().map(str::to_owned).collect();
            Ok((!tail.is_empty()).then_some(tail))
        }
        // No journal that this user may read: they have none of their own
        // yet, or journald keeps none for users, without persistent storage.
        Err(e) if e.to_string().contains("insufficient permissions") => Ok(None),
        Err(e) => Err(e),
    }
}

/// The last `n` lines of `text`.
fn last(text: &str, n: usize) -> Vec<String> {
    let all: Vec<&str> = text.lines().collect();
    all[all.len().saturating_sub(n)..]
        .iter()
        .map(|l| (*l).to_owned())
        .collect()
}

fn plist_path() -> PathBuf {
    home().join(format!("Library/LaunchAgents/{LABEL}.plist"))
}

fn unit_path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".config"));
    base.join("systemd/user/fctl-host.service")
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// The launchd job: always running, restarted on exit, agents left alone on restart.
pub fn plist(exe: &Path) -> String {
    let log = log_path().display().to_string();
    let path = std::env::var("PATH").unwrap_or_default();
    let path = format!(
        "/usr/local/bin:/opt/homebrew/bin:{}/.local/bin:{path}:/usr/bin:/bin:/usr/sbin:/sbin",
        home().display()
    );
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{LABEL}</string>
  <key>ProgramArguments</key>
  <array><string>{exe}</string><string>host</string><string>run</string></array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>ThrottleInterval</key><integer>10</integer>
  <key>AbandonProcessGroup</key><true/>
  <key>ProcessType</key><string>Interactive</string>
  <key>StandardOutPath</key><string>{log}</string>
  <key>StandardErrorPath</key><string>{log}</string>
  <key>EnvironmentVariables</key>
  <dict><key>PATH</key><string>{path}</string><key>FCTL_LOG_FORMAT</key><string>plain</string></dict>
</dict>
</plist>
"#,
        exe = xml_escape(&exe.display().to_string()),
        log = xml_escape(&log),
        path = xml_escape(&path),
    )
}

pub fn unit(exe: &Path) -> String {
    format!(
        "[Unit]\nDescription=fctl host: runs Claude agent sessions in sandboxes\nAfter=network-online.target\nWants=network-online.target\n\n\
         [Service]\nExecStart={} host run\nRestart=always\nRestartSec=5\n# Agents run in their own process groups and survive restarts.\nKillMode=process\nEnvironment=FCTL_LOG_FORMAT=plain\n\n\
         [Install]\nWantedBy=default.target\n",
        exe.display()
    )
}

fn sh(program: &str, args: &[&str]) -> Result<String> {
    let out = std::process::Command::new(program)
        .args(args)
        .output()
        .with_context(|| format!("running {program}"))?;
    if !out.status.success() {
        bail!(
            "{program} {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn uid() -> String {
    sh("id", &["-u"])
        .map(|s| s.trim().to_owned())
        .unwrap_or_else(|_| "501".into())
}

/// Where `systemctl --user` finds this user's manager when nothing set
/// `XDG_RUNTIME_DIR`, as in a boot script or cloud-init, where nobody
/// logged in: `/run/user/<uid>`, which a manager that lingers
/// (`loginctl enable-linger`) has, once it exists.
fn runtime_dir(
    set: Option<std::ffi::OsString>,
    uid: &str,
    exists: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    if set.is_some_and(|s| !s.is_empty()) {
        return None;
    }
    let dir = PathBuf::from(format!("/run/user/{uid}"));
    exists(&dir).then_some(dir)
}

/// `systemctl --user …`, which finds a lingering manager without a login.
fn systemctl_user(args: &[&str]) -> Result<String> {
    let mut all = vec!["--user"];
    all.extend_from_slice(args);
    let mut cmd = std::process::Command::new("systemctl");
    cmd.args(&all);
    if let Some(dir) = runtime_dir(std::env::var_os("XDG_RUNTIME_DIR"), &uid(), Path::exists) {
        cmd.env("XDG_RUNTIME_DIR", dir);
    }
    let out = cmd.output().context("running systemctl")?;
    if !out.status.success() {
        bail!(
            "systemctl {}: {}",
            all.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Checks that the service can be installed here, before anything is
/// registered: on Linux, that this user's systemd manager answers, which
/// it doesn't in a boot script unless the user lingers.
pub fn preflight() -> Result<()> {
    if !cfg!(target_os = "linux") {
        return Ok(());
    }
    systemctl_user(&["show-environment"]).map(|_| ()).map_err(|e| {
        let user = std::env::var("USER").unwrap_or_else(|_| uid());
        anyhow::anyhow!(
            "The host service is a systemd user unit, and {user}'s systemd manager doesn't answer ({e:#}). \
             Where nobody logs in, as in a boot script, run `loginctl enable-linger {user}` first (as root): fctl finds the manager then. \
             Or pass --no-service and run `fctl host run` from a unit of your own. Nothing was registered."
        )
    })
}

/// Installs and starts the service. Returns a short description.
pub fn install(exe: &Path) -> Result<String> {
    if cfg!(target_os = "macos") {
        if let Some(dir) = log_path().parent() {
            std::fs::create_dir_all(dir)?;
        }
        let path = plist_path();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let domain = format!("gui/{}", uid());
        let _ = sh("launchctl", &["bootout", &format!("{domain}/{LABEL}")]);
        std::fs::write(&path, plist(exe))?;
        sh(
            "launchctl",
            &["bootstrap", &domain, &path.display().to_string()],
        )?;
        let _ = sh("launchctl", &["enable", &format!("{domain}/{LABEL}")]);
        Ok(format!("launchd job {LABEL} ({})", path.display()))
    } else if cfg!(target_os = "linux") {
        let path = unit_path();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&path, unit(exe))?;
        systemctl_user(&["daemon-reload"])?;
        systemctl_user(&["enable", "--now", "fctl-host.service"])?;
        Ok(format!(
            "systemd user unit fctl-host.service ({}); run `loginctl enable-linger $USER` to keep it running after you log out",
            path.display()
        ))
    } else {
        bail!("installing a service is supported on macOS and Linux; run `fctl host run` yourself")
    }
}

pub fn uninstall() -> Result<()> {
    if cfg!(target_os = "macos") {
        let _ = sh("launchctl", &["bootout", &format!("gui/{}/{LABEL}", uid())]);
        let _ = std::fs::remove_file(plist_path());
    } else {
        let _ = systemctl_user(&["disable", "--now", "fctl-host.service"]);
        let _ = std::fs::remove_file(unit_path());
        let _ = systemctl_user(&["daemon-reload"]);
    }
    Ok(())
}

/// Uninstalls the host service from inside it, as a machine that retired
/// does (`crate::retire`): its files go first, so that nothing starts it
/// again, at the next login or boot either, and then the service stops,
/// which ends this process when the service runs it. Outside the service,
/// only the files go.
pub fn retire() {
    uninstall_unit();
    stop_unit();
}

/// Takes the host service's unit away, so that nothing starts the host
/// again, without stopping it.
pub fn uninstall_unit() {
    if cfg!(target_os = "macos") {
        let _ = std::fs::remove_file(plist_path());
    } else {
        let _ = systemctl_user(&["disable", "fctl-host.service"]);
        let _ = std::fs::remove_file(unit_path());
        let _ = systemctl_user(&["daemon-reload"]);
    }
}

/// Stops the host service, which ends its process. On macOS this also
/// unloads its job, which launchd would otherwise start again
/// (`KeepAlive`) when the process ends, plist or none.
pub fn stop_unit() {
    if cfg!(target_os = "macos") {
        let _ = sh("launchctl", &["bootout", &format!("gui/{}/{LABEL}", uid())]);
    } else {
        let _ = systemctl_user(&["stop", "fctl-host.service"]);
    }
}

pub fn restart() -> Result<()> {
    if cfg!(target_os = "macos") {
        sh(
            "launchctl",
            &["kickstart", "-k", &format!("gui/{}/{LABEL}", uid())],
        )?;
    } else {
        systemctl_user(&["restart", "fctl-host.service"])?;
    }
    Ok(())
}

/// Whether this process is the one the host service runs, which launchd
/// (`KeepAlive`) or systemd (`Restart=always`) start again when it exits.
pub fn runs_this_process() -> bool {
    main_pid() == Some(std::process::id())
}

/// The process the host service runs, while it runs: launchd's or
/// systemd's main process for it.
pub fn main_pid() -> Option<u32> {
    if cfg!(target_os = "macos") {
        sh("launchctl", &["print", &format!("gui/{}/{LABEL}", uid())])
            .ok()
            .and_then(|o| launchd_pid(&o))
    } else {
        systemctl_user(&["show", "--property=MainPID", "--value", "fctl-host.service"])
            .ok()
            .and_then(|o| o.trim().parse().ok())
            .filter(|&pid| pid != 0)
    }
}

/// The process of a running launchd job, as `launchctl print` says it.
fn launchd_pid(print: &str) -> Option<u32> {
    print
        .lines()
        .find_map(|l| l.trim().strip_prefix("pid = ")?.trim().parse().ok())
}

/// Whether the service is installed, and whether it runs.
pub fn status() -> (bool, bool) {
    if cfg!(target_os = "macos") {
        let installed = plist_path().exists();
        let running = sh("launchctl", &["print", &format!("gui/{}/{LABEL}", uid())])
            .map(|o| o.contains("state = running"))
            .unwrap_or(false);
        (installed, running)
    } else {
        let installed = unit_path().exists();
        let running = systemctl_user(&["is-active", "fctl-host.service"])
            .map(|o| o.trim() == "active")
            .unwrap_or(false);
        (installed, running)
    }
}

/// A host that runs on this machine outside the host service, with this
/// configuration: `fctl host run` that a systemd unit of your own runs (a
/// system unit, under a user of its own, say), or that someone started in
/// a terminal. `fctl host install --no-service` leaves running it to you.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Outside {
    pub pid: u32,
    /// Its user's name, or its uid where the system has no name for it.
    pub user: String,
    /// The systemd unit that runs it, if one does.
    pub unit: Option<Unit>,
}

/// A systemd unit.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Unit {
    /// `fctl-host.service`.
    pub name: String,
    /// The system's manager runs it, rather than its user's.
    pub system: bool,
}

impl Outside {
    /// Where it runs, after "the host runs": `in the systemd system unit
    /// fctl-host.service, as fctl (pid 4242)`.
    pub fn how(&self) -> String {
        let (pid, user) = (self.pid, &self.user);
        match &self.unit {
            Some(Unit { name, system: true }) => {
                format!("in the systemd system unit {name}, as {user} (pid {pid})")
            }
            Some(Unit { name, .. }) => format!("in {user}'s systemd user unit {name} (pid {pid})"),
            None => format!("as {user} (pid {pid}), outside any service"),
        }
    }

    /// The command that restarts it, when a unit runs it.
    pub fn restart(&self) -> Option<String> {
        self.unit.as_ref().map(|u| match u.system {
            true => format!("sudo systemctl restart {}", u.name),
            false => format!("systemctl --user restart {}", u.name),
        })
    }

    /// How `journalctl` picks out its log, when a unit runs it.
    fn journal(&self) -> Option<String> {
        self.unit.as_ref().map(|u| match u.system {
            true => format!("--unit={}", u.name),
            false => format!("--user-unit={}", u.name),
        })
    }
}

/// The host that runs here outside the host service, with this process's
/// configuration directory, if one does; the one with the lowest pid, if
/// several do. Another user's counts only where its environment says its
/// configuration directory is this one, as it does to root. Ask only where the host service doesn't run (`status`): this
/// would find its host too. On Linux only, from `/proc`, which shows every
/// user's processes unless it is mounted with `hidepid`.
pub fn outside() -> Option<Outside> {
    #[cfg(target_os = "linux")]
    {
        linux::outside()
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::{Outside, args, config_dir_in, runs_host, status_uid, unit_of};
    use nix::unistd::{Uid, User, getuid};
    use std::path::{Path, PathBuf};

    /// `path` with its links resolved, where it exists.
    fn resolved(path: &Path) -> PathBuf {
        std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
    }

    pub fn outside() -> Option<Outside> {
        let ours = resolved(&crate::config::config_dir());
        let me = std::process::id();
        let mut pids: Vec<u32> = std::fs::read_dir("/proc")
            .ok()?
            .filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok())
            .filter(|&pid| pid != me)
            .collect();
        pids.sort_unstable();
        pids.into_iter().find_map(|pid| {
            let proc = PathBuf::from(format!("/proc/{pid}"));
            if !runs_host(&args(&std::fs::read(proc.join("cmdline")).ok()?)) {
                return None;
            }
            let uid = status_uid(&std::fs::read_to_string(proc.join("status")).ok()?)?;
            // Its environment says whether it is another host's, such as a
            // development stack's. Only root and its user in its group may
            // read it: a host `sg` started in Docker's group hides it from
            // its own user too, while another user's is someone else's.
            match std::fs::read(proc.join("environ")) {
                Ok(environ) => {
                    if let Some(theirs) = config_dir_in(&environ)
                        && resolved(&theirs) != ours
                    {
                        return None;
                    }
                }
                Err(_) if uid != getuid().as_raw() => return None,
                Err(_) => {}
            }
            let user = User::from_uid(Uid::from_raw(uid))
                .ok()
                .flatten()
                .map_or_else(|| uid.to_string(), |u| u.name);
            let unit = std::fs::read_to_string(proc.join("cgroup"))
                .ok()
                .and_then(|c| unit_of(&c));
            Some(Outside { pid, user, unit })
        })
    }
}

/// A process's arguments, from its `/proc/<pid>/cmdline`.
#[cfg(any(target_os = "linux", test))]
fn args(cmdline: &[u8]) -> Vec<&[u8]> {
    cmdline
        .split(|&b| b == 0)
        .filter(|a| !a.is_empty())
        .collect()
}

/// Whether a process with these arguments is a host: `fctl host run`, with
/// fctl at any path and global options anywhere.
#[cfg(any(target_os = "linux", test))]
fn runs_host(args: &[&[u8]]) -> bool {
    let Some((exe, rest)) = args.split_first() else {
        return false;
    };
    exe.rsplit(|&b| b == b'/').next() == Some(b"fctl".as_slice())
        && rest.windows(2).any(|w| w == [b"host".as_slice(), b"run"])
}

/// The configuration directory of a process with the environment `environ`
/// (its `/proc/<pid>/environ`), as [`crate::config::config_dir`] finds
/// this one's; `None` when it depends on the directory it runs in.
#[cfg(any(target_os = "linux", test))]
fn config_dir_in(environ: &[u8]) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let var = |name: &str| {
        environ.split(|&b| b == 0).find_map(|v| {
            let value = v.strip_prefix(name.as_bytes())?.strip_prefix(b"=")?;
            Some(std::ffi::OsStr::from_bytes(value).to_os_string())
        })
    };
    let dir = crate::config::config_dir_of(var);
    dir.is_absolute().then_some(dir)
}

/// A process's real user id, from its `/proc/<pid>/status`.
#[cfg(any(target_os = "linux", test))]
fn status_uid(status: &str) -> Option<u32> {
    status
        .lines()
        .find_map(|l| l.strip_prefix("Uid:"))?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

/// The systemd unit a process runs in, from its `/proc/<pid>/cgroup`: the
/// last service on its path in the unified hierarchy (`0::/system.slice/
/// fctl-host.service`), or in cgroup v1's `name=systemd`. A service under
/// a user's manager (`user@1000.service/app.slice/…`) is a user unit; a
/// scope (a login, a terminal's tab, a container) is no unit.
#[cfg(any(target_os = "linux", test))]
fn unit_of(cgroup: &str) -> Option<Unit> {
    let path = cgroup.lines().find_map(|l| {
        let (_, rest) = l.split_once(':')?;
        let (controllers, path) = rest.split_once(':')?;
        (controllers.is_empty() || controllers == "name=systemd").then_some(path)
    })?;
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    let manager = parts
        .iter()
        .position(|p| p.starts_with("user@") && p.ends_with(".service"));
    let within = match manager {
        Some(at) => parts.get(at + 1..).unwrap_or_default(),
        None => &parts,
    };
    let name = within.iter().rev().find(|p| p.ends_with(".service"))?;
    Some(Unit {
        name: (*name).to_owned(),
        system: manager.is_none(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systemctl_finds_a_lingering_manager_without_a_login() {
        let there = |_: &Path| true;
        let gone = |_: &Path| false;
        // A boot script: nothing set, and the manager lingers.
        assert_eq!(
            runtime_dir(None, "1000", there),
            Some(PathBuf::from("/run/user/1000"))
        );
        assert_eq!(
            runtime_dir(Some("".into()), "0", there),
            Some(PathBuf::from("/run/user/0"))
        );
        // A login sets it, and a user who doesn't linger has none.
        assert_eq!(
            runtime_dir(Some("/run/user/1000".into()), "1000", there),
            None
        );
        assert_eq!(runtime_dir(None, "1000", gone), None);
    }

    #[test]
    fn finds_the_process_of_a_launchd_job() {
        let print = "gui/501/sh.fctl.host = {\n\tactive count = 1\n\tpath = /Users/ada/Library/LaunchAgents/sh.fctl.host.plist\n\tstate = running\n\n\tprogram = /Users/ada/.local/bin/fctl\n\targuments = {\n\t\t/Users/ada/.local/bin/fctl\n\t\thost\n\t\trun\n\t}\n\n\tpid = 4242\n\timmediate reason = speculative\n}\n";
        assert_eq!(launchd_pid(print), Some(4242));
        let stopped = "gui/501/sh.fctl.host = {\n\tactive count = 0\n\tstate = not running\n\tlast exit code = 0\n}\n";
        assert_eq!(launchd_pid(stopped), None);
    }

    #[test]
    fn reads_the_host_log_from_the_journal() -> Result<()> {
        use crate::driver::fake::write_script;
        let dir = tempfile::tempdir()?;
        let journalctl = dir.path().join("journalctl");
        let run = |lines| journal_tail(&journalctl.display().to_string(), USER_UNIT, lines);
        // A stand-in that notes what it was asked, and has two lines.
        write_script(
            &journalctl,
            "#!/bin/sh\necho \"$*\" > \"$0.args\"\nprintf 'starting\\nconnected\\n'\n",
        )?;
        assert_eq!(run(2)?, Some(vec!["starting".into(), "connected".into()]));
        assert_eq!(
            std::fs::read_to_string(dir.path().join("journalctl.args"))?,
            "--user-unit=fctl-host.service --output=cat --lines 2 --quiet --no-pager\n"
        );
        assert_eq!(run(0)?, Some(vec![]));
        // Nothing from the unit is no log, and so is a journal this user may
        // not read.
        write_script(&journalctl, "#!/bin/sh\n")?;
        assert_eq!(run(100)?, None);
        let denied = "No journal files were opened due to insufficient permissions.";
        write_script(
            &journalctl,
            &format!("#!/bin/sh\necho '{denied}' >&2\nexit 1\n"),
        )?;
        assert_eq!(run(100)?, None);
        // Other failures say what journalctl said.
        write_script(
            &journalctl,
            "#!/bin/sh\necho 'Failed to open journal' >&2\nexit 1\n",
        )?;
        let error = run(100).err().map(|e| e.to_string()).unwrap_or_default();
        assert!(error.ends_with(": Failed to open journal"), "{error}");
        Ok(())
    }

    #[test]
    fn finds_hosts_by_their_arguments() {
        let host = |cmdline: &[u8]| runs_host(&args(cmdline));
        assert!(host(b"/usr/local/bin/fctl\0host\0run\0"));
        assert!(host(b"fctl\0host\0run\0"));
        assert!(host(
            b"/home/fctl/.local/bin/fctl\0--server\0https://fctl.example\0host\0run\0"
        ));
        // Other commands, other programs, and `sg`, which starts a host in
        // Docker's group with its command in one argument.
        assert!(!host(b"/usr/local/bin/fctl\0host\0doctor\0"));
        assert!(!host(b"/usr/local/bin/fctl\0run\0host\0"));
        assert!(!host(b"/opt/fctl/bin/fctl-agent\0host\0run\0"));
        assert!(!host(
            b"sg\0docker\0-c\0exec '/usr/local/bin/fctl' 'host' 'run'\0"
        ));
        assert!(!host(b"vim\0fctl\0host\0run\0"));
        assert!(!host(b""));
    }

    #[test]
    fn finds_the_configuration_of_another_process() {
        let dir = |environ: &[u8]| config_dir_in(environ);
        assert_eq!(
            dir(b"LANG=C.UTF-8\0HOME=/home/fctl\0USER=fctl\0"),
            Some(PathBuf::from("/home/fctl/.config/fctl"))
        );
        assert_eq!(
            dir(b"HOME=/home/fctl\0XDG_CONFIG_HOME=/srv/config\0"),
            Some(PathBuf::from("/srv/config/fctl"))
        );
        assert_eq!(
            dir(b"HOME=/home/fctl\0FCTL_CONFIG_DIR=/etc/fctl\0"),
            Some(PathBuf::from("/etc/fctl"))
        );
        // A variable that only starts with the name is another one.
        assert_eq!(
            dir(b"HOMEDIR=/nowhere\0HOME=/var/lib/fctl\0"),
            Some(PathBuf::from("/var/lib/fctl/.config/fctl"))
        );
        // Without a home, it is relative to where the process runs.
        assert_eq!(dir(b"PATH=/usr/bin\0"), None);
    }

    #[test]
    fn reads_a_process_s_user() {
        let status = "Name:\tfctl\nUmask:\t0022\nState:\tS (sleeping)\nUid:\t998\t998\t998\t998\nGid:\t998\t998\t998\t998\n";
        assert_eq!(status_uid(status), Some(998));
        assert_eq!(status_uid("Name:\tfctl\n"), None);
    }

    #[test]
    fn finds_the_unit_that_runs_a_process() {
        let system = |name: &str| {
            Some(Unit {
                name: name.into(),
                system: true,
            })
        };
        let user = |name: &str| {
            Some(Unit {
                name: name.into(),
                system: false,
            })
        };
        // cgroup v2.
        assert_eq!(
            unit_of("0::/system.slice/fctl-host.service\n"),
            system("fctl-host.service")
        );
        assert_eq!(
            unit_of("0::/system.slice/system-fctl.slice/fctl@runner.service\n"),
            system("fctl@runner.service")
        );
        assert_eq!(
            unit_of(
                "0::/user.slice/user-1000.slice/user@1000.service/app.slice/fctl-host.service\n"
            ),
            user("fctl-host.service")
        );
        // cgroup v1, and both, which agree.
        let v1 = "12:pids:/system.slice/fctl-host.service\n11:memory:/system.slice/fctl-host.service\n1:name=systemd:/system.slice/fctl-host.service\n";
        assert_eq!(unit_of(v1), system("fctl-host.service"));
        assert_eq!(
            unit_of(
                "1:name=systemd:/system.slice/fctl-host.service\n0::/system.slice/fctl-host.service\n"
            ),
            system("fctl-host.service")
        );
        // A login over SSH, a terminal's tab, the user manager itself, a
        // container, and a cgroup namespace's root: no unit.
        assert_eq!(
            unit_of("0::/user.slice/user-1000.slice/session-4.scope\n"),
            None
        );
        assert_eq!(
            unit_of(
                "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-org.gnome.Terminal.slice/vte-spawn-1f2e.scope\n"
            ),
            None
        );
        assert_eq!(
            unit_of("0::/user.slice/user-1000.slice/user@1000.service/init.scope\n"),
            None
        );
        assert_eq!(unit_of("0::/system.slice/docker-0a1b2c.scope\n"), None);
        assert_eq!(unit_of("0::/\n"), None);
        assert_eq!(unit_of(""), None);
    }

    #[test]
    fn says_where_a_host_outside_the_service_runs() {
        let at = |unit: Option<(&str, bool)>| Outside {
            pid: 4242,
            user: "fctl".into(),
            unit: unit.map(|(name, system)| Unit {
                name: name.into(),
                system,
            }),
        };
        let system = at(Some(("fctl-host.service", true)));
        assert_eq!(
            system.how(),
            "in the systemd system unit fctl-host.service, as fctl (pid 4242)"
        );
        assert_eq!(
            system.restart().as_deref(),
            Some("sudo systemctl restart fctl-host.service")
        );
        assert_eq!(
            system.journal().as_deref(),
            Some("--unit=fctl-host.service")
        );
        let user = at(Some(("runner.service", false)));
        assert_eq!(
            user.how(),
            "in fctl's systemd user unit runner.service (pid 4242)"
        );
        assert_eq!(
            user.restart().as_deref(),
            Some("systemctl --user restart runner.service")
        );
        assert_eq!(
            user.journal().as_deref(),
            Some("--user-unit=runner.service")
        );
        let terminal = at(None);
        assert_eq!(terminal.how(), "as fctl (pid 4242), outside any service");
        assert_eq!((terminal.restart(), terminal.journal()), (None, None));
    }

    #[test]
    fn takes_the_last_lines() {
        assert_eq!(last("one\ntwo\nthree\n", 2), ["two", "three"]);
        assert_eq!(last("one\n", 100), ["one"]);
        assert!(last("", 100).is_empty());
    }
}
