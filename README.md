# subline-disk

A terminal program that shows what fills a disk and deletes what you choose: build outputs, caches, old logs, and
whatever you find yourself while looking around. The command is `sld`. For automation, see [Agent CLI](#agent-cli).

It runs on Linux, on any distribution, and on macOS, in any terminal. It belongs to the Subline family by name only:
neither the Subline desktop nor subline-terminal is needed.

```
  Clean    Disk    History                                                        228G free of 316G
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

Without a configuration it searches home for build outputs and caches. In the terminal UI, mark items and confirm
before anything is deleted.

## Install

```sh
cargo install --path .
```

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

`list`, `inspect` and `history` return up to 50 items by default. Pass a positive `--limit N` and use `next_offset` as
`--offset N` until it is null. Each call reads current data, so pages may shift. Sizes are bytes on disk. Times are
Unix seconds, with zero for an unknown change time.

- `list` orders candidates by size descending, then path. `--under PATH` filters the configured search to results at or
  below that path. `--kind` accepts `build`, `cache`, `installed`, `stray`, `extra` or `system`. System probes run only
  with `--system` or `--kind system` and when enabled in the config. `safe` describes the cleanup rule. `--safe` returns
  only candidates with `blocked: null`, which also excludes items in use, system commands and paths requiring sudo.
- `inspect PATH` measures a tree and returns its immediate children, largest first. Descend by calling it again on a
  child directory. A `Small` row groups files below 1 MiB. `has_denied` flags unreadable directories.
- `history` reads the deletion log newest first.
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
sld --list [--json]  # print the candidates; deletes nothing
```

The *Disk* tab shows a folder as a map: every folder is a rectangle as large as its share, with its contents drawn
inside. What can be deleted stands out by colour, or, after `s`, what nobody touched for long. The arrows go to the
rectangle beside, `Enter` and `Backspace` go into a folder and out. Where the screen is too small for the names, the map
is higher than the screen and scrolls; `+` makes it larger still. `m` changes to a list.

Everything on the screen can be clicked: a box or a right click marks, a double click looks inside, the wheel scrolls.
With the keyboard, `space` marks, `a` marks all that is safe, `d` deletes, `→` looks inside, and `?` shows all keys. To
select text with the mouse, hold `Shift` in most terminals.

The pane with details is as wide as you drag its border, and `p` hides it. Clean and Disk each keep their own width. A
double click on the border gives the usual width again.

The colours are made from those of the terminal, so that a light theme works as well as a dark one.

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
