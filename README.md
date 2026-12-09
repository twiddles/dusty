# Dusty

Dusty is a terminal disk usage analyzer for macOS, Linux, and Windows. Open a directory to see which folders take up the most space, or print a list of the largest files anywhere beneath it.

```sh
dusty --read-only .    # Browse the current directory with deletion disabled
dusty --top 10 .       # Print its ten largest files and exit
```

![Dusty listing directory names, sizes, item counts, and each entry’s share of disk usage](screenshot.png)

## What's new

**v0.8.0** is the first release of the Rust rewrite. The browser now puts file names first and shows more columns as the terminal widens. [Release and downloads](https://github.com/twiddles/dusty/releases/tag/v0.8.0)

- **Find large files across folders.** Press `/`, type part of a name or path, and press Enter to select a match in its folder. For a report you can pipe or save, use `--top N`.
- **See what changed since the last scan.** Press `r` to compare the current folder’s size and item count with the previous scan. Esc cancels a rescan and keeps your listing and selection.
- **Control what can be deleted.** Use `--read-only` to turn off both deletion commands. In a writable session, Dusty asks you to type the name before permanently deleting a directory with excluded or unreadable contents.
- **Recognize the path in an error.** If you pass a file where Dusty expects a directory, the message shows the path as you typed it, including on Windows.

## Install

Download and extract the archive for your operating system and processor. Each release includes SHA-256 checksums.

| Platform | x86-64 (Intel or AMD) | ARM64 |
| --- | --- | --- |
| macOS | [Intel Mac](https://github.com/twiddles/dusty/releases/latest/download/dusty_Darwin_x86_64.tar.gz) | [Apple silicon](https://github.com/twiddles/dusty/releases/latest/download/dusty_Darwin_arm64.tar.gz) |
| Linux | [x86-64 tar.gz](https://github.com/twiddles/dusty/releases/latest/download/dusty_Linux_x86_64.tar.gz) | [ARM64 tar.gz](https://github.com/twiddles/dusty/releases/latest/download/dusty_Linux_arm64.tar.gz) |
| Windows | [x86-64 zip](https://github.com/twiddles/dusty/releases/latest/download/dusty_Windows_x86_64.zip) | [ARM64 zip](https://github.com/twiddles/dusty/releases/latest/download/dusty_Windows_arm64.zip) |

From the extracted folder, run `./dusty --read-only ~/Downloads` on macOS or Linux. In Windows PowerShell, run `.\dusty.exe --read-only "$HOME\Downloads"`. To use `dusty` from any directory, put the executable in a directory on your `PATH`.

If you have Rust 1.88 or later, you can install the release with Cargo.

```sh
cargo install --locked --git https://github.com/twiddles/dusty.git --tag v0.8.0 dusty
```

## Explore a directory

Run `dusty` to scan the current directory, or supply a path. During the scan, Dusty shows file and directory counts, bytes scanned, and the largest entries found so far. The browser opens with the largest entries first.

| Key | In the browser |
| --- | --- |
| ↑ / ↓ or `k` / `j` | Move the selection. The mouse wheel also scrolls. |
| Enter, →, or `l` | Open the selected directory. |
| Backspace, ←, or `h` | Go to the parent directory. Use `~` to return to the scan root. |
| PgUp / PgDn | Move one page. Use Home / End or `g` / `G` for the first or last entry. |
| `s` / `n` | Sort by size or name. Press the same key again to reverse the order. |
| `/` | Search the scanned files beneath the current directory. |
| `r` | Rescan the current directory. |
| `d` | Move the selection to Trash or the Windows Recycle Bin after confirmation. |
| `D` | Permanently delete the selection after confirmation. |
| `?` | Show keyboard shortcuts. |
| `q` or Ctrl+C | Quit. |

The finder shows up to 100 files in descending size order. It matches relative paths case-insensitively, so a folder name can narrow the results too. Use ↑ and ↓ to choose a result, Enter to reveal it, Ctrl+U to clear the query, or Esc to return.

## Reports and scan filters

To find the largest files in a project while skipping dependencies and Git history, run this from its root.

```sh
dusty --top 20 --exclude node_modules --exclude .git .
```

The report prints one size and relative path per line, largest first. If entries are unreadable, Dusty prints the available results, reports the partial scan on stderr, and exits with status 1.

| Option | Effect |
| --- | --- |
| `--top N` | Print up to N regular files recursively and exit. N must be positive. |
| `--exclude GLOB` | Skip matching file or directory names at any depth. Repeat for more patterns and quote wildcards, e.g. `--exclude '*.tmp'`. |
| `--no-hidden` | Skip names that begin with a dot. |
| `--threads N` | Set the maximum concurrent directory reads. The default is four times the available CPU count, capped at 128. |
| `--read-only` | Disable both trash and permanent deletion in the browser. |
| `--help` / `--version` | Show command help / print the version. |

## Reading the totals

On macOS and Linux, Dusty measures allocated disk space. On Windows, it measures logical file size, so a sparse or compressed file can appear larger than the space it occupies on disk. Sizes use binary units such as KiB and MiB. Each hard link counts separately.

A directory’s item count includes all scanned descendants. On wider screens, **% dir** shows the entry’s share of its parent’s size, while the bar compares it with the largest sibling. A trailing `/` marks a directory and `@` marks a link. The scanner treats symlinks and Windows junctions as leaves. Entries marked `!` have unreadable content.

When entries are excluded or unreadable, the header shows the **Scanned** total and the excluded and unreadable counts. An excluded directory counts once.

### Deleting from a partial scan

Deleting a directory affects **everything inside it**, including entries hidden by a scan filter. Dusty requires you to type the selected name before permanent deletion if any of its contents were excluded or unreadable. The same confirmation applies to selections larger than 1 GiB or with more than 5,000 descendants.

To keep an item recoverable, use `d`. On macOS and Linux, the item must be on the same volume as the Trash directory. On Windows, the volume must have a Recycle Bin.

## Build from source

With Rust 1.88 or later installed, clone the repository and build the release binary.

```sh
git clone https://github.com/twiddles/dusty.git
cd dusty
cargo build --release --locked
```

Run `./target/release/dusty` on macOS or Linux, or `.\target\release\dusty.exe` in PowerShell. On macOS and Linux, `make build` also places a copy at `./dusty`. Use `make test` for the test suite and `make lint` for Clippy and formatting checks.

## License

[MIT](LICENSE)
