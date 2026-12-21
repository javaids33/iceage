# IceAge plugin template: Rust → WASI quality check

A complete plugin in about 60 lines of Rust. IceAge runs it inside wasmtime with no network,
no host filesystem and a fuel and memory limit, so operators can install it without trusting
native code.

## Make it yours

1. Copy this directory into a new repository.
2. Rename `id`, `name` and `description` in `iceage-plugin.yaml` and `name` in `Cargo.toml`.
3. Change `check()` in `src/main.rs`. Rows arrive in `inputs.data.rows` (the `data:` queries in
   the manifest decide which rows). Return `status` `passed` or `failed` plus `checks`.
4. Build and test:

   ```bash
   ./build.sh                          # needs: rustup target add wasm32-wasip1
   iceage plugins test . --strict      # manifest, health_check, every fixture
   ```

5. Release: push a tag `v0.1.0` that matches `version: 0.1.0`. The workflow in
   `.github/workflows/release.yml` builds, tests, packs and uploads
   `<id>-<version>.iceage-plugin.tar.gz` plus `SHA256SUMS`.

Operators install it with:

```bash
iceage plugins install github:<you>/<repo>@v0.1.0            # shows permissions
iceage plugins install github:<you>/<repo>@v0.1.0 --approve  # installs, pinned by digest
iceage hooks add --name my-check --point pre-merge --kind plugin \
  --command 'plugin/my-iceage-check/check {"column":"id"}' --critical
```

## Signing (recommended)

```bash
iceage plugins keygen --out publisher.key      # prints the public key
```

Put the public key under `publisher.key` in the manifest, store the private key as the
`ICEAGE_PUBLISHER_KEY` repository secret, and the release workflow signs every package. IceAge
then refuses any release of this plugin that is not signed by that key.

## Listing it in the registry

Open a pull request against `registry/index.json` in the IceAge repo adding:

```json
{"id": "my-iceage-check", "source": "github:<you>/<repo>", "latest": "v0.1.0",
 "tier": "community", "kind": "wasi", "description": "Fails a Data PR when a column has NULLs"}
```

You keep maintaining the plugin in your repo; the registry only points at your tags.
