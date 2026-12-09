# Dusty

**D**irectory **U**sage **ST**atistics s**Y**stem

A fast, safe, terminal-based directory size analyzer — like `ncdu` or TreeSize, written in Rust. Scan a directory, see where the space went, and reclaim it without leaving the terminal.

## Screenshot

![Dusty in action](screenshot.png)

## Features

- **Find large files** — press `/` to rank files across the current directory and its subdirectories. Type part of a name or path to narrow the list, then press Enter to reveal the file in its folder.
- **Quick terminal report** — `dusty --top 20 ~/Downloads` prints a ranked list with relative paths and IEC sizes, including when piped.
- **Read-only exploration** — `--read-only` disables trash and permanent deletion throughout an interactive session.
- **Parallel scanning** — a bounded Rayon worker pool reads directories concurrently and uses metadata from the directory listing where the OS provides it
- **Safe by default** — symlinks, junctions and other reparse points appear as leaves. Dusty rechecks the path and entry type before deleting a selection
- **Delete to trash** — `d` moves items to the Recycle Bin (Windows) / Trash (macOS, freedesktop.org spec on Linux); `D` deletes permanently, and large permanent deletes require typing the item's name
- **Live scan progress** — smooth spinner, live file/dir/byte counters, the directory currently being read, and the largest completed items so far
- **Readable bars** — size bars scale to the largest sibling with ⅛-cell resolution, so relative sizes stay visible even in flat directories
- **Item counts** — every directory shows its cumulative number of descendants
- **ncdu-style keymap** — paging, `g`/`G`, sort by size or name with same-key reversal, rescan, help overlay, mouse wheel
- **Error visibility** — unreadable directories are marked with `!` and counted in the header instead of silently shown as empty
- **Adapts to your terminal** — light and dark color schemes, responsive layout, name truncation, cursor marker that survives `NO_COLOR`
- **Human-readable IEC sizes** — B, KiB, MiB, GiB, TiB (the math is base-1024, so the labels say so)
- **Honest accounting** — on Linux/macOS sizes are allocated disk usage (`st_blocks`, like `du`), so sparse files and `/proc` pseudo-files don't inflate totals; Windows uses apparent size

## Installation

### Download Pre-built Binary (Recommended)

Grab the archive for your platform from the [Releases page](https://github.com/twiddles/dusty/releases) (e.g. `dusty_Linux_x86_64.tar.gz`, `dusty_Darwin_arm64.tar.gz`, `dusty_Windows_x86_64.zip`).

**Linux x86_64**

```bash
curl -L https://github.com/twiddles/dusty/releases/latest/download/dusty_Linux_x86_64.tar.gz | tar -xz dusty
sudo mv dusty /usr/local/bin/
```

**Windows**

Download the `.zip`, extract `dusty.exe`, and add it to your PATH.

### Install with Cargo

```bash
cargo install --locked --git https://github.com/twiddles/dusty.git dusty
```

### Build from Source

```bash
git clone https://github.com/twiddles/dusty.git
cd dusty
cargo build --release --locked
./target/release/dusty --read-only ~/Documents
```

On macOS or Linux, `make build` also copies the release binary to the project root. Run it with `./dusty ~/Documents`.

## Usage

```bash
dusty                     # scan the current directory
dusty ~/Documents         # scan a specific directory
dusty --exclude node_modules --exclude .git ~/projects
dusty --no-hidden ~       # skip dot-files and dot-directories
dusty --threads 64 /mnt/nas   # more concurrent reads for high-latency storage
dusty --read-only ~/Documents
dusty --top 20 --exclude .git ~/projects
dusty --version
```

### Flags

| Flag | Effect |
|------|--------|
| `--exclude <glob>` | Skip entries whose name matches the glob (repeatable) |
| `--no-hidden` | Skip hidden (dot-prefixed) files and directories |
| `--threads <n>` | Max concurrent directory reads (default 4×CPU, capped at 128. Try 64+ for network drives, 2–4 for spinning disks) |
| `--read-only` | Browse with deletion disabled |
| `--top <n>` | Print the largest N scanned regular files recursively, then exit. Unreadable entries produce a partial report and exit status 1 |
| `--version` | Print version and exit |

### Keyboard Controls

| Key | Action |
|-----|--------|
| `↑` / `k`, `↓` / `j` | Move cursor |
| `→` / `Enter` / `l` | Enter selected directory |
| `←` / `Backspace` / `h` | Go back to parent directory |
| `PgUp` / `PgDn` | Page up / down |
| `g` / `Home`, `G` / `End` | Jump to top / bottom |
| `~` | Jump back to the scan root |
| `d` | Move selected item to trash (with confirmation) |
| `D` | Delete permanently (large items require typing the name) |
| `s` | Sort by size (press again to reverse) |
| `n` | Sort by name (press again to reverse) |
| `/` | Find the largest files under the current directory |
| `r` | Rescan the current directory and show the change in size and item count |
| `Esc` during a rescan | Cancel and return to the previous listing and selection |
| `?` | Help overlay |
| Mouse wheel | Scroll |
| `q` / `Ctrl+C` | Quit |

The finder shows up to 100 results in descending size order. The search matches relative paths case-insensitively and uses the existing scan. Use the arrows or page keys to select a result, Enter to reveal it, Esc to return, or Ctrl+U to clear the query.

### Reading the display

The browser lists names first. Wider terminals add descendant counts, each entry's share of the current directory, and a bar scaled to the largest sibling. The arrow beside a column heading indicates the sort order. A trailing `/` marks directories, `@` marks links, and `!` marks unreadable content.

When scan filters skip entries or a read fails, the summary shows the scanned size and the number of excluded or unreadable entries. An excluded directory counts once. Moving or deleting a directory affects its entire contents. Dusty shows this in the confirmation and requires the directory name for permanent deletion when the scan was partial.

## Technical Details

- Rust 1.88 or later, built with Cargo.
- Ratatui renders the terminal interface and Crossterm handles keyboard, mouse and resize events.
- A fixed-size Rayon pool scans directory handles. The interface reads progress counters and the five largest completed entries while workers build the tree.
- Each node stores its base name. The browser reconstructs paths on demand and retains each visited directory's cursor.

## Limitations

- Hard links are counted once per link (no inode deduplication)
- On Windows, sizes are apparent (logical) sizes — sparse or NTFS-compressed files may show larger than the space they occupy; on Linux/macOS allocated disk usage is reported instead
- Trash requires the target to be on the same volume as the trash directory on macOS/Linux; cross-volume items report a clear error and can be deleted permanently with `D`
- On Windows volumes without a Recycle Bin (network drives, some removable media), `d` refuses rather than silently deleting — use `D` there

## Non-goals

Dusty aims to be small, safe and fast — not WizTree. Raw MFT parsing, archive browsing, export formats, config files and treemaps are intentionally out of scope.

## Development

```bash
make build        # Build for current platform
make test         # Run tests
make lint         # Check formatting and run Clippy
make help         # All targets
```

Tagging a release with `vX.Y.Z` builds archives and SHA-256 checksums for Linux, macOS and Windows on x86_64 and ARM64. A manual run of the release workflow builds downloadable artifacts.

For a local cross-build, install the Rust target, its linker and its platform SDK, then run `cargo build --locked --release --target <triple>`. The `make build-all` target accepts a space-separated `TARGETS` override.

## License

MIT License — see [LICENSE](LICENSE).
