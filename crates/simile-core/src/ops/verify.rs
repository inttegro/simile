use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::Serialize;
use sha2::{Digest, Sha256};
use simile_artifact::Artifact;
use simile_runtime::{
    ExecutionOptions, IncomingValue, OperationCall, ResponseSoundness, ResponseValidationRequest,
    ValidatedBody, ValidatedParameters, decode_response_value, encode_request_value,
    validate_parameters, validate_request_value, validate_response_value,
};
use simile_service::Service;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use ureq::http::header::{CONTENT_TYPE, COOKIE, HeaderName, HeaderValue};
use ureq::http::{Method, Request, Uri};

use super::conformance::discover_bundles;
use super::reproduce::{VerificationFixture, load_verification_fixture};
use super::run::{ExecutedResponse, response_seed};
use super::{StartRequest, prepare_service};
use crate::{Context, Error, Result};

const FORMAT_VERSION: u16 = 1;
const MAX_RESPONSE_BYTES: u64 = 16 * 1024 * 1024;
const PATH_SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerifyRequest {
    pub service: String,
    pub against: String,
    pub suites: Vec<PathBuf>,
    pub headers: BTreeMap<String, String>,
    pub timeout_seconds: u64,
    pub report: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationClassification {
    Equivalent,
    ProviderDrift,
    SimileDivergence,
    Inconclusive,
}

impl VerificationClassification {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Equivalent => "equivalent",
            Self::ProviderDrift => "provider drift",
            Self::SimileDivergence => "Simile divergence",
            Self::Inconclusive => "inconclusive",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerificationObservation {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    pub body_present: bool,
    pub contract_valid: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub soundness: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerificationCase {
    pub bundle: PathBuf,
    pub operation: String,
    pub classification: VerificationClassification,
    pub message: String,
    pub simile: VerificationObservation,
    pub provider: VerificationObservation,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerificationReport {
    pub format_version: u16,
    pub simile_version: String,
    pub verified_at: String,
    pub service: String,
    pub service_version: String,
    pub artifact_digest: String,
    pub reference: String,
    pub suite_digest: String,
    pub total: usize,
    pub equivalent: usize,
    pub provider_drift: usize,
    pub simile_divergence: usize,
    pub inconclusive: usize,
    pub cases: Vec<VerificationCase>,
}

struct ReferenceCall<'a> {
    reference: &'a str,
    method: &'a str,
    path: &'a str,
    fixture: &'a VerificationFixture,
    header_overrides: &'a BTreeMap<String, String>,
    content_type: Option<&'a str>,
    body: Vec<u8>,
}

struct ContractViolation {
    observation: VerificationObservation,
    error: Box<simile_runtime::Error>,
}

/// Compare one registered Simile service with a reference HTTP implementation.
pub fn verify(ctx: &Context, request: &VerifyRequest) -> Result<VerificationReport> {
    crate::registry::validate_service_name(&request.service)?;
    let reference = validate_reference(&request.against)?;
    validate_headers(&request.headers)?;
    let mut bundles = Vec::new();
    for path in &request.suites {
        discover_bundles(path, &mut bundles)?;
    }
    bundles.sort();
    bundles.dedup();
    if bundles.is_empty() {
        return Err(Error::NoConformanceBundles);
    }
    let fixtures = bundles
        .iter()
        .map(|bundle| load_verification_fixture(bundle))
        .collect::<Result<Vec<_>>>()?;
    let prepared = prepare_service(
        ctx,
        &StartRequest {
            service: Some(request.service.clone()),
            config: None,
            host: None,
            port: None,
        },
    )?;
    let artifact = prepared.artifact;
    let summary = artifact.summary();
    if let Some(fixture) = fixtures
        .iter()
        .find(|fixture| fixture.service != summary.service)
    {
        return Err(Error::VerificationServiceMismatch {
            expected: summary.service.clone(),
            found: fixture.service.clone(),
        });
    }
    let service_version = summary.service_version;
    let artifact_digest = summary.payload_sha256;
    let service = Service::memory(artifact.clone())?;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .user_agent(concat!("simile/", env!("CARGO_PKG_VERSION")))
        .http_status_as_error(false)
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(request.timeout_seconds)))
        .build()
        .into();
    let cases = fixtures
        .iter()
        .map(|fixture| {
            verify_case(
                &artifact,
                &service,
                &agent,
                &reference,
                &request.headers,
                fixture,
            )
        })
        .collect::<Vec<_>>();
    let equivalent = count(&cases, VerificationClassification::Equivalent);
    let provider_drift = count(&cases, VerificationClassification::ProviderDrift);
    let simile_divergence = count(&cases, VerificationClassification::SimileDivergence);
    let inconclusive = count(&cases, VerificationClassification::Inconclusive);
    let report = VerificationReport {
        format_version: FORMAT_VERSION,
        simile_version: env!("CARGO_PKG_VERSION").to_owned(),
        verified_at: OffsetDateTime::now_utc()
            .format(&Rfc3339)
            .map_err(|error| Error::VerificationTime(error.to_string()))?,
        service: request.service.clone(),
        service_version,
        artifact_digest,
        reference,
        suite_digest: suite_digest(&fixtures),
        total: cases.len(),
        equivalent,
        provider_drift,
        simile_divergence,
        inconclusive,
        cases,
    };
    if let Some(path) = request.report.as_deref() {
        write_report(path, &report)?;
    }
    Ok(report)
}

fn verify_case(
    artifact: &Artifact,
    service: &Service,
    agent: &ureq::Agent,
    reference: &str,
    header_overrides: &BTreeMap<String, String>,
    fixture: &VerificationFixture,
) -> VerificationCase {
    let operation = artifact.operation(&fixture.operation).or_else(|| {
        fixture
            .operation_id
            .as_deref()
            .and_then(|operation_id| artifact.operation_by_id(operation_id))
    });
    let Some(operation) = operation else {
        return failed_case(
            fixture,
            VerificationClassification::Inconclusive,
            "the suite operation is absent from the current registered artifact".to_owned(),
            empty_observation(),
            empty_observation(),
        );
    };
    let operation_key = operation.key().to_owned();
    let parameters =
        match validate_parameters(artifact, &operation_key, &fixture.request.parameters) {
            Ok(parameters) => parameters,
            Err(error) => {
                return failed_case(
                    fixture,
                    VerificationClassification::Inconclusive,
                    format!("the suite request no longer satisfies the current contract: {error}"),
                    empty_observation(),
                    empty_observation(),
                );
            }
        };
    let request_body = match validated_body(artifact, &operation_key, fixture) {
        Ok(body) => body,
        Err(error) => {
            return failed_case(
                fixture,
                VerificationClassification::Inconclusive,
                format!("the suite request body no longer satisfies the current contract: {error}"),
                empty_observation(),
                empty_observation(),
            );
        }
    };
    let (content_type, body_bytes) = match encode_body(fixture) {
        Ok(encoded) => encoded,
        Err(error) => {
            return failed_case(
                fixture,
                VerificationClassification::Inconclusive,
                format!("the suite request could not be encoded for HTTP: {error}"),
                empty_observation(),
                empty_observation(),
            );
        }
    };
    let simile_result = service.execute_with_options(
        OperationCall {
            operation: &operation_key,
            content_type: content_type.as_deref(),
            body: &body_bytes,
        },
        ExecutionOptions {
            parameters: Some(&parameters),
            outcome: fixture.outcome.as_deref(),
            scenario: fixture.scenario.as_deref(),
            response_seed: Some(response_seed(fixture.seed)),
            ..ExecutionOptions::default()
        },
    );
    let simile_response = match simile_result {
        Ok(execution) => ExecutedResponse {
            status: execution.response().status(),
            content_type: execution.response().media_type().map(str::to_owned),
            body: execution.response().value().cloned(),
        },
        Err(error) => {
            return failed_case(
                fixture,
                VerificationClassification::SimileDivergence,
                format!("Simile could not execute the suite request: {error}"),
                empty_observation(),
                empty_observation(),
            );
        }
    };
    let simile_contract = contract_observation(
        artifact,
        &operation_key,
        &request_body,
        &parameters,
        &simile_response,
    );
    let simile_observation = match simile_contract {
        Ok(observation) => observation,
        Err(violation) => {
            return failed_case(
                fixture,
                VerificationClassification::SimileDivergence,
                format!(
                    "Simile returned a response outside the compiled contract: {}",
                    violation.error
                ),
                violation.observation,
                empty_observation(),
            );
        }
    };
    let provider_response = match call_reference(
        agent,
        ReferenceCall {
            reference,
            method: operation.method(),
            path: operation.path(),
            fixture,
            header_overrides,
            content_type: content_type.as_deref(),
            body: body_bytes,
        },
    ) {
        Ok(response) => response,
        Err(error) => {
            return failed_case(
                fixture,
                VerificationClassification::Inconclusive,
                error,
                simile_observation,
                empty_observation(),
            );
        }
    };
    let provider_contract = contract_observation(
        artifact,
        &operation_key,
        &request_body,
        &parameters,
        &provider_response,
    );
    let provider_observation = match provider_contract {
        Ok(observation) => observation,
        Err(violation) => {
            return failed_case(
                fixture,
                VerificationClassification::ProviderDrift,
                format!(
                    "the provider returned a response outside the compiled contract: {}",
                    violation.error
                ),
                simile_observation,
                violation.observation,
            );
        }
    };
    if response_signature(&simile_response) == response_signature(&provider_response) {
        return failed_case(
            fixture,
            VerificationClassification::Equivalent,
            "both implementations satisfied the response-body contract and selected the same public response signature".to_owned(),
            simile_observation,
            provider_observation,
        );
    }
    failed_case(
        fixture,
        VerificationClassification::Inconclusive,
        format!(
            "both responses are contract-valid but selected different outcomes (Simile HTTP {}, provider HTTP {})",
            simile_response.status, provider_response.status
        ),
        simile_observation,
        provider_observation,
    )
}

fn validated_body(
    artifact: &Artifact,
    operation: &str,
    fixture: &VerificationFixture,
) -> simile_runtime::Result<Option<ValidatedBody>> {
    fixture.request.body.as_ref().map_or_else(
        || Ok(None),
        |body| {
            validate_request_value(
                artifact,
                IncomingValue {
                    operation,
                    content_type: fixture.request.content_type.as_deref(),
                    value: body,
                },
            )
            .map(Some)
        },
    )
}

fn encode_body(fixture: &VerificationFixture) -> simile_runtime::Result<(Option<String>, Vec<u8>)> {
    match (
        fixture.request.content_type.as_deref(),
        fixture.request.body.as_ref(),
    ) {
        (Some(content_type), Some(body)) => encode_request_value(content_type, body)
            .map(|(content_type, bytes)| (Some(content_type), bytes)),
        (None, None) => Ok((None, Vec::new())),
        (Some(content_type), None) => Ok((Some(content_type.to_owned()), Vec::new())),
        (None, Some(_)) => Err(simile_runtime::Error::MissingContentType {
            operation: fixture.operation.clone(),
        }),
    }
}

fn call_reference(
    agent: &ureq::Agent,
    call: ReferenceCall<'_>,
) -> std::result::Result<ExecutedResponse, String> {
    let target = target_url(call.reference, call.path, &call.fixture.request.parameters)?;
    let method = Method::from_bytes(call.method.as_bytes())
        .map_err(|error| format!("the operation has an invalid HTTP method: {error}"))?;
    let mut request = Request::builder().method(method).uri(&target);
    let headers = request
        .headers_mut()
        .ok_or_else(|| "the reference request headers could not be constructed".to_owned())?;
    for (name, value) in &call.fixture.request.headers {
        insert_header(headers, name, value)?;
    }
    for (name, values) in &call.fixture.request.parameters.headers {
        insert_header(headers, name, &values.join(","))?;
    }
    if !call.fixture.request.parameters.cookies.is_empty() {
        let cookies = call
            .fixture
            .request
            .parameters
            .cookies
            .iter()
            .flat_map(|(name, values)| values.iter().map(move |value| format!("{name}={value}")))
            .collect::<Vec<_>>()
            .join("; ");
        insert_header(headers, COOKIE.as_str(), &cookies)?;
    }
    if let Some(content_type) = call.content_type {
        insert_header(headers, CONTENT_TYPE.as_str(), content_type)?;
    }
    for (name, value) in call.header_overrides {
        insert_header(headers, name, value)?;
    }
    let request = request
        .body(call.body)
        .map_err(|error| format!("the reference request could not be constructed: {error}"))?;
    let response = agent
        .run(request)
        .map_err(|error| format!("the reference request failed: {error}"))?;
    let (parts, mut response_body) = response.into_parts();
    let bytes = response_body
        .with_config()
        .limit(MAX_RESPONSE_BYTES)
        .read_to_vec()
        .map_err(|error| format!("the reference response could not be read: {error}"))?;
    let content_type = parts
        .headers
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let body = if bytes.is_empty() {
        None
    } else {
        let content_type = content_type.as_deref().ok_or_else(|| {
            "the reference response has a body but no Content-Type header".to_owned()
        })?;
        Some(
            decode_response_value(content_type, &bytes).map_err(|error| {
                format!("the reference response body could not be decoded: {error}")
            })?,
        )
    };
    Ok(ExecutedResponse {
        status: parts.status.as_u16(),
        content_type,
        body,
    })
}

fn insert_header(
    headers: &mut ureq::http::HeaderMap,
    name: &str,
    value: &str,
) -> std::result::Result<(), String> {
    let name = HeaderName::from_bytes(name.as_bytes())
        .map_err(|error| format!("request header `{name}` is invalid: {error}"))?;
    let value = HeaderValue::from_str(value)
        .map_err(|error| format!("request header value is invalid: {error}"))?;
    headers.insert(name, value);
    Ok(())
}

fn target_url(
    reference: &str,
    template: &str,
    parameters: &simile_runtime::IncomingParameters,
) -> std::result::Result<String, String> {
    let mut path = template.to_owned();
    for (name, values) in &parameters.path {
        let value = values.join(",");
        let encoded = utf8_percent_encode(&value, PATH_SEGMENT).to_string();
        path = path.replace(&format!("{{{name}}}"), &encoded);
    }
    if path.contains('{') || path.contains('}') {
        return Err(format!(
            "the suite request does not supply every path parameter for `{template}`"
        ));
    }
    let mut target = format!(
        "{reference}{}",
        if path.starts_with('/') {
            path
        } else {
            format!("/{path}")
        }
    );
    if !parameters.query.is_empty() {
        let mut query = form_urlencoded::Serializer::new(String::new());
        for (name, values) in &parameters.query {
            for value in values {
                query.append_pair(name, value);
            }
        }
        target.push('?');
        target.push_str(&query.finish());
    }
    Ok(target)
}

fn contract_observation(
    artifact: &Artifact,
    operation: &str,
    request_body: &Option<ValidatedBody>,
    parameters: &ValidatedParameters,
    response: &ExecutedResponse,
) -> std::result::Result<VerificationObservation, ContractViolation> {
    let validation = validate_response_value(
        artifact,
        ResponseValidationRequest {
            operation,
            status: response.status,
            content_type: response.content_type.as_deref(),
            request_body: request_body.as_ref(),
            request_parameters: Some(parameters),
            body: response.body.as_ref(),
        },
    );
    match validation {
        Ok(soundness) => Ok(VerificationObservation {
            status: Some(response.status),
            content_type: response.content_type.as_deref().map(media_type_essence),
            body_present: response.body.is_some(),
            contract_valid: true,
            soundness: Some(soundness_label(soundness).to_owned()),
        }),
        Err(error) => Err(ContractViolation {
            observation: VerificationObservation {
                status: Some(response.status),
                content_type: response.content_type.as_deref().map(media_type_essence),
                body_present: response.body.is_some(),
                contract_valid: false,
                soundness: None,
            },
            error: Box::new(error),
        }),
    }
}

fn response_signature(response: &ExecutedResponse) -> (u16, Option<String>, bool) {
    (
        response.status,
        response.content_type.as_deref().map(media_type_essence),
        response.body.is_some(),
    )
}

fn media_type_essence(content_type: &str) -> String {
    content_type
        .split(';')
        .next()
        .map(str::trim)
        .unwrap_or_default()
        .to_ascii_lowercase()
}

const fn soundness_label(soundness: ResponseSoundness) -> &'static str {
    match soundness {
        ResponseSoundness::SchemaOnly => "schema_only",
        ResponseSoundness::RequestConstrained => "request_constrained",
    }
}

fn failed_case(
    fixture: &VerificationFixture,
    classification: VerificationClassification,
    message: String,
    simile: VerificationObservation,
    provider: VerificationObservation,
) -> VerificationCase {
    VerificationCase {
        bundle: fixture.bundle.clone(),
        operation: fixture
            .operation_id
            .clone()
            .unwrap_or_else(|| fixture.operation.clone()),
        classification,
        message,
        simile,
        provider,
    }
}

fn empty_observation() -> VerificationObservation {
    VerificationObservation {
        status: None,
        content_type: None,
        body_present: false,
        contract_valid: false,
        soundness: None,
    }
}

fn count(cases: &[VerificationCase], classification: VerificationClassification) -> usize {
    cases
        .iter()
        .filter(|case| case.classification == classification)
        .count()
}

fn suite_digest(fixtures: &[VerificationFixture]) -> String {
    let mut digest = Sha256::new();
    for fixture in fixtures {
        digest.update(fixture.bundle_digest.as_bytes());
        digest.update([0]);
    }
    format!("{:x}", digest.finalize())
}

fn validate_reference(value: &str) -> Result<String> {
    let normalized = value.trim_end_matches('/');
    let uri = normalized
        .parse::<Uri>()
        .map_err(|_| Error::InvalidVerificationEndpoint {
            endpoint: value.to_owned(),
        })?;
    let valid_scheme = matches!(uri.scheme_str(), Some("http" | "https"));
    let valid_authority = uri
        .authority()
        .is_some_and(|authority| !authority.as_str().contains('@'));
    let has_query = uri
        .path_and_query()
        .is_some_and(|path| path.query().is_some());
    if normalized.is_empty()
        || !valid_scheme
        || !valid_authority
        || has_query
        || value.contains('#')
    {
        return Err(Error::InvalidVerificationEndpoint {
            endpoint: value.to_owned(),
        });
    }
    Ok(normalized.to_owned())
}

fn validate_headers(headers: &BTreeMap<String, String>) -> Result<()> {
    for (name, value) in headers {
        if HeaderName::from_bytes(name.as_bytes()).is_err() || HeaderValue::from_str(value).is_err()
        {
            return Err(Error::InvalidVerificationHeader { name: name.clone() });
        }
    }
    Ok(())
}

fn write_report(path: &Path, report: &VerificationReport) -> Result<()> {
    if path.exists() {
        return Err(Error::VerificationReportExists {
            path: path.to_path_buf(),
        });
    }
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent).map_err(|source| Error::VerificationReportIo {
            action: "create parent directory for",
            path: parent.to_path_buf(),
            source,
        })?;
    }
    let bytes =
        serde_json::to_vec_pretty(report).map_err(|source| Error::VerificationReportJson {
            path: path.to_path_buf(),
            source,
        })?;
    let staging = path.with_extension(format!("tmp-{}", std::process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&staging)
        .map_err(|source| Error::VerificationReportIo {
            action: "create staging file for",
            path: staging.clone(),
            source,
        })?;
    file.write_all(&bytes)
        .and_then(|()| file.sync_all())
        .map_err(|source| Error::VerificationReportIo {
            action: "write",
            path: staging.clone(),
            source,
        })?;
    drop(file);
    if let Err(source) = fs::hard_link(&staging, path) {
        drop(fs::remove_file(&staging));
        if path.exists() {
            return Err(Error::VerificationReportExists {
                path: path.to_path_buf(),
            });
        }
        return Err(Error::VerificationReportIo {
            action: "install",
            path: path.to_path_buf(),
            source,
        });
    }
    drop(fs::remove_file(&staging));
    Ok(())
}

#[cfg(test)]
mod tests {
    use simile_runtime::IncomingParameters;

    use super::{Error, target_url, validate_reference};

    #[test]
    fn accepts_only_plain_http_reference_origins() {
        assert_eq!(
            validate_reference("https://sandbox.example.com/v1/")
                .unwrap_or_else(|error| panic!("{error}")),
            "https://sandbox.example.com/v1"
        );
        for invalid in [
            "sandbox.example.com",
            "file:///tmp/provider",
            "https://user:secret@example.com",
            "https://example.com?token=secret",
            "https://example.com/#fragment",
        ] {
            assert!(matches!(
                validate_reference(invalid),
                Err(Error::InvalidVerificationEndpoint { .. })
            ));
        }
    }

    #[test]
    fn builds_reference_urls_from_recorded_path_and_query_parameters() {
        let parameters = IncomingParameters {
            path: [("order_id".to_owned(), vec!["or_123/456".to_owned()])]
                .into_iter()
                .collect(),
            query: [(
                "include".to_owned(),
                vec!["payments".to_owned(), "refunds".to_owned()],
            )]
            .into_iter()
            .collect(),
            ..IncomingParameters::default()
        };
        assert_eq!(
            target_url(
                "https://sandbox.example.com/v1",
                "/orders/{order_id}",
                &parameters,
            )
            .unwrap_or_else(|error| panic!("{error}")),
            "https://sandbox.example.com/v1/orders/or_123%2F456?include=payments&include=refunds"
        );
    }
}
