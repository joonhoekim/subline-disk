#!/usr/bin/env bash
# Runs sld in a made-up home, where deleting is real but harmless. Everything else is read-only, and sudo does not
# work in there. Needs bubblewrap on Linux and nothing on macOS. Each run starts from a fresh home; arguments go to sld.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --release --quiet
home=$PWD/target/sandbox
mac=
[ "$(uname)" != Darwin ] || mac=1
rm -rf "$home"

# file PATH SIZE
file() {
    mkdir -p "$(dirname "$home/$1")"
    if [ $mac ]; then
        # It knows the units in small letters only.
        /usr/sbin/mkfile "$(tr KMG kmg <<<"$2")" "$home/$1"
    else
        fallocate -l "$2" "$home/$1"
    fi
}
# aged PATH DAYS
aged() {
    if [ $mac ]; then
        find "$home/$1" -exec /usr/bin/touch -t "$(/bin/date -v "-$2d" +%Y%m%d%H%M)" {} +
    else
        find "$home/$1" -exec touch -d "$2 days ago" {} +
    fi
}
in_git() {
    git -C "$home/$1" -c user.name=sandbox -c user.email=sandbox@localhost -c commit.gpgsign=false "${@:2}"
}

# Build outputs, safe.
file code/ink/Cargo.toml 100
file code/ink/src/main.rs 100
file code/ink/target/release/ink 120M
file code/ink/target/debug/ink 90M
file code/site/package.json 100
file code/site/package-lock.json 100
file code/site/node_modules/react/index.js 60M
# In use: a process works in there.
file code/busy/Cargo.toml 100
file code/busy/target/debug/busy 40M
# Other tools.
file code/game/ProjectSettings/ProjectVersion.txt 100
file code/game/Assets/hero.png 2M
file code/game/Library/ArtifactDB 70M
file code/shop/composer.json 100
file code/shop/composer.lock 100
file code/shop/vendor/autoload.php 12M
file code/board/platformio.ini 100
file code/board/.pio/build/firmware.elf 9M
file code/infra/main.tf 100
file code/infra/.terraform/providers/aws 45M
file code/fpga/top.xpr 100
file code/fpga/top.runs/impl_1/top.bit 20M
# Not safe: no lockfile, and work that was never committed.
file code/old-app/package.json 100
file code/old-app/node_modules/left/index.js 30M
file code/lib/Cargo.toml 100
file code/lib/target/patched/notes.txt 5M
in_git code/lib/target/patched init --quiet
# Never offered: tracked by git, and no build evidence.
file code/firmware/Cargo.toml 100
file code/firmware/target/board.bin 5M
in_git code/firmware init --quiet
in_git code/firmware add --all
in_git code/firmware commit --quiet --message=board
file code/plain/target/thesis.txt 5M
# Caches: one known, one unknown, one that holds a kept path.
file .cache/pip/wheels 50M
file .cache/some-program/data 25M
file .cache/uv/keep-me/data 10M
file .cache/uv/wheels 15M
# Versions and models.
file .nvm/versions/node/v20.19.0/bin/node 30M
file .nvm/versions/node/v24.1.0/bin/node 32M
file .cache/huggingface/hub/models--some--model/blobs/weights 90M
# What only a Mac has.
if [ $mac ]; then
    file "Library/Caches/Homebrew/downloads/jq.tar.gz" 20M
    file "Library/Caches/some.app/data" 10M
    file "Library/Developer/Xcode/DerivedData/App-abc/Build/App" 60M
    file "Library/Developer/Xcode/iOS DeviceSupport/26.1/Symbols/x" 50M
    file "Library/Application Support/Some App/Code Cache/js" 15M
    file ".Trash/old-notes/a.txt" 5M
fi
# Strays.
file build.log 8M
file today.log 4M
file Downloads/image.iso 80M
file old-bench/results 35M

aged code/ink/target 12
aged code/site/node_modules 70
aged code/old-app/node_modules 200
aged .cache/pip 20
aged .cache/some-program 3
aged build.log 45
aged Downloads/image.iso 60
aged old-bench 90

mkdir -p "$home/.config/subline-disk" "$home/.local/state/subline-disk"
cat >"$home/.config/subline-disk/config.toml" <<CONFIG
system = false
stray_in = ["~"]
keep = ["~/.cache/uv/keep-me"]
CONFIG
# Scans of earlier days, for the history and the growth column.
today=$(($(date +%s) / 86400))
used=$(df -Pk "$home" | awk 'NR == 2 { printf "%.0f", ($2 - $4) * 1024 }')
{
    printf '['
    for ago in 9 7 6 4 3 2 1; do
        printf '{"day":%d,"used":%d,"sizes":{"%s":%d}}' $((today - ago)) $((used - ago * 700000000)) \
            "$home/code/ink/target" $((100 << 20))
        [ $ago = 1 ] || printf ','
    done
    printf ']'
} >"$home/.local/state/subline-disk/sizes.json"

if [ $mac ]; then
    (cd "$home/code/busy/target" && exec sleep 86400 >/dev/null 2>&1) &
    busy=$!
    trap 'kill $busy; echo "The made-up home is still there: $home"' EXIT
    # The rules see paths without links. Programs that become root, such as sudo, do not start in here.
    real=$(cd "$home" && pwd -P)
    cd "$home"
    HOME=$home /usr/bin/sandbox-exec -D HOME="$real" -p '(version 1)
        (allow default)
        (deny file-write*)
        (allow file-write* (subpath (param "HOME")) (subpath "/dev"))' "$OLDPWD/target/release/sld" "$@"
    exit
fi
trap 'echo "The made-up home is still there: $home"' EXIT
# The process that keeps code/busy in use ends with sld.
# shellcheck disable=SC2016
bwrap --ro-bind / / --dev /dev --proc /proc --bind "$home" "$home" --unshare-pid --die-with-parent \
    --setenv HOME "$home" --chdir "$home" -- \
    bash -c '(cd code/busy/target && exec sleep infinity >/dev/null 2>&1) & exec "$@"' sandbox "$PWD/target/release/sld" "$@"
