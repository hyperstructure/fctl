//! AWS Lambda MicroVMs' API (`lambda-microvms`, version 2025-09-09): REST
//! with JSON bodies on Lambda's regional endpoint, signed with SigV4 for
//! the `lambda` service ([`fctl_domain::sigv4`]), as the AWS SDKs send it.
//! Only what the driver uses: microVMs (run, get, list, suspend, resume,
//! terminate, auth tokens) and images (get, versions, create, update).
//!
//! Paths name microVMs by id, and images by ARN, which Lambda takes there
//! (not a name) escaped once, as the AWS SDKs send it: SigV4 escapes the
//! path again for the canonical request, as Lambda checks it.

use crate::aws::Keys;
use fctl_client::http::HttpClient;
use fctl_domain::sigv4;
use http::Method;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

pub const VERSION: &str = "2025-09-09";

/// How many times a request goes in all while AWS asks to try again
/// (throttling, a 5xx, no capacity just now).
pub(crate) const TRIES: u32 = 4;

/// What AWS answered instead of what was asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    /// The HTTP status, 0 when AWS didn't answer.
    pub status: u16,
    /// `ServiceQuotaExceededException`, …; `Unreachable` when AWS didn't
    /// answer.
    pub code: String,
    pub message: String,
    pub retry_after: Option<u64>,
    /// With no answer: the request may have reached Lambda (it timed out,
    /// or the connection broke once made), rather than never left.
    pub reached: bool,
    /// An earlier try of the same call may have been carried out: a later
    /// throttle doesn't undo a microVM an earlier try started.
    pub before: bool,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let code = self.code.trim_end_matches("Exception");
        match self.message.is_empty() {
            true => write!(f, "{code}"),
            false => write!(f, "{code}: {}", self.message),
        }
    }
}

impl std::error::Error for Error {}

impl Error {
    fn unreachable(e: impl std::fmt::Display) -> Self {
        Self {
            status: 0,
            code: "Unreachable".into(),
            message: e.to_string(),
            retry_after: None,
            reached: false,
            before: false,
        }
    }

    /// A transport error, which says whether the request may have reached
    /// Lambda: a timeout or a connection that broke may have; one that
    /// never connected, or found no address, didn't.
    fn of_transport(e: &fctl_client::http::Error) -> Self {
        let reached = match e {
            fctl_client::http::Error::Timeout(_) => true,
            fctl_client::http::Error::Network { message, .. } => {
                !(message.contains("(Connect)") || message.contains("dns error"))
            }
            _ => false,
        };
        Self {
            reached,
            ..Self::unreachable(e)
        }
    }

    /// Whether Lambda may have done what was asked though it said it
    /// failed or said nothing: no answer to a request that may have reached
    /// it, or a failure within it (a 5xx). A throttle, no capacity, a
    /// refusal or a request that never left did nothing.
    pub fn may_have_happened(&self) -> bool {
        self.before
            || match self.status {
                0 => self.reached,
                // Carried out, though its answer didn't read.
                200..=299 => true,
                s if s >= 500 => !matches!(
                    self.code.as_str(),
                    "ThrottlingException"
                        | "InsufficientCapacityException"
                        | "ServiceUnavailableException"
                        | "TooManyRequestsException"
                ),
                _ => false,
            }
    }

    pub fn not_found(&self) -> bool {
        self.status == 404 || self.code == "ResourceNotFoundException"
    }

    /// A request in a state that takes none: suspending one that is
    /// suspended, say.
    pub fn conflict(&self) -> bool {
        self.status == 409 || self.code == "ConflictException"
    }

    /// Whether trying again later may work.
    pub fn transient(&self) -> bool {
        self.status == 0
            || self.status == 429
            || self.status >= 500
            || matches!(
                self.code.as_str(),
                "ThrottlingException" | "InternalServerException" | "InsufficientCapacityException"
            )
    }

    /// Lambda refused the request itself as one it would never carry out:
    /// asked again, the same request never ran before either.
    pub fn invalid_request(&self) -> bool {
        self.status == 400
            && matches!(
                self.code.as_str(),
                "ValidationException"
                    | "InvalidParameterValueException"
                    | "InvalidRequestContentException"
                    | "SerializationException"
            )
    }

    /// What kind of trouble it is, as [`fctl_proto::microvm::MicrovmProblem::kind`]
    /// says.
    pub fn kind(&self) -> &'static str {
        match self.code.as_str() {
            "AccessDeniedException"
            | "UnrecognizedClientException"
            | "InvalidSignatureException"
            | "ExpiredTokenException" => "access",
            "ServiceQuotaExceededException" => "quota",
            "InsufficientCapacityException" => "capacity",
            "ThrottlingException" | "TooManyRequestsException" => "throttled",
            "ValidationException" | "ResourceNotFoundException" => "settings",
            "Credentials" => "credentials",
            "Unreachable" => "unreachable",
            _ if self.status == 403 => "access",
            _ => "other",
        }
    }
}

/// A microVM, as `RunMicrovm` and `GetMicrovm` answer.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Microvm {
    pub microvm_id: String,
    /// `PENDING`, `RUNNING`, `SUSPENDING`, `SUSPENDED`, `TERMINATING`,
    /// `TERMINATED`.
    pub state: String,
    #[serde(default)]
    pub endpoint: Option<String>,
    #[serde(default)]
    pub image_arn: Option<String>,
    #[serde(default)]
    pub image_version: Option<String>,
    /// Seconds since the epoch.
    #[serde(default)]
    pub started_at: Option<f64>,
    #[serde(default)]
    pub state_reason: Option<String>,
    #[serde(default)]
    pub maximum_duration_in_seconds: Option<u32>,
}

impl Microvm {
    pub fn started_at_ms(&self) -> Option<i64> {
        self.started_at.map(|s| (s * 1000.0) as i64)
    }

    pub fn gone(&self) -> bool {
        matches!(self.state.as_str(), "TERMINATING" | "TERMINATED")
    }
}

/// A microVM, as `ListMicrovms` lists it.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MicrovmItem {
    pub microvm_id: String,
    pub state: String,
    #[serde(default)]
    pub image_version: Option<String>,
    #[serde(default)]
    pub started_at: Option<f64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page<T> {
    items: Vec<T>,
    #[serde(default)]
    next_token: Option<String>,
}

/// Lambda's idle policy for a microVM.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IdlePolicy {
    pub auto_resume_enabled: bool,
    pub max_idle_duration_seconds: u32,
    pub suspended_duration_seconds: u32,
}

/// `{"cloudWatch": {"logGroup": …}}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Logging {
    pub cloud_watch: CloudWatch,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudWatch {
    pub log_group: String,
}

/// What `RunMicrovm` takes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunRequest {
    pub client_token: String,
    pub image_identifier: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub execution_role_arn: Option<String>,
    pub idle_policy: IdlePolicy,
    pub ingress_network_connectors: Vec<String>,
    pub egress_network_connectors: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kms_key_identifier: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logging: Option<Logging>,
    pub maximum_duration_in_seconds: u32,
    pub run_hook_payload: String,
}

/// A microVM image, as `GetMicrovmImage` answers.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Image {
    pub image_arn: String,
    #[serde(default)]
    pub name: String,
    /// `CREATING`, `CREATED`, `CREATE_FAILED`, `UPDATING`, `UPDATED`, …
    pub state: String,
    #[serde(default)]
    pub latest_active_image_version: Option<String>,
    #[serde(default)]
    pub latest_failed_image_version: Option<String>,
    /// From `CreateMicrovmImage` and `UpdateMicrovmImage`: the version it
    /// builds.
    #[serde(default)]
    pub image_version: Option<String>,
}

/// A version of an image.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageVersion {
    #[serde(default)]
    pub image_arn: String,
    pub image_version: String,
    /// `PENDING`, `IN_PROGRESS`, `SUCCESSFUL`, `FAILED`, …
    pub state: String,
    /// `ACTIVE` or `INACTIVE`.
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub state_reason: Option<String>,
    #[serde(default)]
    pub resources: Vec<Resources>,
    #[serde(default)]
    pub cpu_configurations: Vec<CpuConfiguration>,
    #[serde(default)]
    pub created_at: Option<f64>,
}

impl ImageVersion {
    /// Whether microVMs run from it.
    pub fn runs(&self) -> bool {
        self.state == "SUCCESSFUL" && self.status.as_deref().unwrap_or("ACTIVE") == "ACTIVE"
    }

    pub fn memory_mb(&self) -> Option<u32> {
        self.resources.first().map(|r| r.minimum_memory_in_mi_b)
    }

    pub fn arch(&self) -> Option<&str> {
        self.cpu_configurations
            .first()
            .map(|c| c.architecture.as_str())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Resources {
    #[serde(rename = "minimumMemoryInMiB")]
    pub minimum_memory_in_mi_b: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CpuConfiguration {
    pub architecture: String,
}

/// Lambda's lifecycle hooks, as an image enables them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Hooks {
    pub port: u16,
    pub microvm_image_hooks: BTreeMap<String, serde_json::Value>,
    pub microvm_hooks: BTreeMap<String, serde_json::Value>,
}

/// What `CreateMicrovmImage` and `UpdateMicrovmImage` take.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageRequest {
    /// Absent from an update, whose path names the image.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub client_token: String,
    pub base_image_arn: String,
    pub build_role_arn: String,
    pub description: String,
    pub code_artifact: CodeArtifact,
    pub cpu_configurations: Vec<CpuConfiguration>,
    pub resources: Vec<Resources>,
    pub additional_os_capabilities: Vec<String>,
    pub hooks: Hooks,
    pub environment_variables: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kms_key_identifier: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logging: Option<Logging>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CodeArtifact {
    pub uri: String,
}

/// The API of one region, or of a stand-in for it.
pub struct Api {
    http: HttpClient,
    keys: Arc<Keys>,
    region: String,
    /// `https://lambda.<region>.amazonaws.com`, or a stand-in's.
    base: String,
    /// The host it signs requests for.
    host: String,
    /// How long the second try waits; each after it three times as long.
    first_wait: Duration,
}

impl std::fmt::Debug for Api {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Api")
            .field("region", &self.region)
            .field("base", &self.base)
            .finish_non_exhaustive()
    }
}

impl Api {
    /// The API in `keys`' region, at AWS's endpoint unless `endpoint`
    /// (`http://127.0.0.1:8792`, a stand-in's) says another.
    pub fn new(keys: Arc<Keys>, endpoint: Option<&str>) -> Result<Self, String> {
        let region = keys.region().to_owned();
        let base = match endpoint {
            Some(e) => e.trim_end_matches('/').to_owned(),
            None => format!(
                "https://lambda.{region}.{}",
                crate::aws::dns_suffix(&region)
            ),
        };
        let url = url::Url::parse(&base).map_err(|e| format!("the Lambda endpoint {base}: {e}"))?;
        let host = match (url.host_str(), url.port()) {
            (Some(h), Some(p)) => format!("{h}:{p}"),
            (Some(h), None) => h.to_owned(),
            (None, _) => return Err(format!("the Lambda endpoint {base} has no host")),
        };
        Ok(Self {
            http: HttpClient::new(Duration::from_secs(60)),
            keys,
            region,
            base,
            host,
            first_wait: Duration::from_millis(500),
        })
    }

    /// The same, trying again sooner: for tests.
    #[cfg(test)]
    pub fn with_first_wait(mut self, wait: Duration) -> Self {
        self.first_wait = wait;
        self
    }

    /// The keys it signs with, for what else the host asks of AWS as it
    /// does: the image's archive in S3.
    pub fn keys(&self) -> Arc<Keys> {
        self.keys.clone()
    }

    pub fn region(&self) -> &str {
        &self.region
    }

    async fn call<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        body: Option<&serde_json::Value>,
    ) -> Result<T, Error> {
        let body = body.map(|b| b.to_string()).unwrap_or_default();
        let mut wait = self.first_wait;
        let mut tries = 1;
        // Whether a try so far may have been carried out.
        let mut before = false;
        loop {
            let answer = self.send(method.clone(), path, query, &body).await;
            match answer {
                Ok(bytes) => {
                    let bytes = if bytes.is_empty() {
                        &b"{}"[..]
                    } else {
                        &bytes[..]
                    };
                    return serde_json::from_slice(bytes).map_err(|e| Error {
                        status: 200,
                        code: "Decode".into(),
                        message: format!("reading Lambda's answer: {e}"),
                        retry_after: None,
                        reached: true,
                        before,
                    });
                }
                Err(e) if e.transient() && tries < TRIES => {
                    before |= e.may_have_happened();
                    let after = e.retry_after.map(Duration::from_secs).unwrap_or(wait);
                    tracing::debug!("{method} {path}: {e}; again in {after:?}");
                    tokio::time::sleep(after.min(Duration::from_secs(20))).await;
                    wait *= 3;
                    tries += 1;
                }
                Err(mut e) => {
                    if e.kind() == "access" {
                        self.keys.forget();
                    }
                    e.before |= before;
                    return Err(e);
                }
            }
        }
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        body: &str,
    ) -> Result<bytes::Bytes, Error> {
        let creds = self.keys.get().await.map_err(|e| Error {
            status: 0,
            code: "Credentials".into(),
            message: e,
            retry_after: None,
            reached: false,
            before: false,
        })?;
        let content_type = "application/json";
        let sha = sigv4::sha256_hex(body.as_bytes());
        let signed = sigv4::sign(
            &sigv4::Request {
                method: method.as_str(),
                host: &self.host,
                path,
                query,
                headers: &[("content-type", content_type)],
                payload_sha256: &sha,
            },
            &creds,
            &self.region,
            "lambda",
            crate::expiry::now_ms(),
        );
        let mut headers: Vec<(&str, &str)> = signed
            .iter()
            .map(|(n, v)| (n.as_str(), v.as_str()))
            .collect();
        headers.push(("content-type", content_type));
        let query = query
            .iter()
            .map(|(k, v)| format!("{}={}", sigv4::encode(k, false), sigv4::encode(v, false)))
            .collect::<Vec<_>>()
            .join("&");
        let url = format!(
            "{}{path}{}{query}",
            self.base,
            if query.is_empty() { "" } else { "?" }
        );
        let body = match method {
            Method::GET | Method::DELETE if body.is_empty() => None,
            _ => Some(bytes::Bytes::from(body.to_owned())),
        };
        let (status, headers, answer) = self
            .http
            .send_with(method, &url, &headers, body)
            .await
            .map_err(|e| Error::of_transport(&e))?;
        if status.is_success() {
            return Ok(answer);
        }
        Err(error_of(status.as_u16(), &headers, &answer))
    }

    /// Runs a microVM.
    pub async fn run(&self, req: &RunRequest) -> Result<Microvm, Error> {
        let body = serde_json::to_value(req).map_err(Error::unreachable)?;
        self.call(
            Method::POST,
            &format!("/{VERSION}/microvms"),
            &[],
            Some(&body),
        )
        .await
    }

    pub async fn get(&self, id: &str) -> Result<Microvm, Error> {
        self.call(Method::GET, &format!("/{VERSION}/microvms/{id}"), &[], None)
            .await
    }

    pub async fn suspend(&self, id: &str) -> Result<(), Error> {
        let empty = serde_json::json!({});
        self.call::<serde_json::Value>(
            Method::POST,
            &format!("/{VERSION}/microvms/{id}/suspend"),
            &[],
            Some(&empty),
        )
        .await
        .map(drop)
    }

    pub async fn resume(&self, id: &str) -> Result<(), Error> {
        let empty = serde_json::json!({});
        self.call::<serde_json::Value>(
            Method::POST,
            &format!("/{VERSION}/microvms/{id}/resume"),
            &[],
            Some(&empty),
        )
        .await
        .map(drop)
    }

    pub async fn terminate(&self, id: &str) -> Result<(), Error> {
        self.call::<serde_json::Value>(
            Method::DELETE,
            &format!("/{VERSION}/microvms/{id}"),
            &[],
            None,
        )
        .await
        .map(drop)
    }

    /// A token for the microVM's endpoint, to `port` alone, for `minutes`
    /// (60 at most): `X-aws-proxy-auth`'s value.
    pub async fn token(&self, id: &str, port: u16, minutes: u32) -> Result<String, Error> {
        let body = serde_json::json!({
            "expirationInMinutes": minutes.clamp(1, 60),
            "allowedPorts": [{ "port": port }],
        });
        let answer: serde_json::Value = self
            .call(
                Method::POST,
                &format!("/{VERSION}/microvms/{id}/auth-token"),
                &[],
                Some(&body),
            )
            .await?;
        answer
            .get("authToken")
            .and_then(|t| t.get("X-aws-proxy-auth"))
            .and_then(|t| t.as_str())
            .map(str::to_owned)
            .ok_or_else(|| Error {
                status: 200,
                code: "Decode".into(),
                message: "Lambda's answer had no X-aws-proxy-auth token".into(),
                retry_after: None,
                reached: false,
                before: false,
            })
    }

    /// The account's microVMs of `image` (an ARN or name), every page.
    pub async fn list(&self, image: &str) -> Result<Vec<MicrovmItem>, Error> {
        let mut items = Vec::new();
        let mut next: Option<String> = None;
        for _ in 0..100 {
            let mut query = vec![("imageIdentifier", image), ("maxResults", "50")];
            if let Some(t) = next.as_deref() {
                query.push(("nextToken", t));
            }
            let page: Page<MicrovmItem> = self
                .call(Method::GET, &format!("/{VERSION}/microvms"), &query, None)
                .await?;
            items.extend(page.items);
            match page.next_token.filter(|t| !t.is_empty()) {
                Some(t) => next = Some(t),
                None => break,
            }
        }
        Ok(items)
    }

    /// Whether the keys may list the account's microVMs: one, of any image.
    pub async fn reachable(&self) -> Result<(), Error> {
        self.call::<serde_json::Value>(
            Method::GET,
            &format!("/{VERSION}/microvms"),
            &[("maxResults", "1")],
            None,
        )
        .await
        .map(drop)
    }

    /// An image, by its ARN.
    pub async fn image(&self, id: &str) -> Result<Image, Error> {
        self.call(
            Method::GET,
            &format!("/{VERSION}/microvm-images/{}", sigv4::encode(id, false)),
            &[],
            None,
        )
        .await
    }

    pub async fn image_version(&self, id: &str, version: &str) -> Result<ImageVersion, Error> {
        self.call(
            Method::GET,
            &format!(
                "/{VERSION}/microvm-images/{}/versions/{}",
                sigv4::encode(id, false),
                sigv4::encode(version, false)
            ),
            &[],
            None,
        )
        .await
    }

    pub async fn create_image(&self, req: &ImageRequest) -> Result<Image, Error> {
        let body = serde_json::to_value(req).map_err(Error::unreachable)?;
        self.call(
            Method::POST,
            &format!("/{VERSION}/microvm-images"),
            &[],
            Some(&body),
        )
        .await
    }

    pub async fn update_image(&self, id: &str, req: &ImageRequest) -> Result<Image, Error> {
        let body = serde_json::to_value(req).map_err(Error::unreachable)?;
        self.call(
            Method::PUT,
            &format!("/{VERSION}/microvm-images/{}", sigv4::encode(id, false)),
            &[],
            Some(&body),
        )
        .await
    }
}

/// An error answer: its type from `x-amzn-ErrorType` (before any `:`), or
/// the body's `__type`, and its message.
fn error_of(status: u16, headers: &http::HeaderMap, body: &[u8]) -> Error {
    let v: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
    let header = headers
        .get("x-amzn-errortype")
        .and_then(|h| h.to_str().ok())
        .map(|t| t.split(':').next().unwrap_or(t).to_owned());
    let code = header
        .or_else(|| {
            v.get("__type")
                .and_then(|t| t.as_str())
                .map(|t| t.rsplit('#').next().unwrap_or(t).to_owned())
        })
        .unwrap_or_else(|| format!("HTTP {status}"));
    let message = ["message", "Message"]
        .iter()
        .find_map(|k| v.get(*k).and_then(|m| m.as_str()))
        .unwrap_or_default()
        .to_owned();
    let retry_after = headers
        .get("retry-after")
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.trim().parse().ok());
    Error {
        status,
        code,
        message,
        retry_after,
        reached: true,
        before: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_read_their_type_from_the_header_or_the_body() {
        let mut headers = http::HeaderMap::new();
        headers.insert(
            "x-amzn-errortype",
            http::HeaderValue::from_static(
                "ServiceQuotaExceededException:http://internal.amazon.com/coral/",
            ),
        );
        let e = error_of(402, &headers, br#"{"message":"Memory quota reached"}"#);
        assert_eq!(e.code, "ServiceQuotaExceededException");
        assert_eq!(e.kind(), "quota");
        assert!(!e.transient());
        assert_eq!(e.to_string(), "ServiceQuotaExceeded: Memory quota reached");
        let mut headers = http::HeaderMap::new();
        headers.insert("retry-after", http::HeaderValue::from_static("3"));
        let e = error_of(
            429,
            &headers,
            br#"{"__type":"com.amazonaws#ThrottlingException","Message":"Slow down"}"#,
        );
        assert_eq!(e.code, "ThrottlingException");
        assert_eq!(e.retry_after, Some(3));
        assert!(e.transient());
        let e = error_of(404, &http::HeaderMap::new(), b"");
        assert!(e.not_found());
        assert_eq!(e.code, "HTTP 404");
        let e = error_of(403, &http::HeaderMap::new(), b"{}");
        assert_eq!(e.kind(), "access");
    }

    #[test]
    fn only_a_request_lambda_may_have_carried_out_counts_as_happened() {
        let of = |status, code: &str| {
            error_of(
                status,
                &http::HeaderMap::new(),
                format!(r#"{{"__type":"{code}"}}"#).as_bytes(),
            )
        };
        assert!(of(500, "InternalServerException").may_have_happened());
        assert!(of(502, "").may_have_happened());
        assert!(!of(429, "ThrottlingException").may_have_happened());
        assert!(!of(500, "InsufficientCapacityException").may_have_happened());
        assert!(!of(503, "ServiceUnavailableException").may_have_happened());
        assert!(!of(400, "ValidationException").may_have_happened());
        assert!(!of(402, "ServiceQuotaExceededException").may_have_happened());
    }

    fn api(url: &str) -> Result<Api, String> {
        let keys = Keys::fixed(
            "us-east-1",
            sigv4::Credentials {
                access_key_id: "AKIDTEST".into(),
                secret_access_key: "test".into(),
                session_token: None,
            },
        );
        Ok(Api::new(Arc::new(keys), Some(url))?.with_first_wait(Duration::from_millis(1)))
    }

    /// A request that never connected did nothing; one whose connection
    /// broke as it waited for its answer may have.
    #[tokio::test]
    async fn requests_say_whether_they_may_have_reached_lambda() -> anyhow::Result<()> {
        let closed = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        let refused = api(&format!("http://{closed}"))
            .map_err(anyhow::Error::msg)?
            .get("mvm-1")
            .await
            .err()
            .ok_or_else(|| anyhow::anyhow!("nothing answers there"))?;
        assert!(!refused.may_have_happened(), "{refused:?}");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        tokio::spawn(async move {
            use tokio::io::AsyncReadExt;
            while let Ok((mut conn, _)) = listener.accept().await {
                // Takes the request, and hangs up without an answer.
                let mut buf = [0u8; 4096];
                let _ = conn.read(&mut buf).await;
                drop(conn);
            }
        });
        let broke = api(&url)
            .map_err(anyhow::Error::msg)?
            .get("mvm-1")
            .await
            .err()
            .ok_or_else(|| anyhow::anyhow!("no answer came"))?;
        assert!(broke.may_have_happened(), "{broke:?}");
        Ok(())
    }

    /// Answers each request in turn with `answers`, hanging up without one
    /// where it says `None`, and the last one again once they run out.
    async fn answering(
        answers: Vec<Option<(&'static str, &'static str)>>,
    ) -> anyhow::Result<String> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        tokio::spawn(async move {
            let mut n = 0;
            while let Ok((mut conn, _)) = listener.accept().await {
                let mut buf = [0u8; 8192];
                let _ = conn.read(&mut buf).await;
                let answer = answers.get(n).or(answers.last()).cloned().flatten();
                n += 1;
                let Some((status, body)) = answer else {
                    drop(conn);
                    continue;
                };
                let text = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = conn.write_all(text.as_bytes()).await;
                let _ = conn.shutdown().await;
            }
        });
        Ok(url)
    }

    /// A throttle on a later try doesn't undo what an earlier try may have
    /// started, and an answer that doesn't read was carried out still.
    #[tokio::test]
    async fn a_run_remembers_what_its_earlier_tries_may_have_done() -> anyhow::Result<()> {
        let throttled = (
            "429 Too Many Requests",
            r#"{"__type":"ThrottlingException"}"#,
        );
        let url = answering(vec![None, Some(throttled)]).await?;
        let e = api(&url)
            .map_err(anyhow::Error::msg)?
            .get("mvm-1")
            .await
            .err()
            .ok_or_else(|| anyhow::anyhow!("it was throttled"))?;
        assert_eq!(e.status, 429);
        assert!(e.may_have_happened(), "{e:?}");
        let url = answering(vec![Some(throttled)]).await?;
        let e = api(&url)
            .map_err(anyhow::Error::msg)?
            .get("mvm-1")
            .await
            .err()
            .ok_or_else(|| anyhow::anyhow!("it was throttled"))?;
        assert!(!e.may_have_happened(), "{e:?}");
        let url = answering(vec![Some(("200 OK", "not what Lambda writes"))]).await?;
        let e = api(&url)
            .map_err(anyhow::Error::msg)?
            .get("mvm-1")
            .await
            .err()
            .ok_or_else(|| anyhow::anyhow!("its answer doesn't read"))?;
        assert_eq!(e.code, "Decode");
        assert!(e.may_have_happened(), "{e:?}");
        Ok(())
    }

    /// Lambda takes an image's ARN in its path, escaped once as the AWS SDKs
    /// send it, and refuses its name ("Invalid ARN format").
    #[tokio::test]
    async fn image_paths_carry_the_arn_escaped() -> anyhow::Result<()> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Ok((mut conn, _)) = listener.accept().await {
                let mut buf = [0u8; 8192];
                let n = conn.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]);
                let _ = tx.send(head.lines().next().unwrap_or_default().to_owned());
                let body = r#"{"imageArn":"a","imageVersion":"1","state":"SUCCESSFUL"}"#;
                let text = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = conn.write_all(text.as_bytes()).await;
                let _ = conn.shutdown().await;
            }
        });
        let api = api(&url).map_err(anyhow::Error::msg)?;
        let arn = "arn:aws:lambda:us-east-1:123456789012:microvm-image:fctl-sandbox";
        let escaped =
            "arn%3Aaws%3Alambda%3Aus-east-1%3A123456789012%3Amicrovm-image%3Afctl-sandbox";
        api.image(arn).await?;
        api.image_version(arn, "3").await?;
        let mut lines = Vec::new();
        for _ in 0..2 {
            lines.push(rx.recv().await.unwrap_or_default());
        }
        assert_eq!(
            lines,
            [
                format!("GET /{VERSION}/microvm-images/{escaped} HTTP/1.1"),
                format!("GET /{VERSION}/microvm-images/{escaped}/versions/3 HTTP/1.1"),
            ]
        );
        Ok(())
    }

    #[test]
    fn requests_and_answers_are_as_lambda_writes_them() -> serde_json::Result<()> {
        let req = RunRequest {
            client_token: "fctl-1".into(),
            image_identifier: "arn:aws:lambda:us-east-1:123456789012:microvm-image:fctl-sandbox"
                .into(),
            image_version: Some("2.0".into()),
            execution_role_arn: None,
            idle_policy: IdlePolicy {
                auto_resume_enabled: false,
                max_idle_duration_seconds: 28_800,
                suspended_duration_seconds: 4_200,
            },
            ingress_network_connectors: vec!["in".into()],
            egress_network_connectors: vec!["out".into()],
            kms_key_identifier: None,
            logging: None,
            maximum_duration_in_seconds: 28_800,
            run_hook_payload: "{}".into(),
        };
        let json = serde_json::to_value(&req)?;
        assert_eq!(json["idlePolicy"]["suspendedDurationSeconds"], 4_200);
        assert_eq!(json["ingressNetworkConnectors"][0], "in");
        assert!(json.get("executionRoleArn").is_none());
        let vm: Microvm = serde_json::from_value(serde_json::json!({
            "microvmId": "mvm-01234567-abcd",
            "state": "PENDING",
            "endpoint": "mvm-01234567-abcd.lambda-microvm.us-east-1.on.aws",
            "startedAt": 1_764_000_000.5,
            "maximumDurationInSeconds": 28_800
        }))?;
        assert_eq!(vm.started_at_ms(), Some(1_764_000_000_500));
        assert!(!vm.gone());
        let version: ImageVersion = serde_json::from_value(serde_json::json!({
            "imageArn": "arn", "imageVersion": "3.0", "state": "SUCCESSFUL", "status": "ACTIVE",
            "resources": [{ "minimumMemoryInMiB": 4096 }],
            "cpuConfigurations": [{ "architecture": "X86_64" }]
        }))?;
        assert!(version.runs());
        assert_eq!(version.memory_mb(), Some(4096));
        assert_eq!(version.arch(), Some("X86_64"));
        Ok(())
    }
}
