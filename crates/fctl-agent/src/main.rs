//! fctl-agent: the supervisor that runs Claude Code inside a sandbox.
//!
//! - `fctl-agent serve` runs the supervisor (started detached by the host),
//!   as root with `--user` in container and VM sandboxes (src/user).
//! - `fctl-agent attach` connects stdin/stdout to it (the host's channel).
//! - As PID 1 without a command it is a Firecracker microVM's init, and
//!   `vm-serve` runs what the host asks there (src/vm).
//! - `fctl-agent microvm-serve` is an AWS Lambda microVM's program, from its
//!   image: it answers Lambda's lifecycle hooks and runs what the host asks
//!   over WebSockets through the microVM's endpoint (src/microvm).
//! - `fctl-agent run-as` runs a program as another user, for `vm-serve` and
//!   for a supervisor that runs as root.
//! - `fctl-agent share`, on a Firecracker host, serves a project's package
//!   caches to a VM over its vsock (src/share), and `vm-mount` in the VM
//!   mounts them.
//! - `fctl-agent net-filter`, on a Firecracker host, carries a VM's network
//!   to passt but for its frames to cloud metadata services
//!   (src/net_filter.rs), and `keep-off-metadata`, in a helper container
//!   beside a Docker sandbox, makes them unreachable from the sandbox's
//!   network (src/metadata.rs).
//! - `fctl-agent subagent-hook` is Claude Code's PreToolUse hook that marks
//!   the commands subagents run (src/subagents.rs).
//! - `fctl-agent reach` says whether the sandbox reaches the network, for
//!   the host, which restarts Apple's `container` when its sandboxes don't
//!   (src/reach.rs).
//!
//! See docs/architecture.md and crates/fctl-proto/src/agent.rs.

mod attachments;
mod caches;
mod claude;
mod followed;
mod id_tokens;
mod journal;
mod link;
mod local;
#[cfg(target_os = "linux")]
mod metadata;
#[cfg(target_os = "linux")]
mod microvm;
#[cfg(target_os = "linux")]
mod net_filter;
#[cfg(target_os = "linux")]
mod netlink;
mod oom;
mod orphan;
mod prompt;
#[cfg(target_os = "linux")]
mod protected;
mod reach;
mod refresh;
mod relay;
#[cfg(target_os = "linux")]
mod share;
mod snapshot;
mod subagents;
mod supervisor;
mod tasks;
mod user;
#[cfg(target_os = "linux")]
mod vm;
mod workspace;

use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::time::Duration;

#[derive(Parser)]
#[command(
    name = "fctl-agent",
    version,
    about = "Runs Claude Code for fctl inside a sandbox"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the supervisor.
    Serve {
        /// Unix socket the host attaches to.
        #[arg(
            long,
            env = "FCTL_AGENT_SOCKET",
            default_value = "/tmp/fctl/agent.sock"
        )]
        socket: PathBuf,
        /// Where the journal and state live.
        #[arg(long, env = "FCTL_AGENT_STATE", default_value = "/tmp/fctl/state")]
        state: PathBuf,
        /// Log file (default: stderr).
        #[arg(long)]
        log: Option<PathBuf>,
        /// Run as root, and Claude and the commands for the session as this
        /// user (a name or a uid, as `docker exec -u` takes them), whose
        /// processes can't stop fctl-agent then. Its socket, state and log
        /// go where only root may reach them; the session socket and the
        /// GitHub tokens stay in the user's `~/.fctl`. Linux only.
        #[arg(long)]
        user: Option<String>,
    },
    /// Bridge stdin/stdout to a running supervisor.
    Attach {
        #[arg(
            long,
            env = "FCTL_AGENT_SOCKET",
            default_value = "/tmp/fctl/agent.sock"
        )]
        socket: PathBuf,
    },
    /// Run what the host asks in a Firecracker microVM, under its init.
    #[cfg(target_os = "linux")]
    #[command(hide = true)]
    VmServe,
    /// Answer an AWS Lambda microVM's lifecycle hooks and run what the host
    /// asks there, from the image's CMD.
    #[cfg(target_os = "linux")]
    MicrovmServe {
        /// Where the host's WebSockets come, through the microVM's endpoint.
        #[arg(long, default_value = "0.0.0.0:8080")]
        listen: std::net::SocketAddr,
        /// Where Lambda calls the lifecycle hooks.
        #[arg(long, default_value = "0.0.0.0:9000")]
        hooks: std::net::SocketAddr,
        /// The user the image's sessions run as.
        #[arg(long, env = "FCTL_SANDBOX_USER", default_value = "agent")]
        user: String,
    },
    /// Serve a directory to a Firecracker VM over 9P, on the unix socket
    /// where Firecracker connects the VM's vsock port (on the host).
    #[cfg(target_os = "linux")]
    #[command(hide = true)]
    Share {
        #[arg(long)]
        dir: PathBuf,
        #[arg(long)]
        socket: PathBuf,
    },
    /// Claude Code's PreToolUse hook: marks the shell of a Bash command a
    /// subagent runs, for `fctl` there (reads the hook's input on stdin).
    #[command(hide = true)]
    SubagentHook,
    /// Say whether this sandbox reaches HOST:PORT: its name resolves, and
    /// a TCP connection to it opens (for the host, which asks).
    #[command(hide = true)]
    Reach {
        /// `github.com:443`.
        target: String,
        /// How long it may take, in seconds.
        #[arg(long, default_value_t = 10)]
        within: u64,
    },
    /// Make the cloud metadata services unreachable from this network
    /// namespace (in a helper container that shares a Docker sandbox's).
    #[cfg(target_os = "linux")]
    #[command(hide = true)]
    KeepOffMetadata,
    /// Carry a Firecracker VM's frames between its link (stdin) and passt
    /// (stdout), but those to cloud metadata services (on the host).
    #[cfg(target_os = "linux")]
    #[command(hide = true)]
    NetFilter {
        /// The VM's key, which tells the host this process from other
        /// VMs' ones.
        #[arg(long)]
        vm: String,
    },
    /// Mount what the host shares on a vsock port at a directory, as a user's
    /// files (in a Firecracker VM, as root).
    #[cfg(target_os = "linux")]
    #[command(hide = true)]
    VmMount {
        #[arg(long)]
        port: u32,
        #[arg(long)]
        dir: PathBuf,
        /// Whose files they are in the VM: a name or a uid, as `docker exec
        /// -u` takes them.
        #[arg(long)]
        user: Option<String>,
    },
    /// Run a program as a user, in a session of its own (for vm-serve, and
    /// a supervisor that runs as root).
    #[cfg(target_os = "linux")]
    #[command(hide = true)]
    RunAs {
        uid: u32,
        gid: u32,
        /// Supplementary groups, separated by commas.
        groups: String,
        cwd: String,
        #[arg(last = true, required = true)]
        argv: Vec<String>,
    },
}

fn main() -> anyhow::Result<()> {
    #[cfg(target_os = "linux")]
    if vm_init() {
        vm::init();
    }
    let cli = Cli::parse();
    #[cfg(target_os = "linux")]
    if let Command::RunAs {
        uid,
        gid,
        groups,
        cwd,
        argv,
    } = &cli.command
    {
        return user::run_as::run_as(*uid, *gid, groups, cwd, argv);
    }
    // Built once a supervisor that runs as root has taken its user's
    // identity, which applies to the threads there are.
    let runtime = || {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
    };
    match cli.command {
        Command::Serve {
            socket,
            state,
            log,
            user,
        } => {
            init_logging(log.as_deref())?;
            let r = match user {
                Some(user) => serve_as_root(&user, socket, state, log.as_deref()),
                None => runtime()?.block_on(supervisor::serve(socket, state)),
            };
            if let Err(e) = &r {
                tracing::error!("fctl-agent stopped: {e:#}");
            }
            r
        }
        Command::Attach { socket } => runtime()?.block_on(link::attach(&socket)),
        Command::SubagentHook => {
            subagents::run();
            Ok(())
        }
        Command::Reach { target, within } => reach::run(&target, Duration::from_secs(within)),
        #[cfg(target_os = "linux")]
        Command::VmServe => {
            // To the VM's console, which the host keeps in a file.
            tracing_subscriber::fmt()
                .with_env_filter(
                    tracing_subscriber::EnvFilter::try_from_env("FCTL_LOG")
                        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
                )
                .with_ansi(false)
                .with_writer(std::io::stderr)
                .init();
            runtime()?.block_on(vm::serve())
        }
        #[cfg(target_os = "linux")]
        Command::MicrovmServe {
            listen,
            hooks,
            user,
        } => {
            // To the microVM's output, which Lambda keeps in CloudWatch Logs.
            tracing_subscriber::fmt()
                .with_env_filter(
                    tracing_subscriber::EnvFilter::try_from_env("FCTL_LOG")
                        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
                )
                .with_ansi(false)
                .with_writer(std::io::stderr)
                .init();
            runtime()?.block_on(microvm::serve(microvm::Options {
                listen,
                hooks,
                user,
            }))
        }
        #[cfg(target_os = "linux")]
        Command::Share { dir, socket } => {
            init_logging(None)?;
            share::serve(&dir, &socket)
        }
        #[cfg(target_os = "linux")]
        Command::KeepOffMetadata => metadata::keep_off(),
        #[cfg(target_os = "linux")]
        Command::NetFilter { vm: _ } => {
            init_logging(None)?;
            net_filter::run()
        }
        #[cfg(target_os = "linux")]
        Command::VmMount { port, dir, user } => vm::mount(port, &dir, user.as_deref()),
        #[cfg(target_os = "linux")]
        Command::RunAs { .. } => Ok(()),
    }
}

/// Whether fctl-agent is a Firecracker microVM's init: PID 1, started by
/// the kernel (as `/init`, with what it passes on of its command line) or
/// by itself in the new root (`vm-init`). PID 1 of a container that runs
/// one of its commands, as the Docker driver's helper runs
/// `keep-off-metadata` without `--init`, runs that command: as an init it
/// found no `fctl.mode` on the kernel's command line, couldn't reset the
/// machine, and waited for ever.
#[cfg(target_os = "linux")]
fn vm_init() -> bool {
    std::process::id() == 1 && !names_a_command(std::env::args_os().nth(1))
}

/// Whether `arg`, the first argument, is one of fctl-agent's commands.
#[cfg(target_os = "linux")]
fn names_a_command(arg: Option<std::ffi::OsString>) -> bool {
    use clap::CommandFactory;
    arg.and_then(|arg| arg.into_string().ok())
        .is_some_and(|arg| Cli::command().find_subcommand(&arg).is_some())
}

/// `serve --user`: readies what only root may do, takes the user's identity
/// ([`user::protect`]), then serves.
#[cfg(target_os = "linux")]
fn serve_as_root(
    user: &str,
    socket: PathBuf,
    state: PathBuf,
    log: Option<&std::path::Path>,
) -> anyhow::Result<()> {
    match protected::start(user, &socket, &state, log)? {
        protected::Start::Serving(started) => tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?
            .block_on(supervisor::serve_protected(*started)),
        protected::Start::Taken => Ok(()),
    }
}

#[cfg(not(target_os = "linux"))]
fn serve_as_root(
    _: &str,
    _: PathBuf,
    _: PathBuf,
    _: Option<&std::path::Path>,
) -> anyhow::Result<()> {
    anyhow::bail!("fctl-agent serve --user runs on Linux only")
}

fn init_logging(path: Option<&std::path::Path>) -> anyhow::Result<()> {
    let filter = tracing_subscriber::EnvFilter::try_from_env("FCTL_LOG")
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    match path {
        Some(p) => {
            if let Some(dir) = p.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(p)?;
            tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_ansi(false)
                .with_writer(std::sync::Mutex::new(file))
                .init();
        }
        None => tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_writer(std::io::stderr)
            .init(),
    }
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::names_a_command;

    #[test]
    fn only_pid_1_without_a_command_is_a_vms_init() {
        // A container's PID 1 that runs a command.
        assert!(names_a_command(Some("keep-off-metadata".into())));
        assert!(names_a_command(Some("serve".into())));
        // The kernel's /init, and the init again in the new root.
        assert!(!names_a_command(None));
        assert!(!names_a_command(Some("vm-init".into())));
        // What the kernel passes on of its command line.
        assert!(!names_a_command(Some("nomodule".into())));
    }
}
