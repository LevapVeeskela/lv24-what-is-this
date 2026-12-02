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
4. generates `release.json` from the predictable download URLs
   (`.../releases/download/<tag>/<asset>`), before the assets are uploaded,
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
  local mock server). `ReleaseManifest::validate()` runs the same rule, so
  `wit-release-tools manifest` cannot emit an asset list the updater would
  refuse at download time.
- Manifest ≤ 1 MiB, signature ≤ 4 KiB, release list ≤ 8 MiB, artifact
  ≤ 256 MiB, unpacked archive ≤ 512 MiB and ≤ 256 flat entries.
- Release tag == manifest version; manifest channel == GitHub prerelease flag;
  release selection by semantic version, never upload time.
- `stable` refuses prereleases; `beta` accepts both.
- A repository with no releases, or whose releases are all at or below the
  running version, is reported as **up to date** (exit 0). A release newer than
  the running build that cannot be verified — no `release.json`, unsigned,
  unknown key, tampered body, missing this platform's asset — is a hard error
  even when an older valid release exists, so a newer broken release is never
  reported as "up to date". A valid older release that is still newer than the
  running build is offered as the update.
- SHA-256 from the signed manifest is checked when the archive is staged and
  **again immediately before the archive is unpacked**, i.e. at apply time; a
  mismatch refuses the staged file and nothing is installed.
- Archive entries must be flat safe file names; nested or traversal entries
  reject the archive.
- Apply and rollback are serialised by `apply.lock` next to the installed
  binaries (not in the staging directory, so two updaters with different
  `WIT_UPDATE_DIR` values still share it): a second `update --yes` or
  `update --rollback` while an apply is running is refused instead of renaming
  files concurrently. A lock older than 6 hours is treated as abandoned and
  taken over once; the owner is re-read after creation and before a takeover,
  and the takeover is an atomic rename.
- Apply renames the current file to `<name>.previous` and moves the new file
  into place. A pre-existing older `.previous` is kept aside until the whole
  apply succeeds. If any file fails, the files already replaced are restored,
  the files this apply created are removed and the older backups are put back,
  so the directory equals its pre-apply state. If something cannot be restored,
  the error returns the exact file names and where the copies were kept; the
  pre-apply copy at `<name>.previous` is never overwritten by an older backup.
- On Unix the executable bit recorded in the zip (`unix_mode`) is preserved
  while unpacking, and `fs::copy` propagates it to the installed file, so an
  updated binary stays executable. Archives without Unix metadata keep the
  process default mode.
- `update --rollback` restores the `.previous` copies and keeps them for
  retries.
- The GitHub token (`WIT_GITHUB_TOKEN`, `GITHUB_TOKEN`, `GH_TOKEN`, then the
  `github/token` keychain entry) is attached **only** to GitHub API requests,
  and only when the request targets the configured API origin
  (`WIT_UPDATE_API_BASE`, default `https://api.github.com`); a mismatched
  origin is refused before the request is sent. Manifest, signature and archive
  downloads are always unauthenticated, so a `browser_download_url` chosen by
  an untrusted response can never receive the token. A cross-host redirect of
  an API request cannot forward it either: `reqwest` strips sensitive headers
  when the host changes (covered by a test).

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
  apply fail, and the failure path restores the pre-apply directory (including
  removing files the release would have added).
- Crash or power-loss recovery: the rollback above covers an **error return**,
  not a process killed mid-apply. A hard kill can still leave
  `<name>.previous`, a hidden `.<name>.previous-<pid>` backup and a missing or
  mixed file; startup recovery (a `pending-apply` marker resumed or reverted at
  launch) is part of the same follow-up as the detached retry helper and is not
  implemented.
- MSIX re-registration (`Add-AppxPackage -ExternalLocation`) after an update.
- The desktop app's own check/banner; the update crate is ready for it and the
  single-flight lock in `last-check.json` is designed to be shared.
