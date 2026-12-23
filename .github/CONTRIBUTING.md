# Contributing

Thanks for considering contributing to Moidify!

## Bugs & Features

Open a [GitHub issue](https://github.com/Moid-M/moidify/issues). Include:
- What you expected vs what happened
- Steps to reproduce
- Server logs if relevant (`journalctl -u moidify.service -n 50`)

## Pull Requests

Keep them focused — one feature or fix per PR. If adding a feature, open an issue first to discuss.

## Development setup

```bash
git clone https://github.com/Moid-M/moidify.git
cd moidify
cargo build            # or: ./start.sh (debug build, background, /tmp/moidify.log)
./target/release/moidify-server
```

Quality checks (also run by CI, please keep them green):

```bash
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test
```

## Cutting a release (maintainers)

Releases publish the precompiled binaries that `install.sh` and
`moidify update` download by default:

1. Bump `version` in `Cargo.toml` **and** `version.txt` (the
   `version_txt_matches_cargo` test keeps them in sync) and update the
   version references in `README.md` and `docs/`.
2. Merge to `main` and wait for CI to go green.
3. Tag and push: `git tag vX.Y.Z && git push origin vX.Y.Z`.
4. The `Release` workflow gates on fmt/clippy/test, builds the four
   assets (Linux x86_64/aarch64/armv7 static musl + Windows x64) and
   creates the GitHub Release with `SHA256SUMS.txt`.

The tag must equal `v<Cargo.toml version>` — the workflow fails
otherwise. Triggering the same workflow via `workflow_dispatch` runs the
whole pipeline except the publish step, for testing workflow changes.
Asset names must stay stable across releases: `install.sh` and
`update.sh` fetch them through `releases/latest/download/<asset>`.

## Code style

- Rust: follow existing patterns in the codebase
- JavaScript: vanilla JS, no framework, no build step
- No comments unless the logic is genuinely non-obvious
- No external dependencies unless absolutely necessary
