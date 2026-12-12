use serde_json::json;
use simile_artifact::{decode, encode};
use simile_compiler::{CompileRequest, Compiler, Source};
use simile_runtime::{
    Error, IncomingBody, IncomingParameters, ResponseSoundness, ResponseSynthesisRequest,
    ResponseValidationRequest, synthesize_response, synthesize_response_with_seed,
    validate_parameters, validate_request_body, validate_response_value,
};

#[test]
fn synthesizes_a_valid_response_without_request_context() {
    let artifact = artifact();
    let response = synthesize_response(
        &artifact,
        ResponseSynthesisRequest {
            operation: "POST /orders",
            status: None,
            content_type: None,
            request_body: None,
            request_parameters: None,
            body: None,
        },
    )
    .unwrap_or_else(|error| panic!("{error}"));

    assert_eq!(response.status(), 201);
    assert_eq!(response.media_type(), Some("application/json"));
    assert_eq!(response.soundness(), ResponseSoundness::SchemaOnly);
    assert!(
        response
            .value()
            .and_then(|value| value.get("id"))
            .and_then(serde_json::Value::as_str)
            .is_some_and(|id| !id.is_empty())
    );
    assert_eq!(
        response.value().and_then(|value| value.get("status")),
        Some(&json!("pending"))
    );
    assert!(
        response
            .value()
            .is_some_and(|value| value.get("secret").is_none())
    );
    let decoded: serde_json::Value = serde_json::from_slice(response.bytes())
        .unwrap_or_else(|error| panic!("response should be JSON: {error}"));
    assert_eq!(response.value(), Some(&decoded));
}

#[test]
fn preserves_explicit_formats_in_the_compiled_artifact() {
    let openapi = r#"
openapi: 3.0.0
info: { title: Events, version: 1.0.0 }
paths:
  /events:
    post:
      responses:
        "200":
          description: Created
          content:
            application/json:
              schema:
                type: object
                required: [created, available_at, note]
                properties:
                  created:
                    type: integer
                    format: unix-time
                    description: Seconds since the Unix epoch
                  available_at: { type: string, format: date-time }
                  note:
                    type: string
                    description: An email address
"#;
    let artifact = compile_artifact(openapi, None);
    let response = synthesize_response(
        &artifact,
        ResponseSynthesisRequest {
            operation: "POST /events",
            status: None,
            content_type: None,
            request_body: None,
            request_parameters: None,
            body: None,
        },
    )
    .unwrap_or_else(|error| panic!("{error}"));
    let value = response
        .value()
        .unwrap_or_else(|| panic!("response body should be present"));

    assert!(value["created"].as_i64().is_some());
    assert!(
        value["available_at"]
            .as_str()
            .is_some_and(|value| value.contains('T') && value.ends_with('Z'))
    );
    assert!(
        value["note"]
            .as_str()
            .is_some_and(|value| !value.is_empty())
    );
}

#[test]
fn omits_unrelated_optional_response_properties_and_selects_one_union_branch() {
    let openapi = r#"
openapi: 3.1.2
info: { title: Products, version: 1.0.0 }
paths:
  /products/{id}:
    get:
      responses:
        "200":
          description: Product
          content:
            application/json:
              schema:
                type: object
                additionalProperties: false
                required: [id, shipment]
                properties:
                  id: { type: string, pattern: '^prod_[a-z0-9]{8}$' }
                  refunds: { type: array, items: { type: object } }
                  metadata: { type: object }
                  shipment:
                    oneOf:
                      - type: object
                        additionalProperties: false
                        required: [type, render]
                        properties:
                          type: { const: render }
                          render:
                            type: object
                            additionalProperties: false
                            required: [template]
                            properties: { template: { type: string } }
                      - type: object
                        additionalProperties: false
                        required: [type, download]
                        properties:
                          type: { const: download }
                          download:
                            type: object
                            additionalProperties: false
                            required: [url]
                            properties: { url: { type: string, format: uri } }
"#;
    let artifact = compile_artifact(openapi, None);

    for seed in 0..32 {
        let response = synthesize_response_with_seed(
            &artifact,
            ResponseSynthesisRequest {
                operation: "GET /products/{id}",
                status: Some(200),
                content_type: Some("application/json"),
                request_body: None,
                request_parameters: None,
                body: None,
            },
            seed,
        )
        .unwrap_or_else(|error| panic!("seed {seed}: {error}"));
        let value = response
            .value()
            .unwrap_or_else(|| panic!("response body should be present"));
        let shipment = value["shipment"]
            .as_object()
            .unwrap_or_else(|| panic!("shipment should be an object"));

        assert!(value.get("refunds").is_none(), "seed {seed}: {value}");
        assert!(value.get("metadata").is_none(), "seed {seed}: {value}");
        assert_eq!(shipment.len(), 2, "seed {seed}: {shipment:?}");
        match shipment["type"].as_str() {
            Some("render") => assert!(shipment.contains_key("render")),
            Some("download") => assert!(shipment.contains_key("download")),
            other => panic!("seed {seed}: unexpected shipment type {other:?}"),
        }
    }
}

#[test]
fn encodes_declared_text_and_binary_response_media() {
    let openapi = r#"
openapi: 3.1.2
info: { title: Files, version: 1.0.0 }
paths:
  /files/{id}/contents:
    get:
      responses:
        "200":
          description: File contents
          content:
            application/octet-stream:
              schema: { type: string, format: binary }
  /files/{id}/preview:
    get:
      responses:
        "200":
          description: File preview
          content:
            text/plain:
              schema: { type: string }
"#;
    let artifact = compile_artifact(openapi, None);

    for (operation, media_type) in [
        ("GET /files/{id}/contents", "application/octet-stream"),
        ("GET /files/{id}/preview", "text/plain"),
    ] {
        let response = synthesize_response_with_seed(
            &artifact,
            ResponseSynthesisRequest {
                operation,
                status: Some(200),
                content_type: None,
                request_body: None,
                request_parameters: None,
                body: None,
            },
            42,
        )
        .unwrap_or_else(|error| panic!("{operation}: {error}"));
        let value = response
            .value()
            .and_then(serde_json::Value::as_str)
            .unwrap_or_else(|| panic!("{operation}: response should retain its string value"));

        assert_eq!(response.media_type(), Some(media_type));
        assert_eq!(response.bytes(), value.as_bytes());
        assert!(!response.bytes().is_empty());
    }
}

#[test]
fn synthesizes_declared_redirect_headers_for_bodyless_responses() {
    let openapi = r#"
openapi: 3.1.2
info: { title: File links, version: 1.0.0 }
paths:
  /file-links/{id}/open:
    get:
      responses:
        "303":
          description: Open the file
          headers:
            Location:
              schema: { type: string, format: uri }
              example: https://files.example.test/download/file_1234
            X-Download-Mode:
              schema: { type: string, enum: [redirect] }
"#;
    let artifact = compile_artifact(openapi, None);
    let response = synthesize_response_with_seed(
        &artifact,
        ResponseSynthesisRequest {
            operation: "GET /file-links/{id}/open",
            status: Some(303),
            content_type: None,
            request_body: None,
            request_parameters: None,
            body: None,
        },
        42,
    )
    .unwrap_or_else(|error| panic!("{error}"));
    let headers = response
        .headers()
        .collect::<std::collections::BTreeMap<_, _>>();

    assert_eq!(response.status(), 303);
    assert!(response.bytes().is_empty());
    assert_eq!(
        headers.get("Location"),
        Some(&"https://files.example.test/download/file_1234")
    );
    assert_eq!(headers.get("X-Download-Mode"), Some(&"redirect"));
}

#[test]
fn derives_substrings_masks_concatenations_and_defaults_from_the_request() {
    let openapi = r#"
openapi: 3.1.2
info: { title: Tokens, version: 1.0.0 }
paths:
  /tokens:
    post:
      requestBody:
        required: true
        content:
          application/json:
            schema:
              type: object
              additionalProperties: false
              required: [account_number]
              properties:
                account_number: { type: string, pattern: '^[0-9]{16}$' }
                nickname: { type: string }
      responses:
        "200":
          description: Token
          content:
            application/json:
              schema:
                type: object
                additionalProperties: false
                required: [last_four, masked, label, nickname]
                properties:
                  last_four: { type: string, pattern: '^[0-9]{4}$' }
                  masked: { type: string, pattern: '^\*{12}[0-9]{4}$' }
                  label: { type: string, pattern: '^acct-[0-9]{4}$' }
                  nickname: { type: string }
              x-simile-from-request:
                bindings:
                  - to: /last_four
                    value:
                      substring:
                        value: { request: /account_number }
                        start: -4
                  - to: /masked
                    value:
                      mask:
                        value: { request: /account_number }
                        reveal: 4
                  - to: /label
                    value:
                      concat:
                        - { literal: 'acct-' }
                        - substring:
                            value: { request: /account_number }
                            start: -4
                  - to: /nickname
                    value:
                      coalesce:
                        - { request: /nickname }
                        - { literal: anonymous }
"#;
    let artifact = compile_artifact(openapi, None);
    let request = validate_request_body(
        &artifact,
        IncomingBody {
            operation: "POST /tokens",
            content_type: Some("application/json"),
            bytes: br#"{"account_number":"1234567890124242"}"#,
        },
    )
    .unwrap_or_else(|error| panic!("{error}"))
    .unwrap_or_else(|| panic!("request body should be present"));

    for seed in 0..32 {
        let response = synthesize_response_with_seed(
            &artifact,
            ResponseSynthesisRequest {
                operation: "POST /tokens",
                status: Some(200),
                content_type: Some("application/json"),
                request_body: Some(&request),
                request_parameters: None,
                body: None,
            },
            seed,
        )
        .unwrap_or_else(|error| panic!("seed {seed}: {error}"));
        assert_eq!(
            response.value(),
            Some(&json!({
                "last_four": "4242",
                "masked": "************4242",
                "label": "acct-4242",
                "nickname": "anonymous"
            }))
        );
        assert_eq!(response.soundness(), ResponseSoundness::RequestConstrained);
    }
}

#[test]
fn validates_external_responses_against_request_relations() {
    let openapi = r#"
openapi: 3.1.2
info: { title: Prices, version: 1.0.0 }
paths:
  /prices/page:
    post:
      requestBody:
        required: true
        content:
          application/json:
            schema:
              type: object
              required: [page_number]
              properties:
                page_number: { type: integer, minimum: 1 }
      responses:
        "200":
          description: Page
          content:
            application/json:
              schema:
                type: object
                required: [page]
                properties:
                  page:
                    type: object
                    required: [number]
                    properties:
                      number: { type: integer, minimum: 1 }
              x-simile-from-request:
                bindings:
                  - { from: /page_number, to: /page/number }
"#;
    let artifact = compile_artifact(openapi, None);
    let request = validate_request_body(
        &artifact,
        IncomingBody {
            operation: "POST /prices/page",
            content_type: Some("application/json"),
            bytes: br#"{"page_number":7}"#,
        },
    )
    .unwrap_or_else(|error| panic!("{error}"))
    .unwrap_or_else(|| panic!("request body should be present"));

    let matching = json!({"page":{"number":7}});
    assert_eq!(
        validate_response_value(
            &artifact,
            ResponseValidationRequest {
                operation: "POST /prices/page",
                status: 200,
                content_type: Some("application/json"),
                request_body: Some(&request),
                request_parameters: None,
                body: Some(&matching),
            },
        )
        .unwrap_or_else(|error| panic!("{error}")),
        ResponseSoundness::RequestConstrained
    );

    let unrelated = json!({"page":{"number":8}});
    assert!(matches!(
        validate_response_value(
            &artifact,
            ResponseValidationRequest {
                operation: "POST /prices/page",
                status: 200,
                content_type: Some("application/json"),
                request_body: Some(&request),
                request_parameters: None,
                body: Some(&unrelated),
            },
        ),
        Err(Error::ResponseSynthesis { .. })
    ));
}

#[test]
fn binds_validated_path_query_header_and_cookie_parameters_into_the_response() {
    let openapi = r#"
openapi: 3.1.2
info: { title: Payouts, version: 1.0.0 }
paths:
  /payouts/{payout_id}:
    get:
      parameters:
        - in: path
          name: payout_id
          required: true
          schema: { type: string, pattern: '^py_[a-z0-9]{8}$' }
        - in: query
          name: expand
          schema: { type: string, enum: [destination] }
        - in: header
          name: X-Trace-Id
          schema: { type: string }
        - in: cookie
          name: session
          schema: { type: string }
      responses:
        "200":
          description: Payout
          content:
            application/json:
              schema:
                type: object
                additionalProperties: false
                required: [payout, expanded, trace_id, session]
                properties:
                  payout:
                    type: object
                    additionalProperties: false
                    required: [id]
                    properties:
                      id: { type: string, pattern: '^py_[a-z0-9]{8}$' }
                  expanded: { type: string, enum: [destination] }
                  trace_id: { type: string }
                  session: { type: string }
              x-simile-from-request:
                bindings:
                  - { from: { path: payout_id }, to: /payout/id }
                  - { from: { query: expand }, to: /expanded }
                  - { from: { header: X-Trace-Id }, to: /trace_id }
                  - { from: { cookie: session }, to: /session }
"#;
    let artifact = compile_artifact(openapi, None);
    let parameters = validate_parameters(
        &artifact,
        "GET /payouts/{payout_id}",
        &IncomingParameters {
            path: [("payout_id".to_owned(), vec!["py_1234abcd".to_owned()])]
                .into_iter()
                .collect(),
            query: [("expand".to_owned(), vec!["destination".to_owned()])]
                .into_iter()
                .collect(),
            headers: [("x-trace-id".to_owned(), vec!["trace-42".to_owned()])]
                .into_iter()
                .collect(),
            cookies: [("session".to_owned(), vec!["session-99".to_owned()])]
                .into_iter()
                .collect(),
        },
    )
    .unwrap_or_else(|error| panic!("{error}"));

    let response = synthesize_response_with_seed(
        &artifact,
        ResponseSynthesisRequest {
            operation: "GET /payouts/{payout_id}",
            status: Some(200),
            content_type: Some("application/json"),
            request_body: None,
            request_parameters: Some(&parameters),
            body: None,
        },
        42,
    )
    .unwrap_or_else(|error| panic!("{error}"));

    assert_eq!(response.soundness(), ResponseSoundness::RequestConstrained);
    assert_eq!(
        response.value(),
        Some(&json!({
            "payout": {"id": "py_1234abcd"},
            "expanded": "destination",
            "trace_id": "trace-42",
            "session": "session-99"
        }))
    );
}

#[test]
fn combines_multipart_body_and_query_sources_in_one_response_proof() {
    let openapi = r#"
openapi: 3.1.2
info: { title: Files, version: 1.0.0 }
paths:
  /files:
    post:
      parameters:
        - in: query
          name: folder
          required: true
          schema: { type: string, pattern: '^fld_[a-z0-9]{8}$' }
      requestBody:
        required: true
        content:
          multipart/form-data:
            schema:
              type: object
              additionalProperties: false
              required: [title, contents]
              properties:
                title: { type: string, minLength: 1 }
                contents: { type: string }
      responses:
        "201":
          description: File
          content:
            application/json:
              schema:
                type: object
                additionalProperties: false
                required: [id, title, folder]
                properties:
                  id: { type: string, pattern: '^file_[a-z0-9]{8}$' }
                  title: { type: string, minLength: 1 }
                  folder: { type: string, pattern: '^fld_[a-z0-9]{8}$' }
              x-simile-from-request:
                bindings:
                  - { from: { body: /title }, to: /title }
                  - { from: { query: folder }, to: /folder }
"#;
    let artifact = compile_artifact(openapi, None);
    let request = validate_request_body(
        &artifact,
        IncomingBody {
            operation: "POST /files",
            content_type: Some("multipart/form-data; boundary=simile-test"),
            bytes: b"--simile-test\r\nContent-Disposition: form-data; name=\"title\"\r\n\r\nAnnual report\r\n--simile-test\r\nContent-Disposition: form-data; name=\"contents\"; filename=\"report.txt\"\r\nContent-Type: text/plain\r\n\r\nhello\r\n--simile-test--\r\n",
        },
    )
    .unwrap_or_else(|error| panic!("{error}"))
    .unwrap_or_else(|| panic!("request body should be present"));
    let parameters = validate_parameters(
        &artifact,
        "POST /files",
        &IncomingParameters {
            query: [("folder".to_owned(), vec!["fld_1234abcd".to_owned()])]
                .into_iter()
                .collect(),
            ..IncomingParameters::default()
        },
    )
    .unwrap_or_else(|error| panic!("{error}"));

    let response = synthesize_response_with_seed(
        &artifact,
        ResponseSynthesisRequest {
            operation: "POST /files",
            status: Some(201),
            content_type: Some("application/json"),
            request_body: Some(&request),
            request_parameters: Some(&parameters),
            body: None,
        },
        42,
    )
    .unwrap_or_else(|error| panic!("{error}"));

    assert_eq!(response.soundness(), ResponseSoundness::RequestConstrained);
    assert_eq!(
        response.value().map(|value| &value["title"]),
        Some(&json!("Annual report"))
    );
    assert_eq!(
        response.value().map(|value| &value["folder"]),
        Some(&json!("fld_1234abcd"))
    );
}

#[test]
fn preserves_the_request_selected_union_branch_across_response_synthesis() {
    let openapi = r#"
openapi: 3.1.2
info: { title: Purchase intents, version: 1.0.0 }
paths:
  /purchase-intents:
    post:
      requestBody:
        required: true
        content:
          application/json:
            schema:
              type: object
              additionalProperties: false
              required: [target]
              properties:
                target:
                  oneOf:
                    - type: object
                      additionalProperties: false
                      required: [type, product_id]
                      properties:
                        type: { const: product }
                        product_id: { type: string, pattern: '^prod_[a-z0-9]{8}$' }
                    - type: object
                      additionalProperties: false
                      required: [type, bundle_id]
                      properties:
                        type: { const: bundle }
                        bundle_id: { type: string, pattern: '^bundle_[a-z0-9]{8}$' }
      responses:
        "200":
          description: Purchase intent
          content:
            application/json:
              schema:
                type: object
                additionalProperties: false
                required: [id, target]
                properties:
                  id: { type: string, pattern: '^pi_[a-z0-9]{8}$' }
                  target:
                    oneOf:
                      - type: object
                        additionalProperties: false
                        required: [type, product_id, display_name]
                        properties:
                          type: { const: product }
                          product_id: { type: string, pattern: '^prod_[a-z0-9]{8}$' }
                          display_name: { type: string, minLength: 1 }
                      - type: object
                        additionalProperties: false
                        required: [type, bundle_id, item_count]
                        properties:
                          type: { const: bundle }
                          bundle_id: { type: string, pattern: '^bundle_[a-z0-9]{8}$' }
                          item_count: { type: integer, minimum: 1 }
              x-simile-from-request:
                bindings:
                  - { from: /target, to: /target }
"#;
    let artifact = compile_artifact(openapi, None);
    let request = validate_request_body(
        &artifact,
        IncomingBody {
            operation: "POST /purchase-intents",
            content_type: Some("application/json"),
            bytes: br#"{"target":{"type":"product","product_id":"prod_1234abcd"}}"#,
        },
    )
    .unwrap_or_else(|error| panic!("{error}"))
    .unwrap_or_else(|| panic!("request body should be present"));

    for seed in 0..64 {
        let response = synthesize_response_with_seed(
            &artifact,
            ResponseSynthesisRequest {
                operation: "POST /purchase-intents",
                status: Some(200),
                content_type: Some("application/json"),
                request_body: Some(&request),
                request_parameters: None,
                body: None,
            },
            seed,
        )
        .unwrap_or_else(|error| panic!("seed {seed}: {error}"));
        let target = &response
            .value()
            .unwrap_or_else(|| panic!("response body should be present"))["target"];

        assert_eq!(response.soundness(), ResponseSoundness::RequestConstrained);
        assert_eq!(target["type"], "product", "seed {seed}: {target}");
        assert_eq!(
            target["product_id"], "prod_1234abcd",
            "seed {seed}: {target}"
        );
        assert!(
            target.get("display_name").is_some(),
            "seed {seed}: {target}"
        );
        assert!(target.get("bundle_id").is_none(), "seed {seed}: {target}");
        assert!(target.get("item_count").is_none(), "seed {seed}: {target}");
    }
}

#[test]
fn lets_a_triggered_rule_normalize_its_binding_target() {
    let openapi = r#"
openapi: 3.1.2
info: { title: Pages, version: 1.0.0 }
paths:
  /pages:
    post:
      requestBody:
        required: true
        content:
          application/json:
            schema:
              type: object
              required: [page_number]
              properties:
                page_number: { type: integer, minimum: 0 }
      responses:
        "200":
          description: Page
          content:
            application/json:
              schema:
                type: object
                required: [page]
                properties:
                  page:
                    type: object
                    required: [number]
                    properties:
                      number: { type: integer, minimum: 1 }
              x-simile-from-request:
                bindings:
                  - { from: /page_number, to: /page/number }
                rules:
                  - when:
                      all:
                        - { request: /page_number, equals: 0 }
                    then:
                      set: { /page/number: 1 }
"#;
    let artifact = compile_artifact(openapi, None);
    let request = validate_request_body(
        &artifact,
        IncomingBody {
            operation: "POST /pages",
            content_type: Some("application/json"),
            bytes: br#"{"page_number":0}"#,
        },
    )
    .unwrap_or_else(|error| panic!("{error}"))
    .unwrap_or_else(|| panic!("request body should be present"));

    let response = synthesize_response_with_seed(
        &artifact,
        ResponseSynthesisRequest {
            operation: "POST /pages",
            status: Some(200),
            content_type: Some("application/json"),
            request_body: Some(&request),
            request_parameters: None,
            body: None,
        },
        2,
    )
    .unwrap_or_else(|error| panic!("{error}"));

    assert_eq!(response.value(), Some(&json!({"page": {"number": 1}})));
    assert_eq!(response.soundness(), ResponseSoundness::RequestConstrained);
}

#[test]
fn preserves_a_bound_request_value_by_repairing_its_dynamic_bound() {
    let openapi = r#"
openapi: 3.1.2
info: { title: Policy versions, version: 1.0.0 }
paths:
  /policies/lookup:
    post:
      requestBody:
        required: true
        content:
          application/json:
            schema:
              type: object
              required: [version]
              properties:
                version: { type: integer, minimum: 1 }
      responses:
        "200":
          description: Policy
          content:
            application/json:
              schema:
                type: object
                required: [policy]
                properties:
                  policy:
                    type: object
                    required: [active_version, version]
                    properties:
                      active_version: { type: integer, minimum: 1 }
                      version: { type: integer, minimum: 1 }
                    x-simile-constraints:
                      - bounded:
                          path: /version
                          maximum: { path: /active_version }
              x-simile-from-request:
                bindings:
                  - { from: /version, to: /policy/version }
"#;
    let artifact = compile_artifact(openapi, None);
    let request = validate_request_body(
        &artifact,
        IncomingBody {
            operation: "POST /policies/lookup",
            content_type: Some("application/json"),
            bytes: br#"{"version":100}"#,
        },
    )
    .unwrap_or_else(|error| panic!("{error}"))
    .unwrap_or_else(|| panic!("request body should be present"));

    let response = synthesize_response_with_seed(
        &artifact,
        ResponseSynthesisRequest {
            operation: "POST /policies/lookup",
            status: Some(200),
            content_type: Some("application/json"),
            request_body: Some(&request),
            request_parameters: None,
            body: None,
        },
        1,
    )
    .unwrap_or_else(|error| panic!("{error}"));
    let policy = &response
        .value()
        .unwrap_or_else(|| panic!("response body should be present"))["policy"];

    assert_eq!(policy["version"], 100);
    assert!(
        policy["active_version"]
            .as_u64()
            .is_some_and(|value| value >= 100)
    );
    assert_eq!(response.soundness(), ResponseSoundness::RequestConstrained);
}

#[test]
fn rejects_an_unreachable_relation_instead_of_returning_an_unrelated_success() {
    let openapi = r#"
openapi: 3.1.2
info: { title: Codes, version: 1.0.0 }
paths:
  /codes:
    post:
      requestBody:
        required: true
        content:
          application/json:
            schema:
              type: object
              additionalProperties: false
              required: [code]
              properties:
                code: { type: string }
      responses:
        "200":
          description: Code
          content:
            application/json:
              schema:
                type: object
                additionalProperties: false
                required: [code]
                properties:
                  code: { type: string, enum: [allowed] }
              x-simile-from-request:
                bindings:
                  - { from: /code, to: /code }
"#;
    let artifact = compile_artifact(openapi, None);
    let request = validate_request_body(
        &artifact,
        IncomingBody {
            operation: "POST /codes",
            content_type: Some("application/json"),
            bytes: br#"{"code":"forbidden"}"#,
        },
    )
    .unwrap_or_else(|error| panic!("{error}"))
    .unwrap_or_else(|| panic!("request body should be present"));

    let result = synthesize_response_with_seed(
        &artifact,
        ResponseSynthesisRequest {
            operation: "POST /codes",
            status: Some(200),
            content_type: Some("application/json"),
            request_body: Some(&request),
            request_parameters: None,
            body: None,
        },
        42,
    );

    assert!(matches!(result, Err(Error::ResponseSynthesis { .. })));
}

#[test]
fn carries_compatible_request_values_into_the_response() {
    let artifact = artifact();
    let request = validate_request_body(
        &artifact,
        IncomingBody {
            operation: "POST /orders",
            content_type: Some("application/json"),
            bytes: br#"{
                "customer": {"email": "buyer@example.com"},
                "amount": 4200,
                "secret": "do-not-reflect"
            }"#,
        },
    )
    .unwrap_or_else(|error| panic!("{error}"))
    .unwrap_or_else(|| panic!("request body should be present"));
    let response = synthesize_response(
        &artifact,
        ResponseSynthesisRequest {
            operation: "POST /orders",
            status: Some(201),
            content_type: Some("application/json; charset=utf-8"),
            request_body: Some(&request),
            request_parameters: None,
            body: None,
        },
    )
    .unwrap_or_else(|error| panic!("{error}"));
    let value = response
        .value()
        .unwrap_or_else(|| panic!("response body should be present"));

    assert_eq!(value["customer"]["email"], "buyer@example.com");
    assert_eq!(value["customer"]["loyalty"], "new");
    assert_eq!(value["amount"], 4200);
    assert!(value["id"].as_str().is_some_and(|id| !id.is_empty()));
    assert_eq!(value["status"], "pending");
    assert!(value.get("secret").is_none());
}

#[test]
fn proves_an_order_response_is_reachable_from_its_request() {
    let openapi = r#"
openapi: 3.1.2
info: { title: Orders, version: 1.0.0 }
paths:
  /orders/create:
    post:
      operationId: createOrder
      requestBody:
        required: true
        content:
          application/json:
            schema:
              $ref: '#/components/schemas/CreateOrderRequest'
      responses:
        "200":
          description: Created
          content:
            application/json:
              schema:
                $ref: '#/components/schemas/OrderResponse'
              x-simile-from-request:
                bindings:
                  - { from: /customer_id, to: /order/customer/id }
                  - { from: /number, to: /order/number }
                  - { from: /line_items, to: /order/line_item_group/line_items }
                  - { from: /line_items/*/product/price/currency, to: /order/line_item_group/total/currency }
                  - to: /order/line_item_group/total/value
                    value:
                      sum:
                        each: /line_items/*
                        value:
                          multiply:
                            - { path: /product/quantity }
                            - { path: /product/price/value }
                rules:
                  - when:
                      all:
                        - { request: /execute_payment, equals: false, default: false }
                        - { request: /finalize, equals: true, default: false }
                    then:
                      set: { /order/status: requires_payment }
                      omit: [/order/paid_at, /order/refunds]
components:
  schemas:
    Money:
      type: object
      additionalProperties: false
      required: [currency, value]
      properties:
        currency: { type: string, enum: [ghs] }
        value: { type: integer, minimum: 0 }
    InputProduct:
      type: object
      additionalProperties: false
      required: [name, quantity, price]
      properties:
        name: { type: string }
        quantity: { type: integer, minimum: 1 }
        price: { $ref: '#/components/schemas/Money' }
    InputLineItem:
      type: object
      additionalProperties: false
      required: [type, product]
      properties:
        type: { type: string, enum: [product] }
        product: { $ref: '#/components/schemas/InputProduct' }
    CreateOrderRequest:
      type: object
      additionalProperties: false
      required: [customer_id, number, finalize, line_items]
      properties:
        customer_id: { type: string, pattern: '^cu_[a-z0-9]{16}$' }
        number: { type: string }
        finalize: { type: boolean }
        execute_payment: { type: boolean, default: false }
        line_items:
          type: array
          minItems: 1
          items: { $ref: '#/components/schemas/InputLineItem' }
    OutputProduct:
      type: object
      additionalProperties: false
      required: [id, name, quantity, price]
      properties:
        id: { type: string, pattern: '^oli_[a-z0-9]{16}$' }
        name: { type: string }
        quantity: { type: integer, minimum: 1 }
        price: { $ref: '#/components/schemas/Money' }
    OutputLineItem:
      type: object
      additionalProperties: false
      required: [type, product]
      properties:
        type: { type: string, enum: [product] }
        product: { $ref: '#/components/schemas/OutputProduct' }
    OrderResponse:
      type: object
      additionalProperties: false
      required: [order]
      properties:
        order:
          type: object
          additionalProperties: false
          required: [id, customer, number, status, initiated_at, line_item_group]
          x-simile-constraints:
            - implies:
                when: { path: /status, equals: requires_payment }
                then:
                  all:
                    - { path: /sealed_at, state: non-null }
                    - { path: /paid_at, state: absent }
          properties:
            id: { type: string, pattern: '^or_[a-z0-9]{16}$' }
            customer:
              type: object
              additionalProperties: false
              required: [id]
              properties:
                id: { type: string, pattern: '^cu_[a-z0-9]{16}$' }
            number: { type: string }
            status: { type: string, enum: [draft, requires_payment, paid] }
            initiated_at: { type: string, format: date-time }
            sealed_at: { type: string, format: date-time }
            paid_at: { type: string, format: date-time }
            refunds:
              type: array
              items:
                type: object
                required: [id]
                properties: { id: { type: string } }
            line_item_group:
              type: object
              additionalProperties: false
              required: [line_items, total]
              properties:
                line_items:
                  type: array
                  minItems: 1
                  items: { $ref: '#/components/schemas/OutputLineItem' }
                total: { $ref: '#/components/schemas/Money' }
"#;
    let artifact = compile_artifact(openapi, None);
    let request = validate_request_body(
        &artifact,
        IncomingBody {
            operation: "POST /orders/create",
            content_type: Some("application/json"),
            bytes: br#"{
                "customer_id": "cu_0123456789abcdef",
                "number": "ORDER-2026-0042",
                "finalize": true,
                "line_items": [
                    {"type":"product","product":{"name":"Cocoa butter","quantity":2,"price":{"currency":"ghs","value":1250}}},
                    {"type":"product","product":{"name":"Body oil","quantity":3,"price":{"currency":"ghs","value":500}}}
                ]
            }"#,
        },
    )
    .unwrap_or_else(|error| panic!("{error}"))
    .unwrap_or_else(|| panic!("request body should be present"));

    for seed in 0..64 {
        let response = synthesize_response_with_seed(
            &artifact,
            ResponseSynthesisRequest {
                operation: "POST /orders/create",
                status: Some(200),
                content_type: Some("application/json"),
                request_body: Some(&request),
                request_parameters: None,
                body: None,
            },
            seed,
        )
        .unwrap_or_else(|error| panic!("seed {seed}: {error}"));
        let order = &response
            .value()
            .unwrap_or_else(|| panic!("response body should be present"))["order"];
        assert_eq!(order["status"], "requires_payment");
        assert!(order.get("sealed_at").is_some());
        assert!(order.get("paid_at").is_none());
    }

    let response = synthesize_response_with_seed(
        &artifact,
        ResponseSynthesisRequest {
            operation: "POST /orders/create",
            status: Some(200),
            content_type: Some("application/json"),
            request_body: Some(&request),
            request_parameters: None,
            body: None,
        },
        42,
    )
    .unwrap_or_else(|error| panic!("{error}"));
    let order = &response
        .value()
        .unwrap_or_else(|| panic!("response body should be present"))["order"];

    assert_eq!(response.soundness(), ResponseSoundness::RequestConstrained);
    assert_eq!(order["customer"]["id"], "cu_0123456789abcdef");
    assert_eq!(order["number"], "ORDER-2026-0042");
    assert_eq!(order["status"], "requires_payment");
    assert_eq!(
        order["line_item_group"]["total"],
        json!({"currency":"ghs","value":4000})
    );
    assert_eq!(
        order["line_item_group"]["line_items"][0]["product"]["name"],
        "Cocoa butter"
    );
    assert_eq!(
        order["line_item_group"]["line_items"][0]["product"]["quantity"],
        2
    );
    assert!(
        order["id"]
            .as_str()
            .is_some_and(|id| id.starts_with("or_") && id.len() == 19)
    );
    assert!(
        order["line_item_group"]["line_items"]
            .as_array()
            .is_some_and(|items| {
                items.iter().all(|item| {
                    item["product"]["id"]
                        .as_str()
                        .is_some_and(|id| id.starts_with("oli_") && id.len() == 20)
                })
            })
    );
    assert!(order.get("paid_at").is_none());
    assert!(order.get("refunds").is_none());

    let impossible = json!({
        "order": {
            "id": "or_0123456789abcdef",
            "customer": {"id": "cu_ffffffffffffffff"},
            "number": "RANDOM-ORDER",
            "status": "paid",
            "initiated_at": "2026-11-18T11:59:00Z",
            "paid_at": "2026-11-18T12:00:00Z",
            "refunds": [{"id": "re_unrelated"}],
            "line_item_group": {
                "line_items": [{"type":"product","product":{"id":"oli_0123456789abcdef","name":"Random","quantity":1,"price":{"currency":"ghs","value":1}}}],
                "total": {"currency":"ghs","value":1}
            }
        }
    });
    let repaired = synthesize_response_with_seed(
        &artifact,
        ResponseSynthesisRequest {
            operation: "POST /orders/create",
            status: Some(200),
            content_type: Some("application/json"),
            request_body: Some(&request),
            request_parameters: None,
            body: Some(&impossible),
        },
        42,
    )
    .unwrap_or_else(|error| panic!("{error}"));
    let repaired_order = &repaired
        .value()
        .unwrap_or_else(|| panic!("response body should be present"))["order"];
    assert_eq!(repaired_order["status"], "requires_payment");
    assert_eq!(repaired_order["number"], "ORDER-2026-0042");
    assert!(repaired_order.get("paid_at").is_none());
    assert!(repaired_order.get("refunds").is_none());
}

#[test]
fn returns_bodyless_responses_without_inventing_content() {
    let artifact = artifact();
    let response = synthesize_response(
        &artifact,
        ResponseSynthesisRequest {
            operation: "POST /orders",
            status: Some(204),
            content_type: None,
            request_body: None,
            request_parameters: None,
            body: None,
        },
    )
    .unwrap_or_else(|error| panic!("{error}"));

    assert_eq!(response.status(), 204);
    assert_eq!(response.media_type(), None);
    assert!(response.bytes().is_empty());
    assert_eq!(response.value(), None);
}

#[test]
fn rejects_request_context_from_another_operation() {
    let artifact = artifact();
    let request = validate_request_body(
        &artifact,
        IncomingBody {
            operation: "POST /orders",
            content_type: Some("application/json"),
            bytes: br#"{
                "customer": {"email": "buyer@example.com"},
                "amount": 4200,
                "secret": "do-not-reflect"
            }"#,
        },
    )
    .unwrap_or_else(|error| panic!("{error}"))
    .unwrap_or_else(|| panic!("request body should be present"));
    let result = synthesize_response(
        &artifact,
        ResponseSynthesisRequest {
            operation: "GET /reports",
            status: None,
            content_type: None,
            request_body: Some(&request),
            request_parameters: None,
            body: None,
        },
    );

    assert!(matches!(result, Err(Error::RequestContextMismatch { .. })));
}

#[test]
fn honors_hcl_status_selection() {
    let openapi = r#"
openapi: 3.1.2
info: { title: Jobs, version: 1.0.0 }
paths:
  /jobs:
    post:
      operationId: startJob
      responses:
        "201": { description: Completed }
        "202": { description: Accepted }
"#;
    let behavior = r#"
behavior "startJob" {
  response { status = 202 }
}
"#;
    let artifact = compile_artifact(openapi, Some(behavior));
    let response = synthesize_response(
        &artifact,
        ResponseSynthesisRequest {
            operation: "POST /jobs",
            status: None,
            content_type: None,
            request_body: None,
            request_parameters: None,
            body: None,
        },
    )
    .unwrap_or_else(|error| panic!("{error}"));

    assert_eq!(response.status(), 202);
}

#[test]
fn resolves_response_ranges_before_default() {
    let openapi = r#"
openapi: 3.1.2
info: { title: Jobs, version: 1.0.0 }
paths:
  /jobs:
    post:
      responses:
        "2XX": { description: Success }
        default: { description: Failure }
"#;
    let artifact = compile_artifact(openapi, None);

    for (requested, expected) in [(None, 200), (Some(207), 207), (Some(503), 503)] {
        let response = synthesize_response(
            &artifact,
            ResponseSynthesisRequest {
                operation: "POST /jobs",
                status: requested,
                content_type: None,
                request_body: None,
                request_parameters: None,
                body: None,
            },
        )
        .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(response.status(), expected);
    }
}

#[test]
fn gives_a_default_only_response_a_concrete_status() {
    let openapi = r#"
openapi: 3.1.2
info: { title: Jobs, version: 1.0.0 }
paths:
  /jobs:
    post:
      responses:
        default: { description: Unspecified outcome }
"#;
    let artifact = compile_artifact(openapi, None);
    let response = synthesize_response(
        &artifact,
        ResponseSynthesisRequest {
            operation: "POST /jobs",
            status: None,
            content_type: None,
            request_body: None,
            request_parameters: None,
            body: None,
        },
    )
    .unwrap_or_else(|error| panic!("{error}"));

    assert_eq!(response.status(), 500);
}

fn artifact() -> simile_artifact::Artifact {
    let source = r#"
openapi: 3.1.2
info: { title: Orders, version: 1.0.0 }
paths:
  /orders:
    post:
      operationId: createOrder
      requestBody:
        required: true
        content:
          application/json:
            schema:
              $ref: '#/components/schemas/OrderInput'
      responses:
        "201":
          description: Created
          content:
            application/json:
              schema:
                $ref: '#/components/schemas/Order'
        "204": { description: No content }
  /reports:
    get:
      responses:
        "200": { description: Ready }
components:
  schemas:
    OrderInput:
      type: object
      additionalProperties: false
      required: [customer, amount, secret]
      properties:
        customer:
          type: object
          additionalProperties: false
          required: [email]
          properties:
            email: { type: string, minLength: 3 }
        amount: { type: integer, minimum: 1 }
        secret: { type: string, writeOnly: true }
    Order:
      type: object
      additionalProperties: false
      required: [id, customer, amount, status, created, secret]
      properties:
        id: { type: string, example: ord_simile }
        customer:
          type: object
          additionalProperties: false
          required: [email, loyalty]
          properties:
            email: { type: string, minLength: 3 }
            loyalty: { type: string, enum: [new] }
        amount: { type: integer, minimum: 1 }
        status: { type: string, enum: [pending] }
        created: { type: integer, minimum: 1 }
        secret: { type: string, writeOnly: true }
"#;
    compile_artifact(source, None)
}

fn compile_artifact(openapi: &str, behavior: Option<&str>) -> simile_artifact::Artifact {
    let modules = behavior
        .map(|contents| vec![Source::new("behavior.hcl", contents)])
        .unwrap_or_default();
    let service = Compiler::new()
        .compile(CompileRequest {
            openapi: Source::new("service.yaml", openapi),
            modules,
            heuristic_policy: simile_heuristics::Policy::Standard,
        })
        .unwrap_or_else(|error| panic!("{error}"));
    decode(&encode(&service).unwrap_or_else(|error| panic!("{error}")))
        .unwrap_or_else(|error| panic!("{error}"))
}
