---
title: Conformance suites
description: Turn executable provider examples into a deterministic compatibility gate.
---

A conformance suite is a directory of [reproduction bundles](/reproduction-bundles). Each bundle
is one executable claim: with this compiled service, normalized request, seed, and public control,
the operation produces this response.

```text
provider-examples/
├── create-order/
│   ├── bundle.json
│   ├── request.json
│   └── service.similec
└── decline-payment/
    ├── bundle.json
    ├── request.json
    └── service.similec
```

Run a directory or repeat bundle arguments:

```bash
simile conformance ./provider-examples
simile conformance ./create-order ./decline-payment
```

The command discovers direct child bundles, verifies every one independently, prints the operation
and bundle responsible for a failure, and exits unsuccessfully if any case diverges. JSON output is
available for CI:

```bash
simile --output json conformance ./provider-examples
```

Conformance proves that the published Simile artifact still satisfies those executable examples.
Providers should select cases that represent stable public promises: successful creation,
documented errors, lifecycle transitions, idempotency, and meaningful scenarios.

To run the same cases against a reference HTTP implementation, continue with
[Verify against a provider](/provider-verification). That comparison can reveal drift between the
registered artifact and observable provider behavior. Neither workflow reveals the provider's
private decision tree.
