# IceAge plugin registry

`index.json` lists plugins people can install by name:

```bash
iceage plugins search lineage
iceage plugins install openlineage-emitter            # = registry:openlineage-emitter
```

The registry only points at releases. Each plugin lives in its author's repository, and its
author tags, builds, signs and supports it. IceAge maintainers review index entries, not plugin
code.

## Add your plugin

1. Publish a release from your repo (the templates in `templates/` include a release workflow):
   a tag `vX.Y.Z` with `<id>-<X.Y.Z>.iceage-plugin.tar.gz` and `SHA256SUMS` attached, or just a
   tag on a repo that has `iceage-plugin.yaml` at its root (or in `#<subdir>`).
2. Check it installs: `iceage plugins install github:<you>/<repo>@vX.Y.Z`.
3. Open a pull request adding one entry to `index.json`:

```json
{
  "id": "your-plugin-id",
  "source": "github:<you>/<repo>",
  "latest": "v0.1.0",
  "tier": "community",
  "kind": "wasi",
  "description": "One line on what it does",
  "capabilities": ["quality_check"],
  "homepage": "https://github.com/<you>/<repo>"
}
```

`cargo test -p iceage-ops registry_index_is_valid` checks the file: ids unique, sources parse,
no tag inside `source` (use `latest`), `verified` entries pin a key.

To ship a new version, open a PR that bumps `latest`. Installed copies never change by
themselves: operators run `iceage plugins update <id>` to see new tags and
`--to <tag> --yes` to move.

## Tiers

| tier | meaning |
|---|---|
| `community` | Listed after a review of the entry. Signature optional. |
| `verified` | The entry pins `publisher_key`. IceAge refuses any release of the plugin that is not signed by that key, so a compromised repo or tag cannot ship code under this name. |

To become `verified`, run `iceage plugins keygen`, add `publisher.key` to your manifest, sign
releases (`iceage plugins pack --signing-key-file`), and put the same public key in the entry.
