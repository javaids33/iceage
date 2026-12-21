# Contributing to IceAge

Thanks for helping. Bug reports, documentation fixes and pull requests are all welcome. For a
security problem, do not open an issue: follow [.github/SECURITY.md](.github/SECURITY.md).

By taking part you agree to follow the [Code of Conduct](CODE_OF_CONDUCT.md).

## Before you start

- For a bug, open an issue with the bug report form: the version or commit, what you ran, what you
  expected and what happened.
- For a new feature or a large change, open an issue first so we can agree on the approach before
  you write much code. Small fixes can go straight to a pull request.

## Set up

You need:

- **Rust** (stable), with `rustfmt` and `clippy` (`rustup component add rustfmt clippy`)
- **`protoc`**, the Protocol Buffers compiler (`protobuf-compiler` on Debian/Ubuntu, `protobuf`
  on Homebrew)
- **Node.js 20+** and npm, for the web UI
- **Python 3.12** for the starter plugin tests
- **Docker** with Compose v2, to run the quickstart stack

## Run what CI runs

CI ([.github/workflows/ci.yml](.github/workflows/ci.yml)) runs these on every pull request. Run
them locally before you push.

**Rust**, from the repository root. The server embeds `web/dist` when it compiles, so build the
web UI first, or create a placeholder the way CI does:

```bash
mkdir -p web/dist && echo '<!doctype html><title>IceAge</title>' > web/dist/index.html

cargo fmt --all -- --check
cargo clippy --workspace --all-targets
cargo test --workspace
```

Clippy should not add new warnings.

**Web UI**, in `web/` (the `build` script type-checks with `tsc --noEmit` before building):

```bash
cd web
npm ci
npm run build
```

**Starter plugin** (Windows: use `python` instead of `python3`):

```bash
python3 -m unittest discover -s plugins/dbt-iceage -p "test_*.py" -v
```

**Compose files**, if you changed them:

```bash
docker compose -f docker-compose.quickstart.yml config --quiet
docker compose -f docker-compose.quickstart.yml --profile ha config --quiet
```

## Try your change

The quickstart stack runs MinIO, two Iceberg REST catalogs, LakeSail and IceAge on `127.0.0.1`:

```bash
docker compose -f docker-compose.quickstart.yml up -d --build
docker compose -f docker-compose.quickstart.yml exec iceage iceage demo seed-multibranch
# open http://127.0.0.1:18095
```

`--build` compiles your working tree into the IceAge image. To iterate faster, start only the
other services and run IceAge natively; see
[Build and run from source](README.md#2-build-and-run-from-source):

```bash
docker compose -f docker-compose.quickstart.yml up -d minio minio-init iceberg-rest iceberg-rest-b sail
cargo run -p iceage-cli -- serve --bind 127.0.0.1:18095
```

`tests/` is a separate crate of live tests that talk to that stack (catalogs on `18181`/`18182`,
Spark Connect on `15051`). With the stack running: `cd tests && cargo test`.

`docker compose -f docker-compose.quickstart.yml down -v` removes the stack and its data.

## Pull requests

- Keep each pull request to one change, with a title that says what it does.
- Add or update tests for behaviour you change. Security-relevant routes have tests that list every
  route and its required role (see [docs/SECURITY.md](docs/SECURITY.md#tests)); a new
  state-changing route needs an entry there.
- Update the docs in the same pull request when behaviour, flags or defaults change. Add a line
  under *Unreleased* in [CHANGELOG.md](CHANGELOG.md) for anything a user would notice.
- Never commit secrets, tokens, credentials, personal paths or local editor and agent settings.

## Writing docs and claims

The README and docs keep what has been run separate from what is an idea. When you describe a
feature, say what was tested and against what (for example "tested with the Apache Iceberg REST
fixture and LakeSail 0.8.0"); put plans and untested options in
[docs/ROADMAP.md](docs/ROADMAP.md) or mark them clearly as not tested.

## Changes to Apache Iceberg itself

IceAge is independent of the Apache Iceberg project. If a change needs something from the Iceberg
spec, such as a standard Puffin blob type for a table's code, it has to be proposed and discussed
on the Iceberg dev mailing list (see the [Iceberg community page](https://iceberg.apache.org/community/))
and go through that project's process. Please do not open spec proposals upstream on IceAge's
behalf; open an issue here first so we can coordinate. Bug fixes to Iceberg, PyIceberg or engines
can go upstream directly.

## Licence

IceAge is licensed under the [Apache License 2.0](LICENSE). By submitting a contribution you agree
that it is licensed under the same terms (section 5 of the licence). There is no CLA, and a DCO
sign-off is not required.
