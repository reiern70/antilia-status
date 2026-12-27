# Working on Antilia Status

- `src/lib.rs` says how the parts work together. Each file names the issue that fills it; an issue writes in its own
  files, and in a shared one adds only its lines.
- The shared types and the tables (`src/monitor.rs`, `src/checks/mod.rs`, `src/incidents.rs`, `src/alerts/mod.rs`,
  `migrations/`) change after asking the lead. Until the first release the tables are one migration, changed in place.
- Public pages are below `/`, an administrator's below `/admin`.
- A reason of a failure is for the administrator. The public page, and anything it is made from, never has one, nor an
  address or a secret.
- A kind of monitor is a plugin: `docs/plugins.md` tells how to add one, and what to keep to.
- Charts are SVG drawn on the server (`src/chart.rs`), without a script.
- What Bails lacks, or what gets in the way, goes into the pull request under "Bails", with the evidence.
- Before a pull request: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` and `cargo test`.
- `tests/wasm.rs` builds the examples in WebAssembly, which needs `rustup target add wasm32-unknown-unknown`.
- Plugins in WebAssembly are the feature `wasm`, on by default. The program must build without it too:
  `cargo clippy --all-targets --no-default-features -- -D warnings`.
- The main paths in a real browser: `cargo test --test browser -- --ignored`, which needs Chrome or Chromium. The plain
  `cargo test` leaves them out; the continuous integration runs them.

## A release

1. Before the first: `Cargo.toml` takes Bails from crates.io, and `README.md`, `SECURITY.md` and `docs/installing.md` no
   longer say that there is no release, and tell where the binaries and the image are. From then on
   `migrations/0001_first_version.sql` never changes: each change of the tables is a migration of its own, or whoever
   updates loses their data.
2. The version in `Cargo.toml` and `Cargo.lock`, on `main`, and a tag of it there: `git tag v0.1.0 && git push origin
   v0.1.0`.
3. `.github/workflows/release.yml` builds the binaries for x86-64 and ARM, tries them, and puts them into a draft of a
   release, which only the maintainers see.
4. Read the draft, write what is new, and publish it on GitHub. That pushes the image to `ghcr.io`, made of the same
   binaries. A package there is private at first: after the first release, make it public in its settings.
