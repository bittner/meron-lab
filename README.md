# Meron Lab

Experimental frontends for [Meron](https://github.com/nonbili/meron).
Each experiment lives in its own directory and talks to the shared
`meron-core` process. Feature coverage varies by frontend.

## GNOME

[gnome/](gnome/) is a native Rust client using GTK 4, libadwaita, and WebKitGTK.
Keep the two checkouts side by side, for example in `~/repo/meron` and
`~/repo/meron-lab`. For a different layout, export `MERON_DIR` as the
absolute path to the Meron checkout before building.

From the lab root, run the following with Rust and the GTK, libadwaita,
WebKitGTK 6.0 and D-Bus development packages installed. On Nix, enter
`nix-shell gnome/shell.nix` first.

```sh
cargo build --locked --manifest-path "${MERON_DIR:-../meron}/meron-core/Cargo.toml"
MERON_PROFILE=meron-lab cargo run --locked --manifest-path gnome/Cargo.toml
```

The example uses a separate mail profile. Without `MERON_PROFILE`, debug
builds use `meron-dev` and release builds use `meron`. Set `MERON_CORE_BIN`
at launch to use a different core executable. The Meron checkout is still
needed at build time for metadata, translations and shared constants.

## Development

Local builds use the current Meron working tree. CI checks out the commit
in [meron.rev](meron.rev) alongside the lab. After testing against a newer
published Meron commit, update the pin from the lab root with
`git -C "${MERON_DIR:-../meron}" rev-parse HEAD > meron.rev`.

Run the GNOME checks from `gnome/`.

```sh
cargo fmt --check
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

To check staged Rust formatting and whitespace before committing, run
`git config core.hooksPath .githooks` from the lab root.
