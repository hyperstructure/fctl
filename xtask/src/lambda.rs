//! The Lambda MicroVMs stand-in (xtask/lambda) in `cargo xtask dev
//! --microvms`: a second host, `dev-microvms`, runs sessions with the
//! `lambda` driver against the stand-in, whose microVMs are `fctl-agent
//! microvm-serve` on this machine with fake-claude as their Claude Code.
//! Its settings suspend a session's microVM after a minute with nothing
//! running, let it go after five minutes suspended, keep one warm, and have
//! sessions run there first.

use crate::dev::{self, Auth, Children, call, ok, toml_str, write_private};
use crate::util;
use anyhow::{Context, Result, bail};
use serde_json::json;
use std::path::Path;
use std::process::{Child, Command};

/// The stand-in: Lambda MicroVMs' API.
pub(crate) const STANDIN: &str = "http://127.0.0.1:8792";

/// The stand-in's one image, which the dev runner's settings name.
const IMAGE_ARN: &str = "arn:aws:lambda:us-east-1:123456789012:microvm-image:fctl-sandbox";

/// Starts the stand-in, with its microVMs' homes and its log in `state`.
pub(crate) fn start(root: &Path, state: &Path, children: &mut Children) -> Result<()> {
    if !util::has("node") {
        bail!("node is not installed (Node.js 22 or newer runs the Lambda MicroVMs stand-in)");
    }
    if !cfg!(target_os = "linux") {
        bail!("--microvms runs fctl-agent microvm-serve, which is Linux only");
    }
    let bin = util::target_dir(root).join("debug");
    let standin = util::without_package_env(
        Command::new("node")
            .arg(root.join("xtask/lambda/standin.mjs"))
            .args(["--port", "8792", "--state"])
            .arg(state)
            .arg("--agent")
            .arg(bin.join("fctl-agent"))
            .arg("--claude")
            .arg(bin.join("fake-claude")),
    )
    .spawn()
    .context("starting the Lambda MicroVMs stand-in")?;
    children.0.push(("lambda stand-in", standin));
    Ok(())
}

/// Registers `dev-microvms`, gives it its settings, and starts its host.
pub(crate) fn host(root: &Path, state: &Path, token: &str) -> Result<Child> {
    let config = state.join("microvms-host");
    std::fs::create_dir_all(&config)?;
    let token_file = config.join("host-token");
    let id_file = config.join("runner-id");
    if !token_file.exists() {
        let res = call(
            "POST",
            "/runners",
            Some(&Auth::Bearer(token.to_owned())),
            Some(json!({ "name": "dev-microvms" })),
        )?;
        ok("registering the dev microVM runner", &res)?;
        let rt = res.1["token"].as_str().context("no runner token")?;
        let id = res.1["runner"]["id"].as_str().context("no runner id")?;
        write_private(&token_file, rt)?;
        std::fs::write(&id_file, id)?;
    }
    let id = std::fs::read_to_string(&id_file)?.trim().to_owned();
    let settings = json!({
        "settings": {
            "image": { "kind": "own", "arn": IMAGE_ARN },
            "memory_mb": 2048,
            "suspend_after_secs": 60,
            "terminate_after_minutes": 5,
            "warm": 1,
            "max_microvms": 10,
            "first": true
        }
    });
    let res = call(
        "PUT",
        &format!("/runners/{id}/microvms"),
        Some(&Auth::Bearer(token.to_owned())),
        Some(settings),
    )?;
    ok("setting the dev microVM runner's settings", &res)?;
    let bin = util::target_dir(root).join("debug");
    let toml = format!(
        "# Written by cargo xtask dev --microvms.\n\
         server = \"{api}\"\n\
         name = \"dev-microvms\"\n\
         driver = \"lambda\"\n\
         agent_bin = {agent}\n\
         data_dir = {data}\n\
         push_on_commit = false\n\
         auto_update = false\n\
         min_free_disk_gb = 1\n\
         # The stand-in's microVMs run as the developer, who isn't root.\n\
         agent_as_root = false\n\
         \n\
         [lambda]\n\
         region = \"us-east-1\"\n\
         endpoint = \"{STANDIN}\"\n",
        api = dev::api(),
        agent = toml_str(&bin.join("fctl-agent")),
        data = toml_str(&state.join("microvms-data")),
    );
    std::fs::write(config.join("host.toml"), toml)?;
    util::without_package_env(
        Command::new(bin.join("fctl"))
            .args(["host", "run"])
            .env("FCTL_CONFIG_DIR", &config)
            .env("FCTL_DATA_DIR", state.join("microvms-data"))
            .env(
                "RUST_LOG",
                std::env::var("RUST_LOG").unwrap_or_else(|_| "info".into()),
            ),
    )
    .spawn()
    .context("starting the dev microVM host")
}
