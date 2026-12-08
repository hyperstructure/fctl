//! The image a runner's microVMs run from: one of the account's own, as
//! its settings name it, or one fctl builds and keeps up to date
//! ([`MicrovmImage::Managed`]): from the sandbox image of the host's
//! version, with that version's fctl-agent, which `microvm-serve`s from the
//! image's `CMD`. The host uploads the archive Lambda builds it from (a
//! `Dockerfile` and fctl-agent) to the settings' `artifacts`, and has
//! Lambda build a version of the image for each fctl, size and
//! architecture; the version's description says which
//! ([`description`]). MicroVMs run from the last version that built
//! meanwhile.

use super::api::{
    self, Api, CloudWatch, CodeArtifact, CpuConfiguration, Hooks, ImageRequest, ImageVersion,
    Logging, Resources,
};
use super::zip;
use fctl_proto::microvm::{
    DEFAULT_IMAGE_NAME, HOOKS_PORT, MicrovmArch, MicrovmImage, MicrovmImageReport,
    MicrovmImageStatus, MicrovmSettings, microvm_size,
};
use std::collections::BTreeMap;

/// The `Dockerfile` of an image fctl builds: the sandbox image `from`,
/// with fctl-agent in `/opt/fctl/bin`, which runs `microvm-serve` as root
/// and the image's sessions as `user`.
pub fn dockerfile(from: &str, user: &str) -> String {
    format!(
        "# An fctl runner's AWS Lambda microVM image, which the runner's host\n\
         # builds (docs/architecture.md#aws-lambda-microvms): the sandbox image,\n\
         # and fctl-agent, which answers Lambda's lifecycle hooks and runs what\n\
         # the host asks, over WebSockets through the microVM's endpoint.\n\
         FROM {from}\n\
         USER root\n\
         COPY fctl-agent /opt/fctl/bin/fctl-agent\n\
         RUN chmod 755 /opt/fctl/bin/fctl-agent\n\
         ENV FCTL_SANDBOX_USER={user}\n\
         CMD [\"/opt/fctl/bin/fctl-agent\", \"microvm-serve\"]\n"
    )
}

/// The archive Lambda builds the image from.
pub fn artifact(from: &str, user: &str, agent: &[u8]) -> std::io::Result<Vec<u8>> {
    let dockerfile = dockerfile(from, user);
    zip::write(&[
        zip::Entry {
            name: "Dockerfile",
            mode: 0o644,
            data: dockerfile.as_bytes(),
        },
        zip::Entry {
            name: "fctl-agent",
            mode: 0o755,
            data: agent,
        },
    ])
}

/// The lifecycle hooks the image turns on, on [`HOOKS_PORT`]: `/ready`
/// and `/validate` as it builds, then each microVM's `/run`, `/suspend`,
/// `/resume` and `/terminate`.
pub fn hooks() -> Hooks {
    let enabled = |list: &[(&str, u32)]| {
        let mut hooks = BTreeMap::new();
        for (name, timeout) in list {
            hooks.insert((*name).to_owned(), serde_json::json!("ENABLED"));
            hooks.insert(
                format!("{name}TimeoutInSeconds"),
                serde_json::json!(timeout),
            );
        }
        hooks
    };
    Hooks {
        port: HOOKS_PORT,
        microvm_image_hooks: enabled(&[("ready", 120), ("validate", 60)]),
        microvm_hooks: enabled(&[
            ("run", 10),
            ("resume", 10),
            ("suspend", 30),
            ("terminate", 10),
        ]),
    }
}

/// What the image's version says it was built for: `fctl 0.40.0, 2048
/// MiB, arm64`.
pub fn description(fctl: &str, memory_mb: u32, arch: MicrovmArch) -> String {
    let arch = match arch {
        MicrovmArch::Arm64 => "arm64",
        MicrovmArch::X86_64 => "x86_64",
    };
    format!("fctl {fctl}, {memory_mb} MiB, {arch}")
}

/// The fctl a version was built for, from its [`description`].
pub fn built_for(description: &str) -> Option<&str> {
    description
        .strip_prefix("fctl ")?
        .split(',')
        .next()
        .map(str::trim)
        .filter(|v| !v.is_empty())
}

/// The image's name: the settings' own, or the ARN's last part.
pub fn name(image: &MicrovmImage) -> String {
    match image {
        MicrovmImage::Managed { name, .. } => name
            .clone()
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| DEFAULT_IMAGE_NAME.to_owned()),
        MicrovmImage::Own { arn, .. } => arn
            .rsplit_once(':')
            .map_or_else(|| arn.clone(), |(_, n)| n.to_owned()),
    }
}

/// What Lambda's image calls name the image by, its ARN (Lambda refuses a
/// name there: "Invalid ARN format"): an own image's, or the managed one's
/// in `region` of the account and partition of its build role. The name
/// when the build role's ARN names no account, for Lambda to refuse.
pub fn identifier(image: &MicrovmImage, region: &str) -> String {
    match image {
        MicrovmImage::Own { arn, .. } => arn.clone(),
        MicrovmImage::Managed { build_role_arn, .. } => {
            // arn:PARTITION:iam::ACCOUNT:role/NAME
            match build_role_arn.split(':').collect::<Vec<_>>()[..] {
                ["arn", partition, "iam", "", account, _]
                    if !partition.is_empty() && !account.is_empty() =>
                {
                    format!(
                        "arn:{partition}:lambda:{region}:{account}:microvm-image:{}",
                        name(image)
                    )
                }
                _ => name(image),
            }
        }
    }
}

/// The request that has Lambda build a version of the managed image.
pub struct Build<'a> {
    pub settings: &'a MicrovmSettings,
    pub fctl: &'a str,
    pub artifact_uri: String,
    pub build_role_arn: &'a str,
    pub base_image_arn: String,
    pub client_token: String,
    /// It exists: an update, not a create.
    pub update: bool,
}

pub fn request(b: &Build<'_>) -> ImageRequest {
    let arch = b.settings.arch.unwrap_or_default();
    ImageRequest {
        name: (!b.update).then(|| name(&b.settings.image)),
        client_token: b.client_token.clone(),
        base_image_arn: b.base_image_arn.clone(),
        build_role_arn: b.build_role_arn.to_owned(),
        description: description(b.fctl, b.settings.memory_mb, arch),
        code_artifact: CodeArtifact {
            uri: b.artifact_uri.clone(),
        },
        cpu_configurations: vec![CpuConfiguration {
            architecture: arch.api().to_owned(),
        }],
        resources: vec![Resources {
            minimum_memory_in_mi_b: b.settings.memory_mb,
        }],
        // fctl-agent runs as root, as a user of its own for the session,
        // and keeps itself from the OOM killer.
        additional_os_capabilities: vec!["ALL".into()],
        hooks: hooks(),
        environment_variables: BTreeMap::new(),
        kms_key_identifier: b.settings.kms_key_arn.clone(),
        logging: b.settings.log_group.clone().map(|g| Logging {
            cloud_watch: CloudWatch { log_group: g },
        }),
    }
}

/// Whether `version` is what the managed settings want, for this fctl.
pub fn current(version: &ImageVersion, settings: &MicrovmSettings, fctl: &str) -> bool {
    let arch = settings.arch.unwrap_or_default();
    version.description.as_deref() == Some(&description(fctl, settings.memory_mb, arch))
}

/// The report of an image's version that microVMs run.
pub fn report(
    arn: &str,
    version: Option<&ImageVersion>,
    status: MicrovmImageStatus,
    error: Option<String>,
    since: Option<i64>,
) -> MicrovmImageReport {
    let size = version.and_then(|v| v.memory_mb()).and_then(microvm_size);
    MicrovmImageReport {
        arn: arn.to_owned(),
        status,
        version: version.map(|v| v.image_version.clone()),
        fctl_version: version
            .and_then(|v| v.description.as_deref())
            .and_then(built_for)
            .map(str::to_owned),
        building: None,
        since,
        error,
        size,
        arch: version.and_then(|v| v.arch()).and_then(MicrovmArch::parse),
    }
}

/// The latest version of the image `id` names ([`identifier`]) that
/// microVMs run from, and the image.
pub async fn runnable(
    api: &Api,
    id: &str,
    pinned: Option<&str>,
) -> Result<(api::Image, Option<ImageVersion>), api::Error> {
    let image = api.image(id).await?;
    let version = match pinned.or(image.latest_active_image_version.as_deref()) {
        Some(v) => Some(api.image_version(id, v).await?),
        None => None,
    };
    Ok((image, version))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dockerfile_runs_microvm_serve_as_root_and_sessions_as_the_user() {
        let d = dockerfile("ghcr.io/hyperstructure/sandbox:0.40.0", "agent");
        assert!(d.contains("FROM ghcr.io/hyperstructure/sandbox:0.40.0\nUSER root\n"));
        assert!(d.ends_with("CMD [\"/opt/fctl/bin/fctl-agent\", \"microvm-serve\"]\n"));
        assert!(d.contains("ENV FCTL_SANDBOX_USER=agent"));
    }

    #[test]
    fn versions_say_what_they_were_built_for() {
        let d = description("0.40.0", 2048, MicrovmArch::Arm64);
        assert_eq!(d, "fctl 0.40.0, 2048 MiB, arm64");
        assert_eq!(built_for(&d), Some("0.40.0"));
        assert_eq!(built_for("built by hand"), None);
        let mut settings = fctl_domain::microvm::defaults(MicrovmImage::Managed {
            artifacts: "s3://acme/fctl".into(),
            build_role_arn: "arn:aws:iam::123456789012:role/b".into(),
            name: None,
        });
        let version = ImageVersion {
            description: Some(d),
            ..ImageVersion::default()
        };
        assert!(current(&version, &settings, "0.40.0"));
        assert!(!current(&version, &settings, "0.41.0"));
        settings.memory_mb = 4096;
        assert!(!current(&version, &settings, "0.40.0"));
        assert_eq!(name(&settings.image), "fctl-sandbox");
        assert_eq!(
            name(&MicrovmImage::Own {
                arn: "arn:aws:lambda:us-east-1:123456789012:microvm-image:agents".into(),
                version: None
            }),
            "agents"
        );
    }

    #[test]
    fn image_calls_name_the_image_by_its_arn() {
        let managed = |role: &str, name: Option<&str>| MicrovmImage::Managed {
            artifacts: "s3://acme/fctl".into(),
            build_role_arn: role.into(),
            name: name.map(str::to_owned),
        };
        assert_eq!(
            identifier(
                &managed(
                    "arn:aws:iam::123456789012:role/fctl-microvm-build",
                    Some("agents")
                ),
                "eu-north-1"
            ),
            "arn:aws:lambda:eu-north-1:123456789012:microvm-image:agents"
        );
        assert_eq!(
            identifier(
                &managed("arn:aws-cn:iam::123456789012:role/b", None),
                "cn-north-1"
            ),
            "arn:aws-cn:lambda:cn-north-1:123456789012:microvm-image:fctl-sandbox"
        );
        assert_eq!(identifier(&managed("b", Some("x")), "eu-north-1"), "x");
        let arn = "arn:aws:lambda:us-east-1:123456789012:microvm-image:agents";
        let own = MicrovmImage::Own {
            arn: arn.into(),
            version: None,
        };
        assert_eq!(identifier(&own, "eu-north-1"), arn);
    }

    #[test]
    fn the_image_turns_on_every_hook_with_a_timeout() -> serde_json::Result<()> {
        let hooks = serde_json::to_value(hooks())?;
        assert_eq!(hooks["port"], 9000);
        assert_eq!(hooks["microvmImageHooks"]["ready"], "ENABLED");
        assert_eq!(hooks["microvmImageHooks"]["readyTimeoutInSeconds"], 120);
        for hook in ["run", "resume", "suspend", "terminate"] {
            assert_eq!(hooks["microvmHooks"][hook], "ENABLED");
            assert!(hooks["microvmHooks"][format!("{hook}TimeoutInSeconds")].is_number());
        }
        Ok(())
    }
}
