//! AWS keys and regions for what the host asks of AWS itself, beside its
//! sessions' snapshots in a bucket of its own ([`crate::s3`]): the microVMs
//! of the `lambda` driver ([`crate::driver::lambda`]). The keys are the
//! machine's, where AWS's own tools look for them (the `AWS_*` variables,
//! a web identity, a container's credentials, the instance's role), or a
//! role's that those may assume (`[lambda] role_arn` in host.toml).

use fctl_client::http::HttpClient;
use fctl_domain::sigv4::{self, Credentials};
use http::Method;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How long keys are used before they are asked for again: every source
/// makes new ones at least 5 minutes before the old expire, and a role's
/// last an hour.
const KEYS_FOR: Duration = Duration::from_secs(5 * 60);

/// The domain AWS's endpoints are under in `region`'s partition.
pub fn dns_suffix(region: &str) -> &'static str {
    if region.starts_with("cn-") {
        "amazonaws.com.cn"
    } else {
        "amazonaws.com"
    }
}

/// `region`'s partition, as ARNs say it.
pub fn partition(region: &str) -> &'static str {
    if region.starts_with("cn-") {
        "aws-cn"
    } else if region.starts_with("us-gov-") {
        "aws-us-gov"
    } else {
        "aws"
    }
}

/// The region to work in: `configured`, else the `AWS_*` variables', else
/// the machine's own on EC2, else `us-east-1`.
pub async fn region(configured: Option<&str>) -> String {
    if let Some(r) = configured.map(str::trim).filter(|r| !r.is_empty()) {
        return r.to_owned();
    }
    if let Some(r) = crate::s3::env_region() {
        return r;
    }
    crate::s3::imds_region()
        .await
        .unwrap_or_else(|| "us-east-1".into())
}

/// A role the machine's keys assume, for what the host does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Role {
    pub arn: String,
    /// What its trust policy may ask for (`sts:ExternalId`).
    pub external_id: Option<String>,
}

/// Where keys come from, kept for a while once had.
pub struct Keys {
    region: String,
    role: Option<Role>,
    http: HttpClient,
    cached: Mutex<Option<(Credentials, Instant)>>,
}

impl std::fmt::Debug for Keys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Keys")
            .field("region", &self.region)
            .field("role", &self.role)
            .finish_non_exhaustive()
    }
}

impl Keys {
    pub fn new(region: &str, role: Option<Role>) -> Self {
        Self {
            region: region.to_owned(),
            role,
            http: HttpClient::new(Duration::from_secs(30)),
            cached: Mutex::new(None),
        }
    }

    /// Keys given as they are, for tests and stand-ins.
    pub fn fixed(region: &str, creds: Credentials) -> Self {
        let keys = Self::new(region, None);
        if let Ok(mut c) = keys.cached.lock() {
            *c = Some((creds, Instant::now() + Duration::from_secs(365 * 86_400)));
        }
        keys
    }

    pub fn region(&self) -> &str {
        &self.region
    }

    /// The keys to sign with now.
    pub async fn get(&self) -> Result<Credentials, String> {
        if let Ok(cached) = self.cached.lock()
            && let Some((creds, at)) = cached.as_ref()
            && (at.elapsed() < KEYS_FOR || *at > Instant::now())
        {
            return Ok(creds.clone());
        }
        let machine = crate::s3::machine_credentials(&self.http, &self.region).await?;
        let creds = match &self.role {
            Some(role) => assume_role(&self.http, &self.region, &machine, role).await?,
            None => machine,
        };
        if let Ok(mut cached) = self.cached.lock() {
            *cached = Some((creds.clone(), Instant::now()));
        }
        Ok(creds)
    }

    /// Forgets the keys it had: AWS refused them.
    pub fn forget(&self) {
        if let Ok(mut cached) = self.cached.lock()
            && cached.as_ref().is_some_and(|(_, at)| *at <= Instant::now())
        {
            *cached = None;
        }
    }
}

/// The form of an `AssumeRole` request to STS.
pub fn assume_role_form(role: &Role, session: &str) -> String {
    let mut pairs = vec![
        ("Action", "AssumeRole"),
        ("DurationSeconds", "3600"),
        ("RoleArn", role.arn.as_str()),
        ("RoleSessionName", session),
        ("Version", "2011-06-15"),
    ];
    if let Some(id) = &role.external_id {
        pairs.push(("ExternalId", id.as_str()));
    }
    pairs
        .iter()
        .map(|(k, v)| format!("{k}={}", sigv4::encode(v, false)))
        .collect::<Vec<_>>()
        .join("&")
}

/// Has STS give `base`'s keys `role`'s, for an hour.
async fn assume_role(
    http: &HttpClient,
    region: &str,
    base: &Credentials,
    role: &Role,
) -> Result<Credentials, String> {
    let host = format!("sts.{region}.{}", dns_suffix(region));
    let body = assume_role_form(role, "fctl-host");
    let content_type = "application/x-www-form-urlencoded; charset=utf-8";
    let signed = sigv4::sign(
        &sigv4::Request {
            method: "POST",
            host: &host,
            path: "/",
            query: &[],
            headers: &[("content-type", content_type)],
            payload_sha256: &sigv4::sha256_hex(body.as_bytes()),
        },
        base,
        region,
        "sts",
        crate::expiry::now_ms(),
    );
    let mut headers: Vec<(&str, &str)> = signed
        .iter()
        .map(|(n, v)| (n.as_str(), v.as_str()))
        .collect();
    headers.push(("content-type", content_type));
    headers.push(("accept", "text/xml"));
    let (status, _, answer) = http
        .send_with(
            Method::POST,
            &format!("https://{host}/"),
            &headers,
            Some(body.into_bytes().into()),
        )
        .await
        .map_err(|e| format!("asking STS for {}'s keys: {e}", role.arn))?;
    if !status.is_success() {
        let code = crate::s3::xml_text(&answer, "Code").unwrap_or_else(|| status.to_string());
        let message = crate::s3::xml_text(&answer, "Message").unwrap_or_default();
        return Err(format!(
            "STS wouldn't let this machine assume {}: {code} {message}",
            role.arn
        )
        .trim()
        .to_owned());
    }
    crate::s3::keys_from_xml(&answer).ok_or_else(|| "STS answered with no keys".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partitions_and_their_domains_follow_the_region() {
        assert_eq!(dns_suffix("us-east-1"), "amazonaws.com");
        assert_eq!(dns_suffix("cn-north-1"), "amazonaws.com.cn");
        assert_eq!(partition("cn-northwest-1"), "aws-cn");
        assert_eq!(partition("us-gov-west-1"), "aws-us-gov");
        assert_eq!(partition("eu-north-1"), "aws");
    }

    #[test]
    fn assuming_a_role_asks_for_it_by_its_arn_and_external_id() {
        let form = assume_role_form(
            &Role {
                arn: "arn:aws:iam::123456789012:role/fctl-microvms".into(),
                external_id: Some("acme fctl".into()),
            },
            "fctl-host",
        );
        assert_eq!(
            form,
            "Action=AssumeRole&DurationSeconds=3600&RoleArn=arn%3Aaws%3Aiam%3A%3A123456789012%3Arole%2Ffctl-microvms&RoleSessionName=fctl-host&Version=2011-06-15&ExternalId=acme%20fctl"
        );
    }

    #[tokio::test]
    async fn fixed_keys_stay() -> Result<(), String> {
        let creds = Credentials {
            access_key_id: "AKID".into(),
            secret_access_key: "secret".into(),
            session_token: None,
        };
        let keys = Keys::fixed("us-east-1", creds.clone());
        assert_eq!(keys.get().await?, creds);
        keys.forget();
        assert_eq!(keys.get().await?, creds);
        Ok(())
    }
}
