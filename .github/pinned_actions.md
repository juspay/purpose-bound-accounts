# Pinned GitHub Actions

Every `uses:` in `.github/workflows` and `.github/actions` is pinned to a full
commit SHA, with the release tag as a trailing comment
(`uses: owner/repo@<sha> # vX.Y.Z`). The in-repo action is referenced as
`$/.github/actions/setup-toolchain`, which GitHub resolves to this repository at
the running commit. The org-wide zizmor check fails on any unpinned reference.
This table maps each SHA back to its release.

To update an action: pick the new tag, resolve it with
`git ls-remote https://github.com/<owner>/<repo> refs/tags/<tag> 'refs/tags/<tag>^{}'`
(for an annotated tag use the `^{}` line, which is the commit), then update every
reference and this table. Also check each step's `with:` inputs against
`action.yml` at the new SHA. To check locally: `uvx zizmor .` from the repo root.

| Action | Tag | Commit |
| --- | --- | --- |
| actions/checkout | [v4.4.0](https://github.com/actions/checkout/releases/tag/v4.4.0) | [11d5960a326750d5838078e36cf38b85af677262](https://github.com/actions/checkout/commit/11d5960a326750d5838078e36cf38b85af677262) |
| browser-actions/setup-chrome | [v1.7.3](https://github.com/browser-actions/setup-chrome/releases/tag/v1.7.3) | [c785b87e244131f27c9f19c1a33e2ead956ab7ce](https://github.com/browser-actions/setup-chrome/commit/c785b87e244131f27c9f19c1a33e2ead956ab7ce) |
| docker/build-push-action | [v6.19.2](https://github.com/docker/build-push-action/releases/tag/v6.19.2) | [10e90e3645eae34f1e60eeb005ba3a3d33f178e8](https://github.com/docker/build-push-action/commit/10e90e3645eae34f1e60eeb005ba3a3d33f178e8) |
| docker/login-action | [v3.7.0](https://github.com/docker/login-action/releases/tag/v3.7.0) | [c94ce9fb468520275223c153574b00df6fe4bcc9](https://github.com/docker/login-action/commit/c94ce9fb468520275223c153574b00df6fe4bcc9) |
| docker/setup-buildx-action | [v3.12.0](https://github.com/docker/setup-buildx-action/releases/tag/v3.12.0) | [8d2750c68a42422c14e847fe6c8ac0403b4cbd6f](https://github.com/docker/setup-buildx-action/commit/8d2750c68a42422c14e847fe6c8ac0403b4cbd6f) |
| extractions/setup-just | [v2.0.0](https://github.com/extractions/setup-just/releases/tag/v2.0.0) | [dd310ad5a97d8e7b41793f8ef055398d51ad4de6](https://github.com/extractions/setup-just/commit/dd310ad5a97d8e7b41793f8ef055398d51ad4de6) |
| mlugg/setup-zig | [v2.2.1](https://github.com/mlugg/setup-zig/releases/tag/v2.2.1) | [d1434d08867e3ee9daa34448df10607b98908d29](https://github.com/mlugg/setup-zig/commit/d1434d08867e3ee9daa34448df10607b98908d29) |
| Swatinem/rust-cache | [v2.9.3](https://github.com/Swatinem/rust-cache/releases/tag/v2.9.3) | [d1527c8f67ef9af357290475d4af4b0fab8f12e0](https://github.com/Swatinem/rust-cache/commit/d1527c8f67ef9af357290475d4af4b0fab8f12e0) |

Rust is not installed by an action: `rustup toolchain install` reads
`rust-toolchain.toml`.

## Tools fetched as release binaries

These are downloaded with `curl`, checked against a SHA-256 kept next to the
version, and installed into `/usr/local/bin`. To bump one, change the version and
replace the checksum with `sha256sum` of the new release asset.

| Tool | Version | Where |
| --- | --- | --- |
| cocogitto (`cog`) | 7.0.0 | `ci.yml`, Conventional Commit Check |
| process-compose | v1.103.0 | `setup-toolchain` |
| TigerBeetle | 0.16.78 | `setup-toolchain` |

## Versions kept in step by hand

- TigerBeetle: `TB_VERSION` in `setup-toolchain` ↔ the `+0.16.78` suffix of
  `tigerbeetle-unofficial-sys` in `Cargo.lock`.
- Zig: `version:` of `mlugg/setup-zig` in `setup-toolchain` ↔ the Zig tarball in
  the `Dockerfile` ↔ `zig_0_14` in `flake.nix`. CI and the Dockerfile both set
  `ZIG_PATH=/opt/zig/zig`.
- just: `just-version:` in `setup-toolchain` is pinned on its own; the Nix shell
  takes `just` from `flake.lock`.
