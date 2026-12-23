# Authenticated Async Callback Adapter (`examples/async-callback`)

<!-- catalog:start -->
[All guides](../../examples/README.md#all-guides) · [By capability](../../README.md#explore-by-capability) · **Starter** · 5 min · Local walkthrough

**Goal** — Run the callback tests locally.

**Flow** — Build request → sign → verify

**Requirements** — Python 3

**Run the tests** from the repository root

```sh
python3 -m unittest discover -s examples/async-callback -p 'test_*.py'
```

**Try changing it** — Add a test for a changed payload.

**Next** — [Wait for external work](../../examples/local-async-tools/README.md)
<!-- catalog:end -->

Standalone reference callback client and HMAC verification test suite.

## Run Tests

```sh
python3 -m unittest discover -s examples/async-callback -p 'test_*.py'
```
