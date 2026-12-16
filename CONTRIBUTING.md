# Contributing to Apprise

Thank you for your interest in contributing to this Rust port of Apprise!

We welcome bug reports, feature requests, documentation improvements, and new
notification plugins. Please follow the guidelines below to help us review and
merge your contributions smoothly.

Upstream [Apprise](https://github.com/caronc/apprise) is the specification:
a plugin here should accept the same URLs and send the same requests as its
upstream counterpart. Issues that only affect this port belong in
[this repository](https://github.com/ENK0DED/apprise/issues).

---

## Quick Checklist Before You Submit

- Your code is formatted and passes clippy:
  ```bash
  cargo fmt --all -- --check
  cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
  ```

- Your changes are covered by tests, and the test suites pass (see
  [Running Tests](#running-tests)).

- A new plugin follows the [plugin conventions](#adding-or-changing-a-plugin).
- Your commit message is descriptive.

---

## Local Development Setup

### System Requirements

- Rust >= 1.100.1 (install via [rustup](https://rustup.rs/))
- [Bun](https://bun.sh/) 1.4.5 for the NAPI bindings, type checks and tests
- Node.js 25 or later for the native smoke test (CI uses Node.js 26)
- `git`

### One-Time Setup

```bash
git clone https://github.com/ENK0DED/apprise.git
cd apprise

# Verify Rust toolchain
cargo check --locked --workspace

# Install JS dependencies (for NAPI bindings)
cd crates/apprise-napi
bun install --frozen-lockfile
```

---

## Running Tests

The core library has optional Cargo features, so test it with the default
features, with none, and with the ones that are off by default:

```bash
cargo test --locked -p apprise-core                             # default features
cargo test --locked -p apprise-core --no-default-features       # every optional feature off
cargo test --locked -p apprise-core --features desktop,blink1   # adds desktop notifications and Blink(1)
cargo test --locked -p apprise-core --features pgp,amqp         # adds PGP/MIME email and AMQP 1.0
cargo test --locked -p apprise-cli                              # the command line tool
```

The PGP tests (`utils::pgp`, and the PGP/MIME email and Delta Chat tests)
and the AMQP 1.0 tests (`notify::amqp::v10`) only run with `pgp,amqp`.

While working on one plugin, run just its tests:
```bash
cargo test --locked -p apprise-core --lib notify::gotify
```

For the NAPI bindings:
```bash
cd crates/apprise-napi
bun run build:debug
bun run typecheck
bun test
npm run test:node
```

NAPI-RS regenerates `index.js` and `index.d.ts` during both debug and release
builds. Commit changes to those files alongside the binding API or version
change that produced them.

`bun run typecheck` runs `bun check -p .` for the binding and its declarations,
then `bun check -p __test__` for the Bun and Node.js tests. Both projects use
`noEmit`.
The generated JavaScript loader carries `@ts-nocheck`. The Node.js smoke
test checks the runtime exports against the declarations and sends one
test message to a temporary HTTP server on the loopback interface.
TypeScript is pinned to `7.1.1-rc` for compatibility checks with the
standalone compiler.

Releases publish to npm through trusted publishing: the publish job signs in
with its GitHub OIDC token, so there is no npm token secret, and npm attaches
provenance by itself. Each package (`@enk0ded/apprise` and every
`@enk0ded/apprise-<platform>`) needs `ENK0DED/apprise` with the `CI.yml`
workflow set as its trusted publisher on npmjs.com.

CI runs `cargo test --locked --workspace --exclude apprise-napi`, the core tests in
the other three feature sets above and the lint steps below. It builds
the CLI with desktop support on Windows and runs the
desktop tests there, builds and runs the Docker image, builds the bindings for
every platform they ship for and tests them on Linux, macOS and Windows, and
checks every npm package's contents before publishing.

The man page is generated: edit `packaging/man/apprise.md`, then run
`packaging/man/build.sh` (it needs Docker) and commit all three files. CI
fails when `apprise.1` or `apprise.1.html` no longer match their source.

---

## Linting & Formatting

The workspace tracks stable Rust with Edition 2024 and shares its lint
settings across all three crates. Rustfmt uses two spaces and a maximum
width of 160 columns. CI treats Rust and documentation warnings as errors.

```bash
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo clippy --locked -p apprise-core --all-targets --no-default-features -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --locked --workspace --no-deps --all-features
cd crates/apprise-napi
bun lint
bun run format:check
```

In the binding package, `bun lint` runs Oxlint and `bun run format:check`
checks formatting with Oxfmt. Use `bun run format:oxfmt` to apply fixes to
the hand-written TypeScript and JSON files. Oxfmt skips the generated loader
and declarations. `bun run format` also runs rustfmt and Taplo.

---

## Project Structure

- `crates/apprise-core` -- Core notification library; plugins live in `src/notify/`
- `crates/apprise-cli` -- CLI binary (`apprise`)
- `crates/apprise-napi` -- Node.js native binding (NAPI-RS), published as `@enk0ded/apprise`
- `packaging/man` -- the man page

---

## Adding or Changing a Plugin

Start from an existing plugin such as `notify/gotify.rs` or `notify/prowl.rs`
(`prowl.rs` has complete send tests), and from the upstream plugin and its
tests (`apprise/plugins/<name>.py`, `tests/test_plugin_<name>.py`).

- **The plugin file**: `crates/apprise-core/src/notify/<name>.rs` (a
  directory with a `mod.rs` for large ones, such as `matrix/` or `email/`).
  It holds a struct with `from_url(&ParsedUrl) -> Option<Self>`, returning
  `None` wherever upstream rejects the URL, `static_details()`, and an
  `impl Notify` that overrides the limits and formats upstream's class sets.
- **Registration**, kept in alphabetical order:
  - `pub mod <name>;` in `notify/mod.rs`;
  - `collect!(<name>::<Type>::static_details());` in `all_service_details()`
    in `notify/registry.rs`;
  - `reg!(<name>::<Type>::from_url, "<schema>", ...);` in `build_registry()`
    in `notify/registry.rs`, with every schema alias upstream accepts;
  - a rule in `NATIVE_URLS` (`notify/registry.rs`) if upstream recognises
    the service's own `https://` URLs.
- **Common URL options** (`format`, `overflow`, `emojis`, `store`, `tz`,
  `retry`, `wait`, `optional`, `redirect`, `cto`, `rto`, `verify`) are parsed
  for every plugin in `notify/options.rs`; don't parse them again. Routing
  tags come from `url.tags()`.
- **HTTP**: build clients with `build_client(verify)`, send
  `User-Agent: APP_ID`, and wrap every fixed service address in
  `service_base("https://api.example.com")` so tests can redirect it.
- **Secrets**: never log tokens, passwords or keys at any level; log request
  errors with `crate::error::loggable_http_error(&e)`.
- **Heavy dependencies** go behind a Cargo feature, as `pgp`, `amqp` and
  `matrix-e2ee` do.

### Tests

Tests live in a `#[cfg(test)] mod tests` at the bottom of the plugin file.
Cover every valid and invalid URL from upstream's tests, the exact request
each send makes (method, path, headers and payload), and failure handling
(non-2xx responses, bad JSON, error codes in a 200 response).

Never call real services. Run sends against a local `wiremock::MockServer`
inside `crate::notify::with_test_base(server.uri(), svc.send(&ctx))`:

```rust
let server = MockServer::start().await;
Mock::given(method("POST"))
  .and(path("/publicapi/add"))
  .respond_with(ResponseTemplate::new(200))
  .expect(1)
  .mount(&server)
  .await;
assert!(crate::notify::with_test_base(server.uri(), svc.send(&ctx)).await.unwrap());
```

Match mock requests by method and path, and give GET mocks a path too; never
rely on the position or total count of received requests. Other processes can
send stray requests to local ports and break such tests. Raw-socket fakes
(SMTP, IRC, MQTT, ...) should likewise ignore connections that do not speak
their protocol.

---

## How to Contribute

1. **Fork the repository** and create a new branch.
2. Make your changes.
3. Run the checks listed above.
4. Submit a pull request (PR) to the `master` branch.

GitHub Actions will run tests and lint checks on your PR automatically.

---

## Thank You

Your contributions make Apprise better for everyone -- thank you!

See [ACKNOWLEDGEMENTS.md](./ACKNOWLEDGEMENTS.md) for a list of contributors.
