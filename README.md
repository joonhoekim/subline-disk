# subline-disk

A terminal program that shows what fills a disk and deletes what you choose: build outputs, caches, old logs, and
whatever you find yourself while looking around. The command is `sld`.

It runs on Linux, in any terminal and on any distribution. It belongs to the Subline family by name only: neither the
Subline desktop nor subline-terminal is needed.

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
- **Disk** measures everything and lets you walk through it, largest first. Any folder can be marked there too.
- **History** shows what was deleted and how usage changed from day to day.

Without a configuration it searches home for build outputs and caches. Nothing is deleted before you mark it and
answer one question.

## Install

```sh
cargo install --path .
```

## Try it safely

```sh
tools/sandbox.sh
```

This runs `sld` in a made-up home with builds, caches and old files. Deleting there is real, but everything outside that
home is read-only. It needs [bubblewrap](https://github.com/containers/bubblewrap).

## Use

```sh
sld                  # choose what to delete
sld PATH             # look at what fills PATH
sld --list [--json]  # print the candidates; deletes nothing
```

Everything on the screen can be clicked: a box marks, a double click looks inside, the wheel scrolls. With the
keyboard, `space` marks, `a` marks all that is safe, `d` deletes, `→` looks inside, and `?` shows all keys. To select
text with the mouse, hold `Shift` in most terminals.

The colours are made from those of the terminal, so that a light theme works as well as a dark one.

## What it finds

| Group | What | Kind |
|---|---|---|
| Build outputs | Rust, Node, Python, CMake, Meson, Gradle, Maven, Flutter, Zig, .NET, Haskell, Elixir, Terraform and others | safe |
| | `node_modules` without a lockfile, a virtual environment without a package list, one with git work inside | review |
| Caches | Those of cargo, npm, pnpm, bun, Go, Gradle, NuGet, VS Code, and known programs in `~/.cache` | safe |
| | Caches of other programs and Flatpak apps, `~/.m2/repository`, downloaded models, the trash, earlier versions that an updater left | review |
| System | Package files of apt, pacman, dnf and zypper; Docker's build cache; unreferenced Nix store paths | safe |
| | The systemd journal beyond 200M; earlier NixOS generations | review |
| Strays | `*.log` in home, untouched for a month | safe |
| | Newer logs; downloads over 50M untouched for a month; what lies in folders you name | review |

A folder's name alone is no proof. `target` counts only beside a `Cargo.toml` (or `pom.xml`, `build.sbt`), `build` only
with the files CMake, Meson, Gradle or Flutter leave. A folder that is a repository itself, or that has files tracked by
git, is never offered as a build output.

System items show up only when their program is installed, and are freed by its own command. The details show that
command before you run it.

## What it does not delete

- Home itself, your project roots, `~/.ssh`, `~/.gnupg`, `~/.config` as a whole, the Nix store, and system folders
- A folder that a running program uses, or that has something mounted inside; checked again right before deleting
- A path that is no longer the same folder as when it was found
- What `keep` names, and every folder that holds such a path

A container that uses a folder through a bind mount is not noticed. Stop it before you delete that folder.

Uncommitted files, unpushed commits and stashes of all git repositories inside a folder are
shown in red, and make it *review*. Whether a commit is pushed is judged from the last fetch.

There is no trash: the point is to get the space back.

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
```

Deletions are recorded in `~/.local/state/subline-disk/removed.tsv` as time, bytes and path.
