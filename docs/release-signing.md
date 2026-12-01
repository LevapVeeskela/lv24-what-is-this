# Release signing and the updater

The updater trusts exactly one thing: a `release.json` whose detached Ed25519
signature verifies against a public key compiled into the binary. Everything
else — the GitHub API response, asset URLs, `checksums.txt`, the MSIX
certificate — is untrusted input.

## Trust root: `TRUSTED_RELEASE_KEYS`

`crates/wit-update/src/manifest.rs`:

```rust
pub const TRUSTED_RELEASE_KEYS: &[&str] = &[];
```

The array is **intentionally empty** in this build. An empty list means every
`what-is-this update` and every background check refuses with

```
update: this build has no trusted release keys; reinstall from a signed release
```

so a build that was never signed cannot be lured into installing an unsigned
release. The owner must:

1. Generate the offline release key (below).
2. Paste the base64 public key into the array.
3. Cut a new signed release; installed builds only accept releases signed by a
   key they already embed.

Several keys may be listed to rotate without breaking installed builds: add
the new key, ship a release signed with it, and remove the old key only after
every supported build embeds the new one.

## Generate the key (offline)

```sh
cargo run -p wit-release-tools -- keygen --out ~/release-signing.key
```

- The tool refuses to overwrite an existing file and refuses to write inside a
  git work tree (it walks up looking for `.git`) unless `--force` is passed.
- The file contains the base64 32-byte Ed25519 seed. On Unix it is written
  with mode `0600`.
- Keep it in a password manager or hardware-backed store. **Never commit it**
  and never keep a copy inside this repository.
- The command prints the base64 public key and the exact
  `TRUSTED_RELEASE_KEYS` line to paste.

## Sign a release

```sh
# Build the manifest from the already uploaded assets.
cargo run -p wit-release-tools -- manifest \
  --version 0.1.0 --channel stable --min-config-version 1 \
  --asset "cli,windows,x86_64,what-is-this-windows-x86_64.zip,https://github.com/<owner>/<repo>/releases/download/v0.1.0/what-is-this-windows-x86_64.zip,<sha256>" \
  --asset "cli,linux,x86_64,what-is-this-linux-x86_64.zip,https://github.com/<owner>/<repo>/releases/download/v0.1.0/what-is-this-linux-x86_64.zip,<sha256>" \
  --out release.json

cargo run -p wit-release-tools -- sign --key ~/release-signing.key --manifest release.json
# -> release.json.sig
```

`sign` validates the manifest before signing and signs the **exact bytes** of
`release.json` prefixed with:

```
lv24-what-is-this release manifest v1\n
```

The prefix domain-separates release manifests so the key cannot be used to
sign anything else that would verify as a manifest.

Verify locally with the public key(s):

```sh
cargo run -p wit-release-tools -- verify \
  --manifest release.json --signature release.json.sig \
  --key <base64-public-key>
```

## GitHub Actions

`.github/workflows/release.yml` runs on `v*` tags and:

1. builds `what-is-this` and `what-is-this-mcp` on `windows-latest` and
   `ubuntu-latest` (free runners only; macOS is deferred to phase 2),
2. packages one flat `.zip` per platform,
3. writes `checksums.txt`,
4. generates `release.json` from the uploaded asset URLs,
5. signs it with `WIT_RELEASE_SIGNING_KEY` (the base64 seed, stored as a
   repository secret and passed through `--key-env`, never written to disk),
6. publishes the release with `gh release create` (prerelease when the tag
   contains `-`).

The owner should enable the repository's **immutable releases** setting once:
published assets then cannot be replaced, which is what makes a pinned tag
meaningful.

There is no MSIX asset yet: publishing a signed sparse package requires a
code-signing certificate. The manifest schema already carries the `msix` kind,
and an unsigned/missing MSIX is a warning for the updater, never a failure.

## What the updater enforces at runtime

- HTTPS only (plain HTTP is accepted for loopback hosts so tests can use a
  local mock server).
- Manifest ≤ 1 MiB, signature ≤ 4 KiB, release list ≤ 8 MiB, artifact
  ≤ 256 MiB, unpacked archive ≤ 512 MiB and ≤ 256 flat entries.
- Release tag == manifest version; manifest channel == GitHub prerelease flag;
  release selection by semantic version, never upload time.
- `stable` refuses prereleases; `beta` accepts both.
- SHA-256 from the signed manifest is checked before staging and again before
  apply; a mismatch deletes the partial download.
- Archive entries must be flat safe file names; nested or traversal entries
  reject the archive.
- Apply renames the current file to `<name>.previous` and moves the new file
  into place; a failure restores the already-replaced files, so a failed
  update leaves the current build working. `update --rollback` restores the
  `.previous` copies and keeps them for retries.
- The GitHub token (`WIT_GITHUB_TOKEN`, `GITHUB_TOKEN`, `GH_TOKEN`, then the
  `github/token` keychain entry) is only attached to API requests, never to
  asset downloads.

## Environment seams

| Variable | Meaning |
| --- | --- |
| `WIT_UPDATE_DIR` | Override the staging directory (default: `%LOCALAPPDATA%\LV24\WhatIsThis\updates`, `~/Library/Caches/by.lv24.what-is-this/updates`, `$XDG_CACHE_HOME/what-is-this/updates`). |
| `WIT_NO_UPDATE` | Truthy (`1`, `true`, `yes`, `on`) disables the background check; an explicit `update` still runs. |
| `WIT_UPDATE_REPO` | Override `owner/name` for releases (test/maintainer seam). |
| `WIT_UPDATE_API_BASE` | Override the GitHub API root (test seam; plain HTTP only for loopback). |
| `WIT_GITHUB_TOKEN` / `GITHUB_TOKEN` / `GH_TOKEN` | API token, in that order of precedence. |

## Not implemented yet (tracked for the release milestone)

- Windows detached retry helper for binaries locked by a long-lived process
  (MCP server, Explorer surrogate) for up to 120 s. Today a locked file makes
  apply fail, and the failure path restores the current build.
- MSIX re-registration (`Add-AppxPackage -ExternalLocation`) after an update.
- The desktop app's own check/banner; the update crate is ready for it and the
  single-flight lock in `last-check.json` is designed to be shared.
