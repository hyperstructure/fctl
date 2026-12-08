//! `fctl-agent run-as UID GID GROUPS CWD -- PROGRAM ARGS…`: how fctl-agent
//! starts a program as another user. `vm-serve` starts every program the
//! host runs in a microVM with it, and a supervisor that runs as root
//! ([`super::protect`]) the programs it runs for the session: Claude, git,
//! `gh`, the setup script. As root, it takes the user's identity and a
//! session of its own, so that whoever started it can stop the program with
//! everything it started, then becomes the program.

use anyhow::{Context, Result, bail};
use nix::errno::Errno;
use nix::unistd::{
    Gid, Uid, execvp, getgroups, getresuid, setgid, setgroups, setresuid, setsid, setuid,
};
use std::ffi::CString;

pub fn run_as(uid: u32, gid: u32, groups: &str, cwd: &str, argv: &[String]) -> Result<()> {
    let Some(program) = argv.first() else {
        bail!("no program to run");
    };
    // A protected supervisor works as its user with root as its real user
    // ([`super::protect`]), and its programs start as root
    // ([`super::command`]); one started as the user with root as its real
    // user takes root back to become the user, all of it.
    let ids = getresuid().context("reading the user")?;
    if ids.real.is_root() && !ids.effective.is_root() {
        setresuid(Uid::from_raw(0), Uid::from_raw(0), Uid::from_raw(0))
            .context("taking root back")?;
    }
    // The supervisor keeps itself from the OOM killer; its programs don't.
    super::reset_oom_score();
    setsid().context("starting a session")?;
    let groups = groups
        .split(',')
        .filter(|g| !g.is_empty())
        .map(|g| g.parse().map(Gid::from_raw))
        .collect::<Result<Vec<_>, _>>()
        .context("reading the groups")?;
    match setgroups(&groups) {
        Ok(()) => {}
        // Where the kernel refuses (a container in a user namespace that
        // denies setgroups, say), the groups the process has already do,
        // when they give it nothing the user's don't.
        Err(Errno::EPERM)
            if getgroups().is_ok_and(|now| {
                harmless(
                    &now.iter().map(|g| g.as_raw()).collect::<Vec<_>>(),
                    gid,
                    &groups.iter().map(|g| g.as_raw()).collect::<Vec<_>>(),
                    &std::fs::read_to_string("/proc/self/gid_map").unwrap_or_default(),
                    overflow_gid(),
                )
            }) => {}
        Err(e) => return Err(e).with_context(|| format!("setting the groups ({})", facts())),
    }
    setgid(Gid::from_raw(gid)).with_context(|| format!("setting the group ({})", facts()))?;
    setuid(Uid::from_raw(uid)).with_context(|| format!("setting the user ({})", facts()))?;
    std::env::set_current_dir(cwd)
        .with_context(|| format!("changing to the working directory {cwd}"))?;
    let program_c = CString::new(program.as_str())?;
    let args = argv
        .iter()
        .map(|a| CString::new(a.as_str()))
        .collect::<Result<Vec<_>, _>>()?;
    let e = execvp(&program_c, &args).err();
    // As a shell says it: 127 for a program that isn't there, 126 for one
    // that can't run.
    eprintln!(
        "{program}: {}",
        e.map(|e| e.desc()).unwrap_or("can't run it")
    );
    std::process::exit(if e == Some(nix::errno::Errno::ENOENT) {
        127
    } else {
        126
    })
}

/// The kernel's overflow group (`/proc/sys/kernel/overflowgid`, 65534 by
/// default), which a user namespace shows for any group it doesn't map.
fn overflow_gid() -> u32 {
    std::fs::read_to_string("/proc/sys/kernel/overflowgid")
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(65534)
}

/// Whether a process whose supplementary groups are `now` may keep them as
/// the user whose group is `gid` and whose groups are `groups`: when they
/// give it no group the user doesn't have. `getgroups` shows each group its
/// user namespace doesn't map as the overflow group, which the process
/// still holds, whatever it is: an entry of it is the group itself only
/// where `gid_map` (as `/proc/self/gid_map` reads) maps every group, so that
/// none can be unmapped.
fn harmless(now: &[u32], gid: u32, groups: &[u32], gid_map: &str, overflow: u32) -> bool {
    now.iter()
        .all(|g| (*g == gid || groups.contains(g)) && (*g != overflow || maps_every_group(gid_map)))
}

/// Whether `gid_map` (lines of `inside outside count`) maps every group a
/// process can hold, 0 to 4294967294 (4294967295 is no group).
fn maps_every_group(gid_map: &str) -> bool {
    let mut ranges: Vec<(u64, u64)> = Vec::new();
    for line in gid_map.lines().filter(|l| !l.trim().is_empty()) {
        let mut n = line.split_whitespace().map(str::parse::<u64>);
        match (n.next(), n.next(), n.next()) {
            (Some(Ok(inside)), Some(Ok(_)), Some(Ok(count))) => {
                ranges.push((inside, inside.saturating_add(count)));
            }
            _ => return false,
        }
    }
    ranges.sort_unstable();
    let mut covered = 0u64;
    for (start, end) in ranges {
        if start > covered {
            return false;
        }
        covered = covered.max(end);
    }
    covered >= u64::from(u32::MAX)
}

/// What this process may do about its identity, for an error that says why
/// it couldn't change it: its ids, groups, capabilities, seccomp and
/// no_new_privs from `/proc/self/status`, and its user namespace's maps.
fn facts() -> String {
    let read = |path: &str| std::fs::read_to_string(path).unwrap_or_default();
    describe(
        &read("/proc/self/status"),
        &read("/proc/self/uid_map"),
        &read("/proc/self/gid_map"),
        &read("/proc/self/setgroups"),
    )
}

fn describe(status: &str, uid_map: &str, gid_map: &str, setgroups: &str) -> String {
    const KEYS: [&str; 8] = [
        "Uid",
        "Gid",
        "Groups",
        "CapPrm",
        "CapEff",
        "CapBnd",
        "NoNewPrivs",
        "Seccomp",
    ];
    let one_line = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut parts: Vec<String> = status
        .lines()
        .filter_map(|l| l.split_once(':'))
        .filter(|(k, _)| KEYS.contains(k))
        .map(|(k, v)| format!("{k} {}", one_line(v)))
        .collect();
    for (name, map) in [
        ("uid_map", uid_map),
        ("gid_map", gid_map),
        ("setgroups", setgroups),
    ] {
        if !map.trim().is_empty() {
            parts.push(format!("{name} {}", one_line(map)));
        }
    }
    parts.join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_it_cant_drop_may_stay_when_they_give_nothing_more() {
        let all = "         0          0 4294967295\n";
        assert!(harmless(&[], 1000, &[1000, 27], all, 65534));
        assert!(harmless(&[1000, 27], 1000, &[1000, 27], all, 65534));
        assert!(!harmless(&[0], 1000, &[1000], all, 65534));
        assert!(!harmless(&[1000, 6], 1000, &[1000], all, 65534));
        // The overflow group may stand for any group the namespace doesn't
        // map: kept only when the user has it and no group can be unmapped.
        let one = "         0       1000          1\n";
        let rootless = "         0     100000      65536\n";
        let split = "         0          0       1000\n      1000       1000 4294966295\n";
        assert!(!harmless(&[65534], 0, &[0], one, 65534));
        assert!(!harmless(&[65534], 0, &[0, 65534], one, 65534));
        assert!(!harmless(&[65534], 0, &[0, 65534], rootless, 65534));
        assert!(!harmless(&[65534], 65534, &[65534], rootless, 65534));
        assert!(!harmless(&[65534], 0, &[0], all, 65534));
        assert!(harmless(&[65534], 0, &[0, 65534], all, 65534));
        assert!(harmless(&[65534], 0, &[0, 65534], split, 65534));
        assert!(!harmless(&[65534], 0, &[0, 65534], "", 65534));
        // Groups other than the overflow one are what they say.
        assert!(harmless(&[0], 0, &[0], one, 65534));
    }

    #[test]
    fn errors_say_what_the_process_may_do_about_its_identity() {
        let status = "Name:\tfctl-agent\nUid:\t0\t0\t0\t0\nGid:\t0\t0\t0\t0\n\
                      Groups:\t0 \nCapPrm:\t000001ffffffffff\nCapEff:\t0000000000000000\nCapBnd:\t000001ffffffffff\n\
                      NoNewPrivs:\t0\nSeccomp:\t2\nThreads:\t1\n";
        assert_eq!(
            describe(status, "         0          0 4294967295\n", "", "deny\n"),
            "Uid 0 0 0 0; Gid 0 0 0 0; Groups 0; CapPrm 000001ffffffffff; \
             CapEff 0000000000000000; \
             CapBnd 000001ffffffffff; NoNewPrivs 0; Seccomp 2; uid_map 0 0 4294967295; \
             setgroups deny"
        );
    }
}
