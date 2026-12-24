# Rules

What sld knows about the files that tools leave, one file for each family of tools. A new tool goes into the file where
people would look for it. A new file also needs a line in `FILES` in `src/rules.rs`; a test reminds you.

Marking "all that is safe" takes everything a rule finds, unless the rule gives a reason to look first. So give none only
when a tool makes the folder again from what stays on the disk or from the network, and nothing a person did is lost.

## `[[build]]`: a folder that a tool makes inside a project

```toml
[[build]]
dirs = ["node_modules"]
beside = ["package.json"]
listed = ["package-lock.json", "yarn.lock"]
unlisted = "no lockfile: other versions may come back"
note = "Node dependencies"
restore = "npm · pnpm · yarn install"
```

| Key | Meaning |
|---|---|
| `dirs` | names of the folder; `*` matches any part of a name, and `a/b` is `b` inside `a` |
| `beside` | files next to it, any one of which shows what made it… |
| `inside` | …or files in it, any one of which does |
| `by_name` | `true` when the name alone is enough |
| `sources` | files in it that show that it holds sources after all; then it is never offered |
| `listed`, `unlisted` | files that say what was in it, here or up to four folders above; without them it is for review, for the reason in `unlisted` |
| `holds`, `holding` | files in it that make it one for review, for the reason in `holding` |
| `review` | why a person always has to look first |

`beside`, `inside` or `by_name` is required. `beside` and `inside` take `*` in the last part of a path. The folder is
never offered when it is a repository itself or has files tracked by git, so a rule need not care about that.

This table works the same way in `~/.config/subline-disk/config.toml`. Single paths are `[[path]]` there.

## `[[cache]]`: paths that a program fills again

| Key | Meaning |
|---|---|
| `paths` | where; `*` matches within one name |
| `review` | why a person has to look first |
| `keep_newest` | how many of the matches stay, the last changed first |

## `[[installed]]`: versions, images and models, of which people collect many

The same keys without `review`, because a person always has to look first.

## All tables

| Key | Meaning |
|---|---|
| `note` | what it is, in a few words |
| `restore` | how it comes back: a command, or a few words |

## `known_caches`

Names in `~/.cache` and `~/Library/Caches` that hold only what their program gets or computes again. It stands above the
tables of a file. All other names there are offered for review, because some hold more:

- rclone: files it has not uploaded yet
- JetBrains, and Android Studio in `Google`: the local history of the sources
- coursier: the Java it installed
- helm: plugins
- renv, in `R`: the packages that projects link to

Names there that begin with `com.apple.` belong to macOS itself and are offered only when they are known.

## Check it

`projects_of_many_kinds` in `src/rules.rs` takes a line for each tool: the files of a project, and what is found.
`tools/sandbox.sh` shows the result in a made-up home.
