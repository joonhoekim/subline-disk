# subline-disk

A terminal program that shows what fills a disk and deletes what you choose: build outputs, caches, old logs, and
whatever you find yourself while looking around. The command is `sld`. For automation, see [Agent CLI](#agent-cli).

It runs on Linux, on any distribution, and on macOS, in any terminal. It belongs to the Subline family by name only:
neither the Subline desktop nor subline-terminal is needed.

```
  Clean    Disk    History    Health    Benchmark                                 228G free of 316G
 ━━━━━━━━━━━━━━━━━━━━━━━━━──────────────────────────────────────────────────────────────────────────

 /  Find  s  Largest first  o  Any age  r  Rescan                                    changed    size
 ▾ Build outputs  5   2 marked · 4.7G                                                           5.6G
 [✓] ~/code/ink/target            Rust build               safe   +1.1G      4d  ━━━━━━━━━━     3.6G
 [✓] ~/code/site/node_modules     Node dependencies        safe             2mo  ━━━            1.1G
  –  ~/code/app/target            Rust build             in use           today  ━━╸            826M
 ▾ Strays  1                                                                                    2.5G
 [ ] ~/old-bench                  does not belong here ! review              4d  ━━━━━━╸        2.5G

 2 marked · 4.7G  d  Delete…  space  Mark  a  All safe  →  Look inside             ?  Keys  q  Quit
```

- **Clean** lists candidates. *safe* means that nothing is lost for good; *review* means look first.
- **Disk** measures everything and shows it as a map to walk through. Any folder can be marked there too.
- **History** shows what was deleted and how usage changed from day to day.
- **[Health](#drive-health)** checks physical drives, compares error counts and suggests what to do next.
- **[Benchmark](#benchmark)** measures read and write performance in a folder you choose.

Without a configuration it searches home for build outputs and caches. In the terminal UI, mark items and confirm
before anything is deleted.

## Install

```sh
cargo install --path .
```

For drive health, install [smartmontools](https://www.smartmontools.org/) with JSON support and put
`smartctl` on your PATH. Benchmarking uses [fio](https://fio.readthedocs.io/en/latest/fio_doc.html)
(Flexible I/O Tester) 3 or later. Both tools are optional.

If a tool is missing, its tab shows the install command for Debian and Ubuntu, Arch, Fedora or
macOS with Homebrew. Run it in another terminal, then press `r` in Health or `Enter` in Benchmark
to check again. Restart `sld` if your PATH changed.

On NixOS, press `n` in the affected tab to use `nix shell` for this session. Nix may download
packages to its store. Your profile and system configuration stay unchanged. Press `Esc` to cancel
while Nix is preparing the tool. Health repeats the check without sudo when `smartctl` is ready.
Benchmark waits for you to review and confirm the test. JSON commands never start Nix or install packages.

## Drive health

Open `sld --health` to check drives without scanning folders, or press `4` in the terminal UI.
Press `r` to repeat the check with your own permissions. If access is denied, press
`S` to use sudo for one check. The terminal UI stays under your account. Both discovery and individual reads
use `smartctl`. No self-test, benchmark or configuration change is requested.

The drive list stays at the top and compares capacity, temperature, estimated wear and health.
A dash means the value is unknown. **ALL** shows total physical capacity only when every drive reports
a size. Health uses decimal GB and TB. Each drive's summary also shows binary GiB or TiB.

With **ALL** selected, scroll from the overview of drive health, warnings and mounted filesystems
through each drive's **Summary**, **Trends** and **Attributes**. Select a drive with the up and down
arrows, `j` and `k`, or a click to see only its three sections. Press `a` to return to **ALL**.

When the drive list is too long to fit, use the wheel over the list to browse without changing
the selected drive. Scroll the report with the wheel over it or with Page Up and Page Down. Press Left or Right to scroll one line at a
time. Home and End go to the top and bottom. Press `[` or `]` to jump to the previous or next section.
Click a heading to collapse or expand that section, or press Space for the current section.
The shortcuts below expand the requested section and jump to it on the current drive. From the
overview, they take you to the first drive.

| Key | Section | Contents |
| --- | --- | --- |
| `s` | Summary | Firmware, interface, features, observed temperatures, lifetime transfers and advice where available |
| `t` | Trends | Temperature, wear, lifetime transfers and error counts across recorded checks |
| `i` | Attributes | ATA normalized values, thresholds and raw readings, or NVMe health log fields |

**Attributes** shows each reading alongside its meaning when space allows. For example, it compares
remaining NVMe spare capacity with the drive's warning threshold and decodes active critical warnings.
For ATA, the threshold applies to the normalized value. Check the manufacturer's documentation when
the raw value uses a model-specific encoding.
When comparable readings exist, the page also shows increases and unchanged nonzero counts for
media errors, pending sectors, reallocated sectors and offline uncorrectable sectors.

**Trends** lists the latest, minimum and maximum readings for the visible checks. Each graph has one
bar per check, oldest first. Gaps marked `×` indicate missing values. Time between checks can vary.

As you scroll, the drive name and section title stay visible along with the table's column headings
when space allows. As the window narrows, explanations can wrap and graphs move below the readings.
Very narrow windows stack the fields vertically.

Each [NVMe data unit](https://manpages.debian.org/unstable/libnvme-dev/nvme_smart_log.2.en.html) represents
512,000 bytes. A zero read or write count means the total is unavailable. Attributes keeps the raw zero.
Vendor-specific ATA counters without known units are left as reported.

On Linux, **Mounted at** shows one visible mount per filesystem that can be traced directly to the drive
or its partitions. A bind mount can represent the whole filesystem. Usage is the share of filesystem space
in use. **Reserved** shows free space unavailable to ordinary users when present. The percentage uses total
space, so it can differ from tools that exclude reserved blocks from the denominator.
Unmounted partitions and storage behind layers such as LVM or encryption may have no usage figures.

| Status | What it means |
| --- | --- |
| SMART passed | The drive reported a passing assessment or a clear NVMe warning field. Keep regular backups. |
| Attention | Check the findings, such as unreadable sectors, media errors or exhausted estimated write endurance. |
| Critical | The drive reported a failure, a threshold breach or an NVMe critical warning. Back up important data now. |
| SMART unavailable | There is no reliable verdict. Check the reason, such as permissions, standby or unsupported hardware. |

Measurements depend on the drive and its connection. Endurance used is the manufacturer's estimate and can
exceed 100%. It cannot predict a failure date. Linux can also show NVMe temperature and PCIe link details from
sysfs, even when SMART access is denied. The I/O pressure reading covers the whole system. It measures the
share of time when at least one task was waiting for I/O, averaged over a minute.

Each successful check keeps up to 90 samples of temperature, lifetime transfers, wear and errors under
`~/.local/state/subline-disk/health/`. A hash of the model and serial number identifies the drive even if its
device path changes. The serial number itself is omitted from files and reports. Drives without a usable
identity or counters skip comparison. A failed read leaves the previous sample intact.

Checks run on demand. For periodic samples, run `sld health` from your scheduler under the same account with
access to the devices. Save its JSON output if you want a longer history.

## Benchmark

Open `sld --benchmark [DIRECTORY]` or press `5`. The default target is the current directory. You can
use a writable folder on an external drive. Opening the tab does not start a test.

| Key | Action |
| --- | --- |
| `f` | Enter an existing directory. Relative paths and `~/` work. |
| `p` | Switch between Quick, Standard and Custom. |
| `-` and `+` | Change the file size from 64 MiB to 4 GiB in steps of four. |
| `[` and `]` | Choose one to five passes. Changing either setting selects Custom. |
| `Enter`, then `y` | Review the folder, file size and write volume, then confirm. |
| `Esc` | Cancel a pending or running test. |
| `u` | Switch between MB/s, IOPS and mean latency in microseconds. |
| `h` | Browse saved results with the arrow keys. Press `h` again to return. |

| Profile | File | Passes | Queue depths, sequential / random | Test writes |
| --- | --- | --- | --- | --- |
| Quick | 64 MiB | 1 | 1 / 1 | 80 MiB |
| Standard | 1 GiB | 3 | 1 and 8 / 1 and 32 | 6,240 MiB |
| Custom | 64–4,096 MiB | 1–5 | 1 and 8 / 1 and 32 | Shown before confirmation |

The test uses one private temporary file, with at least 256 MiB of extra free space required. Each pass
starts with a full sequential write. Each sequential job transfers the file size in 1 MiB blocks. Each
random job transfers 16 MiB in 4 KiB blocks over the same file. Each queue depth runs writes and reads
separately, with one worker thread. Results are arithmetic means across complete passes. The displayed
write volume counts test data. Actual device writes can differ. Tests can slow other work and add SSD wear.

fio uses direct I/O with `libaio` on Linux or `posixaio` on macOS. Unsupported filesystems or engines may
reject a test. The temporary file is removed on completion, cancellation or a reported failure. Only complete
tests enter the history in `~/.local/state/subline-disk/benchmarks.json`, which keeps the last 50 runs.

Comparisons require the same resolved directory, device identifier, profile, size, pass count and fio version.
On Linux a readable controller temperature sensor can supply a sampled peak. A throughput drop of at least
20% prompts a recheck. If the observed peak also rose by 5°C or more, the advice suggests repeating the test
after cooling. These observations alone cannot establish thermal throttling.

## Try it safely

```sh
tools/sandbox.sh
```

This runs `sld` in a made-up home with builds, caches and old files. Deleting there is real, but everything outside that
home is read-only. On Linux it needs [bubblewrap](https://github.com/containers/bubblewrap).

## Agent CLI

Run `sld help` for the JSON command reference. With no arguments, `sld` also returns that reference if stdin or stdout
is not a terminal. The subcommands below work with or without a terminal. They never prompt or call sudo.

```sh
sld list --safe --kind build --under "$HOME/code" --limit 10
sld inspect "$HOME/code" --limit 10
sld history --limit 5
sld health
sld benchmarks --limit 5
sld delete "$path"                  # preview a path returned by list
sld delete "$path" --apply "$token" # permanent removal, using data.token from the preview
```

Read one JSON object from stdout, including on failure. Branch on the exit status and `error.code`. Messages are for
diagnostics and may change.

```json
{"version":1,"command":"list","ok":true,"data":{"items":[],"total":0,"next_offset":null}}
```
```json
{"version":1,"command":"delete","ok":false,"error":{"code":"stale","message":"candidate changed or token invalid, preview again"}}
```

| Exit | Meaning |
|---|---|
| 0 | Success, including an empty page or a preview |
| 1 | Runtime error. A `delete_failed` may be partial. Check `error.freed_bytes` and rescan. |
| 2 | Invalid arguments |
| 3 | Deletion refused. Check the candidate and preview again if appropriate. |

`list`, `inspect`, `history` and `benchmarks` return up to 50 items by default. Pass a positive `--limit N` and use `next_offset` as
`--offset N` until it is null. Each call reads current data, so pages may shift. Sizes are bytes on disk. Times are
Unix seconds, with zero for an unknown change time.

- `list` orders candidates by size descending, then path. `--under PATH` filters the configured search to results at or
  below that path. `--kind` accepts `build`, `cache`, `installed`, `stray`, `extra` or `system`. System probes run only
  with `--system` or `--kind system` and when enabled in the config. `safe` describes the cleanup rule. `--safe` returns
  only candidates with `blocked: null`, which also excludes items in use, system commands and paths requiring sudo.
- `inspect PATH` measures a tree and returns its immediate children, largest first. Descend by calling it again on a
  child directory. A `Small` row groups files below 1 MiB. `has_denied` flags unreadable directories.
- `history` reads the deletion log newest first.
- `benchmarks` reads saved results newest first without running fio. Measurements include `bytes_per_sec`,
  `iops` and `latency_us`. `peak_temperature_c` is null when a temperature could not be observed.
- `health` returns `checked_at` in Unix seconds, `devices`, `io_stall_percent_60s` and a possible discovery
  `problem`. A successful command can report failing or inaccessible drives. Check each device's `status`
  (`passed`, `attention`, `critical` or `unavailable`), `problem`, `advice`, `previous` and `history_problem`.
  `capacity_bytes` is the drive size. Each entry in `filesystems` includes `mount`, `used_bytes`,
  `available_bytes` and `total_bytes`. An empty array means no usage data was available.
  `history` lists the available samples oldest first. `attributes` contains the reported SMART fields.
  Missing measurements are null. This command never asks for privileges.
- `delete` accepts one absolute UTF-8 candidate path without line breaks. A preview returns `dry_run: true`, `item` and
  `token`. Apply only after reviewing the preview. Both calls scan again and check protections. The token compares path,
  device, inode, kind, newest change time, file count and size. Changes that preserve those values can go undetected.
  Success returns `dry_run: false`, `path`, `freed_bytes` and whether the deletion was `recorded` in history.

The legacy `sld --list --json` still returns the full array. In the terminal UI, prefix a folder named like a command
with `./`, for example `sld ./list`.

## Use

```sh
sld                  # choose what to delete
sld PATH             # look at what fills PATH
sld --health         # open the Health tab directly
sld --benchmark DIR  # choose a benchmark folder and review settings
sld --list [--json]  # print the candidates; deletes nothing
```

The *Disk* tab shows a folder as a map: every folder is a rectangle as large as its share, with its contents drawn
inside. What can be deleted stands out by colour, or, after `s`, what nobody touched for long. The arrows go to the
rectangle beside, `Enter` and `Backspace` go into a folder and out. Where the screen is too small for the names, the map
is higher than the screen and scrolls; `+` makes it larger still. `m` changes to a list.

Everything on the screen can be clicked: a box or a right click marks, a double click looks inside, the wheel scrolls.
With the keyboard, `space` marks, `a` marks all that is safe, `d` deletes, `→` looks inside, and `?` shows all keys. To
select text with the mouse, hold `Shift` in most terminals.

In Clean's search field and Benchmark's folder field, use the arrow keys, Home and End to move the
cursor. Backspace and Delete remove one character at a time. Ctrl+U clears the field. Bracketed
pastes only enter text in an active field.

The pane with details is as wide as you drag its border, and `p` hides it. Clean and Disk each keep their own width. A
double click on the border gives the usual width again.

The interface follows the terminal's colours, including light backgrounds. If the terminal doesn't
report them, true-colour terminals use the dark Subline workbench palette and others use ANSI colours.
Set `SLD_THEME=default` to choose the workbench palette or `SLD_THEME=ansi` to use ANSI colours directly.

## What it finds

| Group | What | Kind |
|---|---|---|
| Build outputs | What tools make inside projects, see below | safe |
| | The same where something may be lost: `node_modules` without a lockfile, a virtual environment without a package list, finished system images, a folder with git work inside | review |
| Caches | Those of package managers, version managers, browsers, editors, Xcode, Steam shaders, and known programs in `~/.cache` and `~/Library/Caches` | safe |
| | Caches of other programs, Flatpak and Snap apps; conda packages, `~/.m2/repository`, crash dumps and reports, the trash | review |
| Versions and models | Each Rust toolchain, each version that nvm, pyenv, mise, asdf, SDKMAN and others installed, conda environments, parts of the Android SDK, emulators, Hugging Face, Ollama and other models, virtual machines; Xcode's device support files and archives, backups of iPhones | review |
| System | Package files of apt, pacman, dnf and zypper; Docker's build cache; unreferenced Nix store paths | safe |
| | Packages apt no longer needs, such as old kernels; earlier revisions of snaps; unused images and stopped containers of Docker and Podman; the systemd journal beyond 200M; earlier NixOS and nix-darwin generations; what `brew cleanup` removes; simulators that Xcode can no longer start | review |
| Strays | `*.log` in home, untouched for a month | safe |
| | Newer logs; downloads over 50M untouched for a month; what lies in folders you name | review |

Build outputs are known for these:

- **Systems languages:** Rust, C and C++ (CMake, Meson, GN, vcpkg, Buck), Zig
- **Web:** Node, Next.js, Nuxt, SvelteKit, Angular, Astro, Gatsby, Docusaurus, Storybook, Turborepo, Nx, Yarn
- **Python and science:** virtual environments, tox, Nox, Pixi, PDM, tool caches, Nextflow, Snakemake, W&B
- **JVM and mobile:** Gradle, Maven, sbt, Mill, Clojure, Android, Flutter, Swift packages, CocoaPods
- **Other languages:** .NET, PHP, Ruby, Haskell, OCaml, Elixir, Erlang, Gleam, Elm, PureScript
- **Games:** Unity, Unreal, Godot
- **Embedded and system images:** PlatformIO, Yocto, Buildroot, OpenWrt, Android itself, Vivado, Quartus
- **Infrastructure and contracts:** Terraform, Terragrunt, AWS CDK and SAM, Serverless, CI runners, Foundry, Hardhat
- **Documents:** Sphinx, MkDocs, Jekyll, Hugo

A folder's name alone is no proof. `target` counts only beside a `Cargo.toml` (or `pom.xml`, `build.sbt`), `Library` only
in a Unity project, `vendor` only with Composer's files. A folder that is a repository itself, or that has files tracked
by git, is never offered as a build output.

The rules are plain tables in [`rules/`](rules/README.md), one file for each family of tools. To teach sld another tool,
add a table there; the same `[[build]]` table works in your own configuration.

System items show up only when their program is installed, and are freed by its own command. The details show that
command before you run it.

## What it does not delete

- Home itself, your project roots, `~/.ssh`, `~/.gnupg`, `~/.config` as a whole, the Nix store, and system folders
- A folder that a running program uses, or that has something mounted inside; checked again right before deleting
- On macOS also `~/Library` and its main folders as such, keychains, what iCloud Drive and other cloud folders hold, and
  what Homebrew or MacPorts installed
- A path that is no longer the same folder as when it was found
- What `keep` names, and every folder that holds such a path

A container that uses a folder through a bind mount is not noticed. Stop it before you delete that folder.

Uncommitted files, unpushed commits and stashes of all git repositories inside a folder are
shown in red, and make it *review*. Whether a commit is pushed is judged from the last fetch.

There is no trash: the point is to get the space back.

## On macOS

- macOS keeps folders such as the trash, Mail and the data of other apps from the terminal, and asks before it opens
  Downloads or Documents. sudo does not change that. To see and delete everything, allow your terminal *Full Disk Access*
  in System Settings → Privacy & Security, and start it again. Without it these folders are *not readable*, and the trash
  is not offered.
- Less space may come back than was shown: copies made by the Finder share their blocks but count in full, and local
  Time Machine snapshots hold deleted files until macOS removes them. `tmutil listlocalsnapshots /` lists those.
- Files that are only in iCloud count as nothing, and looking at them does not download them.

## Paths owned by root

Folders you may not read are measured, and folders you may not change are deleted, through `sudo`. When sudo needs a
password, press `S`; the program never asks on its own except when you delete such a path. The part that runs as root
repeats all checks. It never runs git, because a repository can name programs that git would then run as root; such
repositories are only named, for you to check.

## Configuration

`~/.config/subline-disk/config.toml`, all of it optional:

```toml
system = true               # false leaves out package managers and services
projects = ["/data/src"]    # more places to search for build outputs
stray_in = ["~"]            # offer everything in these folders that is not a usual one
keep = ["~/scratch"]        # never delete these; * works here too

[[path]]                    # offer a path of your own
path = "/var/lib/machines/box/root/rel-*"   # * matches within one name
note = "old releases"
safe = false                # true lets `a` mark it
keep_newest = 2             # leave the two that changed last

[[build]]                   # teach it a build output; rules/README.md explains all keys
dirs = ["dist"]             # the folder…
beside = ["my-tool.toml"]   # …counts only next to this file
note = "my tool's build"
restore = "my-tool build"
```

Your own `[[build]]` tables come before the built-in ones, so they can also change how one is treated.

Deletions are recorded in `~/.local/state/subline-disk/removed.tsv` as time, bytes and path.
