# Software updates from GitHub

OpenGear can update itself from the official release repository on GitHub:

<https://github.com/Betlund/opengear/releases>

The feature is user-initiated only. Nothing is checked or downloaded in the
background, and the official firmware check (Firmware page) and the software
check (Settings → Software update) are independent of each other.

## How it works

1. **Settings → Software update → Check for updates** queries
   `https://api.github.com/repos/Betlund/opengear/releases/latest`.
   Only a newer `vX.Y.Z` release is offered; drafts and pre-releases are
   ignored.
2. The release must contain the binary asset
   `opengear-x86_64-unknown-linux-gnu` and a `SHA256SUMS` file (or the GitHub
   asset digest).
3. **Download & install** fetches the asset, enforces a maximum size, verifies
   the SHA-256 checksum and validates that the bytes are a Linux x86-64 ELF
   executable.
4. If the running executable's directory is writable (for example a build under
   `target/release` or `~/.local/bin`), the binary is replaced atomically:
   temp file → fsync → rename, with the previous binary kept as
   `<name>.old`. Press **Restart now** to start the new version.
5. If the running executable is in a root-owned directory such as
   `/usr/local/bin`, the verified binary is saved to
   `$XDG_DATA_HOME/opengear/updates/opengear-<version>` and the UI shows the
   exact install command instead. OpenGear never escalates privileges itself.

The updater intentionally only trusts the release checksum. It does not execute
arbitrary downloaded code: the file is only moved into place after the checksum
and ELF validation succeed.

## Release process (maintainers)

Pushing a tag that matches `v*` runs
`.github/workflows/release.yml`, which builds with
`--features firmware-updater`, produces the two assets and publishes a GitHub
Release:

```bash
./scripts/package-release.sh   # local build + dist/ assets (optional check)
git tag v0.1.4
git push origin v0.1.4
```

The workflow can also be started manually with a tag name
(`workflow_dispatch`). The GitHub token used by Actions only needs
`contents: write`, which is set in the workflow.

## Limitations

- x86-64 Linux only (the release asset name is architecture-specific).
- An AppImage or distribution package manager should manage updates on systems
  where `/usr/local/bin` is root-owned; OpenGear offers the manual command
  instead of asking for administrator rights from the GUI.
- The update check needs HTTPS access to `api.github.com` and
  `github.com`/`objects.githubusercontent.com` for the asset download.
