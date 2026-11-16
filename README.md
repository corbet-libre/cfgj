# cfgj

<!-- ccid:security:begin (rendered by ccid render; do not edit by hand) -->
**Security and dependencies:** watched by Renovate (with OSV vulnerability alerts); an update is merged only when its tests pass. See the [security policy](SECURITY.md).
<!-- ccid:security:end -->

Forgejo adapter for cfrg. Holds every Forgejo-specific rule (see the crate docs for the rate-limit signals and API quirks); core planners stay forge-independent.

This is one of the four drivers of [cfrg](https://git.corbet.ch/corbet-cid/cfrg): a library crate that talks to Forgejo (and Codeberg) and nothing else.
cfrg depends on it by pinned git revision; it is kept in its own repository so that it can be read, tested and reused on its own.

## What is here

Modules (`src/`): `native` (push-mirror and copy-receiver management), `settings`-side reads, `hooks` (webhook registration), `land` (merge when checks succeed), `contents` (file reads), `replica` (repository replication), `relay` and `relay_read` (issue, comment and pull request writes and reads for the relay).

## Build and test

```sh
cargo build
cargo test        # unit tests in src/ and tests/ against recorded fixtures and a local mock server (wiremock), no network and no credentials
```

Current stable Rust, no exact compiler pin. Credentials are passed in by the caller; the crate reads no environment variable
and no file of its own.

## Contributing and contact

Open an issue or a pull request on the copy you found this repository on. Changes are taken into the primary
(Forgejo) after review. This repository publishes no personal contact addresses; contact goes through the issue tracker.

## License

cfgj is licensed under LGPL-3.0-only WITH LGPL-3.0-linking-exception.
The license texts are in LICENSES/ and the per-file declarations in REUSE.toml.
