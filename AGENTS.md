# AGENTS.md — conchy-files

Instructions for AI coding agents working in `/home/michael/Projects/conchy/conchy-files`.

`conchy-files` is the Rust/GPUI file manager, disk-usage analyzer (treemap & type breakdown), `org.freedesktop.FileManager1` service, and `org.conchy.Portal.FilesHost` UI host (`FileChooser` / `AppChooser`) for **Conchy OS**.

---

## Shared Conchy OS Rules

- **Rolling release**: Conchy OS is a rolling distribution with date-based packaging (`YYYYMMDD`) and no semantic OS release version numbers. Do not introduce version-tag release workflows, versioned changelogs, or milestone version numbers. (`Cargo.toml` keeps `version = "0.1.0"` solely because Cargo requires a semver field.)
- **Rust-only for our own code**: write all Conchy OS components in pure Rust. Never introduce GTK or Qt dependencies into first-party code.
- **One utility = one task**: `conchy-files` handles interactive file management, directory space analysis, `FileManager1`, and portal file/app picker dialogs (`FilesHost`). Keep KDL config storage/daemon logic in `conchy-config`, portal routing in `conchy-portal`, shell/notifications in `conchy-shell`, compositor logic in `conchy-wm`, and batch renaming (`thunar-sbr`) in its own utility.
- **Target OS priority**: **Void Linux (`glibc` / `runit` / `xbps`) first**, **Arch Linux second**. Never add `systemd`-only assumptions.
- **Git workflow**: single long-lived branch `main`. Work on short-lived PR branches and delete them after merge. Never force-push `main`, and do not run `git commit` or `git push` unless explicitly instructed.
- **Roadmap workflow**: project-wide task tracking, `depends`, architectural `decisions`, and `done_when` criteria live in [`../conchy-os/ROADMAP.md`](../conchy-os/ROADMAP.md) and [`../conchy-os/roadmap.json`](../conchy-os/roadmap.json) (see [`../conchy-os/.agents/skills/conchy-dev/SKILL.md`](../conchy-os/.agents/skills/conchy-dev/SKILL.md)). Do not modify `../conchy-os` or sibling repositories unless explicitly tasked to do so.
- **Mandatory Rust verification** after every code change (zero warnings):
  ```sh
  cargo fmt --all -- --check
  cargo clippy --workspace --all-targets -- -D warnings
  cargo test --workspace
  ```

---

## Safety Rules (CRITICAL)

- **Never touch the live user session**:
  - Do **NOT** invoke `hyprctl`, send IPC to the user's running compositor, or kill/restart live session processes (`conchy-wm`, `conchy-shell`, `conchy-session`, `conchy-config`).
  - Do **NOT** write to `~/.config`, `~/.local`, `~/.cache`, `/usr`, `/etc`, or sibling repositories (`../conchy-config`, `../conchy-portal`, `../conchy-os`, etc.).
- **Do NOT run `--service` or `--resident` against the live session bus**:
  - Never run `conchy-files --service` or `conchy-files --resident` while `org.conchy.Portal.FilesHost` or `org.freedesktop.FileManager1` is active on the host `DBUS_SESSION_BUS_ADDRESS`. Doing so contests live portal/file-manager D-Bus names, touches the single-instance socket (`$XDG_RUNTIME_DIR/conchy-files.sock`), and (`--resident`) spawns an invisible `conchy-files-keepalive` GPUI window.
- **Isolate XDG directories (and D-Bus)**:
  - Whenever running automated tests, examples, or CLI checks that read or write config, cache, thumbnails, or trash, isolate `XDG_CONFIG_HOME`, `XDG_CACHE_HOME`, `XDG_DATA_HOME`, and `XDG_STATE_HOME` inside a temporary directory created with `mktemp -d` (and clean it up afterward).
  - **The `dconf` / `gsettings` trap**: redirecting `XDG_CONFIG_HOME` alone does **not** isolate GLib/`dconf`/`gsettings` subprocesses while `DBUS_SESSION_BUS_ADDRESS` points to the host session bus. Always unset `DBUS_SESSION_BUS_ADDRESS` (`env -u DBUS_SESSION_BUS_ADDRESS`) or run inside an isolated `dbus-run-session` with `GSETTINGS_BACKEND=memory` when any command or child process could touch D-Bus or `dconf`.
- **Do NOT modify host user files during automated tests**:
  - Never modify `~/.config/mimeapps.list` (`apps::set_default`), `~/.config/conchy/files.kdl` (`settings`), `~/.cache/conchy-files` (`cache::DiskCache::default_dir()`), `~/.cache/thumbnails` (`thumbs`), or `~/.local/share/Trash` (`trash`) during automated tests or verification runs.
- **Never use `pkill -f` matching your own command**: a broad `pkill -f` pattern can match the calling shell or command line itself.
- **Never load unverified `.so` files**: do not test with untrusted shared libraries or `LD_PRELOAD`.

---

## Repository Specifics (`conchy-files`)

### Sibling Path Dependencies

`Cargo.toml` (`edition = "2024"`) uses two local path dependencies:
- `conchy-config = { path = "../conchy-config" }`
- `conchy-portal-proto = { path = "../conchy-portal/crates/proto" }`

Ensure both sibling repositories are checked out adjacent to `conchy-files` locally and in CI, and never modify them when tasked only with `conchy-files`.

### `Cargo.lock` Pinning Constraint

- As documented in `README.md`, `libc` is pinned at **`0.2.188`** in `Cargo.lock` because `xattr 0.2.3` (pulled transitively by `gpui 0.2.2`) fails to compile with `libc 0.2.191`.
- **NEVER run `cargo update` globally.** Update individual dependencies selectively (`cargo update -p <crate>`) and preserve the `libc 0.2.188` pin.

### Comment & Documentation Language

- **Comment language: Russian.** Every new code comment (`//`), doc comment (`///`, `//!`), test failure message, and internal documentation update in `conchy-files` must be written in **Russian**, matching the existing codebase.
- Preserve existing unrelated comments and docstrings.

### Code & Resource Layout

- `src/lib.rs` — core non-UI library modules (`analysis`, `apps`, `cache`, `devices`, `dir`, `fm1`, `icons`, `instance`, `layout`, `mime`, `model`, `notify`, `ops`, `pick`, `portal_host`, `places`, `remote`, `scan`, `search`, `settings`, `thumbs`, `trash`, `treemap`, `uca`, `watch`) and `percent_decode`.
- `src/main.rs` — CLI entrypoint (`--select`, `--service`, `--resident`, `-h`/`--help`), single-instance socket (`$XDG_RUNTIME_DIR/conchy-files.sock`), `FilesHost` & `FileManager1` registration, GPUI `Application` loop.
- `src/ui/` — GPUI UI (`mod.rs`, `view.rs`, `actions.rs`, `panel.rs`, `devices.rs`, `network.rs`, `openwith.rs`, `search.rs`, `grid.rs`, `dnd.rs`, `dialogs.rs`, `field.rs`, `picker.rs`, `appchooser.rs`).
- `examples/` — benchmarks and cache inspection tools (`scan_bench.rs`, `cache_bench.rs`, `cache_info.rs`, `list_bench.rs`).
- `data/` — `conchy-files.desktop` and `org.freedesktop.FileManager1.service`.
- `docs/thunar-port.md` — Thunar parity notes and architecture decisions.

### Void Linux Build Dependencies

On Void Linux (`glibc`), GPUI and X11/Wayland bindings require:

```sh
xbps-install -y rust cargo git bash zstd \
  pkg-config gcc clang cmake \
  wayland-devel libxkbcommon-devel libxcb-devel \
  xcb-util-devel xcb-util-wm-devel xcb-util-keysyms-devel \
  xcb-util-renderutil-devel xcb-util-image-devel \
  libX11-devel libXext-devel libXcursor-devel libXi-devel libXrandr-devel \
  fontconfig-devel freetype-devel vulkan-loader-devel
```

Optional runtime tools: `sshfs` (SFTP), `rclone` (SMB/FTP/WebDAV), UDisks2 (devices).

### Verification, Examples, and CI

```sh
# Mandatory verification checks
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings

# Run unit tests isolated from host XDG dirs and live session D-Bus
TMP_XDG="$(mktemp -d)"
env -u DBUS_SESSION_BUS_ADDRESS \
  XDG_CONFIG_HOME="$TMP_XDG/config" \
  XDG_CACHE_HOME="$TMP_XDG/cache" \
  XDG_DATA_HOME="$TMP_XDG/data" \
  XDG_STATE_HOME="$TMP_XDG/state" \
  cargo test --workspace
rm -rf "$TMP_XDG"

# Non-destructive benchmarks & cache inspection (isolate XDG_CACHE_HOME for cache_info)
cargo run --release --example scan_bench -- /path/to/dir
cargo run --release --example cache_bench -- /path/to/dir
cargo run --release --example list_bench -- /usr/lib
XDG_CACHE_HOME="$(mktemp -d)" cargo run --release --example cache_info
```

Void Linux CI runs in `.github/workflows/ci.yml` inside `ghcr.io/void-linux/void-glibc-full:latest` and enforces `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace`.
