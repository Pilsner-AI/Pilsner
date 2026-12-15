#!/bin/bash
set -euo pipefail
if [[ $# -ne 5 ]]; then
    echo "usage: $0 PILSNER_BINARY PASEO_0213_PACKAGE_DIR PASEO_0201_PACKAGE_DIR TRIALS OUTPUT_JSON" >&2
    exit 64
fi
source=$(cd "$(dirname "$0")" && pwd)
pilsner=$(realpath "$1")
new=$(realpath "$2")
old=$(realpath "$3")
trials=$4
output=$(realpath -m "$5")
[[ "$trials" =~ ^([1-9]|[1-4][0-9]|50)$ && ! -e "$output" && ! -L "$output" ]] || exit 64
guard=()
if [[ -n "${PILSNER_BENCH_SLOT:-}" ]]; then
    guard=(/srv/meshify/.meshify-work/projects/pilsner/scripts/meshify-run "$PILSNER_BENCH_SLOT")
fi
[[ -x "$pilsner" && -x "$(dirname "$pilsner")/pilsner-terminal-worker" ]]
scratch=$(mktemp -d)
trap '"${guard[@]}" python3 -B -c "import shutil,sys; shutil.rmtree(sys.argv[1])" "$scratch"' EXIT
mkdir -m 0700 "$scratch/state" "$scratch/assets"
mkdir "$scratch/assets/pilsner" "$scratch/assets/paseo-0.21.3" "$scratch/assets/paseo-0.20.1"
cp -p "$pilsner" "$(dirname "$pilsner")/pilsner-terminal-worker" "$scratch/assets/pilsner/"
cp "$source/run.mjs" "$scratch/assets/"
"${guard[@]}" rustc --edition=2024 -O "$source/proc.rs" -o "$scratch/assets/probe"
printf 'bench:x:%s:%s:isolated benchmark:/bench/state:/bin/sh\n' "$(id -u)" "$(id -g)" > "$scratch/assets/passwd"
printf 'bench:x:%s:\n' "$(id -g)" > "$scratch/assets/group"
printf '127.0.0.1 localhost\n::1 localhost\n' > "$scratch/assets/hosts"
references=()
for version in 0.21.3 0.20.1; do
    fixture=$new
    if [[ "$version" == 0.20.1 ]]; then fixture=$old; fi
    [[ -f "$fixture/.benchmark-fixture" && -f "$fixture/package-lock.json" && -f "$fixture/node_modules/@getpaseo/cli/dist/index.js" ]]
    cmp "$fixture/package-lock.json" "$source/fixtures/$version/package-lock.json"
    "${guard[@]}" node -e 'if(require(process.argv[1]).version!==process.argv[2])process.exit(1)' "$fixture/node_modules/@getpaseo/cli/package.json" "$version"
    references+=(--ro-bind "$fixture/node_modules" "/asset/paseo-$version/node_modules"
                 --ro-bind "$fixture/package-lock.json" "/asset/paseo-$version/package-lock.json")
    mkdir "$scratch/assets/paseo-$version/node_modules"
    touch "$scratch/assets/paseo-$version/package-lock.json"
done
tools=()
for name in node sh env git stty pwd id uname cat; do
    tool=$(type -P "$name")
    [[ "$tool" == /usr/bin/* || "$tool" == /bin/* ]]
    tools+=(--ro-bind "$(realpath "$tool")" "/tools/$name")
done
bwrap --unshare-all --die-with-parent --new-session --hostname pilsner-benchmark --clearenv \
    --proc /proc --dev /dev --tmpfs /tmp --dir /bin --dir /etc --dir /tools \
    --ro-bind /usr/lib /usr/lib --ro-bind /usr/lib64 /usr/lib64 \
    --symlink usr/lib /lib --symlink usr/lib64 /lib64 \
    --ro-bind "$scratch/assets" /asset --bind "$scratch/state" /bench/state \
    "${references[@]}" \
    --ro-bind "$scratch/assets/passwd" /etc/passwd --ro-bind "$scratch/assets/group" /etc/group \
    --ro-bind "$scratch/assets/hosts" /etc/hosts \
    "${tools[@]}" --ro-bind "$(realpath "$(command -v sh)")" /bin/sh \
    --setenv PATH /tools --setenv HOME /bench/state --setenv TMPDIR /tmp \
    --setenv PILSNER_BENCH_READY_MS "${PILSNER_BENCH_READY_MS:-60000}" \
    --setenv SHELL /bin/sh --setenv TERM dumb --setenv LC_ALL C --chdir /bench/state \
    /tools/node /asset/run.mjs "$trials" > "$scratch/results.json"
"${guard[@]}" node -e 'JSON.parse(require("node:fs").readFileSync(process.argv[1],"utf8"))' "$scratch/results.json"
(umask 077; set -o noclobber; cat "$scratch/results.json" > "$output")
