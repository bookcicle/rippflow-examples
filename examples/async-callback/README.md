# Authenticated Async Callback Adapter (`examples/async-callback`)

<!-- catalog:start -->
[All examples](../../README.md) · **Starter** · About 5 min · Local walkthrough

**Goal** — Run the callback tests locally.

**Flow** — Build request → sign → verify

**Requirements** — Python 3

First command from the repository root with prerequisites installed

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
