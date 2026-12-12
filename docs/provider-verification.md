---
title: Verify against a provider
description: Run the same executable cases against Simile and a reference HTTP service.
---

`simile verify` checks whether a registered Simile service and a reference implementation satisfy
the same published behavior. It sends each request in a conformance suite to both implementations,
proves both response bodies against the current compiled contract, and records the result.

```bash
simile verify inttegro \
  --against https://sandbox.inttegro.com \
  --suite ./provider-examples
```

The command exits successfully only when every case is equivalent. This makes the same check useful
at a developer terminal, in a provider release process, or as a scheduled CI gate.

<Note>
  Verification sends real HTTP requests to the reference service. Use an account and endpoint where
  the suite may safely create, update, and delete data.
</Note>

## Prepare the cases

The suite contains ordinary [reproduction bundles](/reproduction-bundles). Capture one bundle for
each public promise that matters:

```bash
simile run ./openapi.yaml \
  --operation-id createOrder \
  --request ./requests/create-order.json \
  --seed 42 \
  --bundle ./provider-examples/create-order
```

Register the service definition you want to verify:

```bash
simile register inttegro --config ./Simfile
```

Verification uses the registration's current `.similec` artifact. The bundle supplies the exact
request, seed, scenario, and named outcome. A stable `operationId` lets Simile find the operation if
its structural route key changed after the bundle was captured.

## What Simile proves

For every case, Simile:

1. validates the recorded request against the current artifact;
2. executes the request through an in-memory instance of the registered service;
3. sends the same method, path, query, headers, cookies, and body to the reference URL;
4. validates both response bodies against the selected OpenAPI response schema; and
5. proves every applicable request-to-response relation.

The cases run in sorted bundle-path order. Simile state carries forward through that sequence, just
as state in the reference account may carry forward between requests.

Payload equality would produce false failures for generated identifiers, timestamps, and other
contract-permitted variation. Equivalence therefore requires both responses to satisfy the complete
public contract and share the same HTTP status, normalized media type, and body presence.

## Read the result

| Classification | Meaning |
| --- | --- |
| `equivalent` | Both implementations satisfied the response-body contract and selected the same public response signature. |
| `provider_drift` | The reference response violated the current compiled contract or a request-to-response relation. Check whether the provider changed or the registered definition became stale. |
| `simile_divergence` | Simile could not execute the case or produced a response outside its own compiled contract. |
| `inconclusive` | The reference request failed, its response could not be decoded, or both responses were valid but selected different signatures. |

Human output gives one line per case. Stable JSON output carries the same classifications:

```bash
simile --output json verify inttegro \
  --against https://sandbox.inttegro.com \
  --suite ./provider-examples
```

An inconclusive result asks for investigation. It does not silently choose one implementation as
the authority.

## Authenticate the reference request

Repeat `--header` for credentials or reference-only routing values:

```bash
simile verify inttegro \
  --against "$INTTEGRO_SANDBOX_URL" \
  --suite ./provider-examples \
  --header "Authorization=Bearer $INTTEGRO_SANDBOX_TOKEN" \
  --header "X-Test-Account=$INTTEGRO_TEST_ACCOUNT"
```

These overrides are sent only to the reference service. Header values are excluded from terminal
output and the verification manifest. Supply them through your CI system's secret store.

Redirects are left visible as responses, and the default request timeout is 30 seconds. Set another
bounded timeout when needed:

```bash
simile verify inttegro \
  --against https://sandbox.inttegro.com \
  --suite ./provider-examples \
  --timeout 60
```

## Save a verification manifest

Use `--report` to write a versioned JSON manifest:

```bash
simile verify inttegro \
  --against https://sandbox.inttegro.com \
  --suite ./provider-examples \
  --report ./artifacts/inttegro-verification.json
```

The manifest binds the result to:

- the Simile version;
- the registered service version and artifact digest;
- the reference URL;
- a digest of the complete suite;
- the verification time; and
- every case classification and contract-proof summary.

Simile creates the file atomically and refuses to replace an existing report. Preserve the suite
beside the manifest when another engineer needs to rerun the exact requests.

## Use it in CI

```bash
simile register inttegro --config ./Simfile

simile --output json verify inttegro \
  --against "$PROVIDER_SANDBOX_URL" \
  --suite ./provider-examples \
  --header "Authorization=Bearer $PROVIDER_SANDBOX_TOKEN" \
  --report "$CI_ARTIFACTS/provider-verification.json"
```

Run the check against a controlled reference account whose initial state is known. A scheduled job
can reveal provider or contract changes before application integration tests begin failing. Keep
the broad deterministic suite under [`simile conformance`](/conformance-suites), then use provider
verification for the smaller set of claims that benefit from live evidence.
