#!/usr/bin/env bash
# Differential test of the V3 release parser: Elixir's
# `Mydia.Library.ReleaseParser` (left) against mydia-rs's shared
# `mydia_release_parser::parse` (right), on one common list of release names.
#
#   scripts/release-parser-diff.sh [<mydia-repo>]
#
# The run:
#
#   1. builds `parity`;
#   2. seeds a throwaway library with Elixir's parity/elixir/replay-seed.exs
#      (`init`: two movies and a show with three episodes) and writes the input
#      list: the harvested Sonarr/Radarr/bitmagnet corpus
#      (crates/shared/mydia_release_parser/tests/fixtures) plus release-style
#      names built from the seeded library's titles and episodes;
#   3. parses every input with Elixir (parity/elixir/release-parser-dump.exs, run
#      through mix on the Elixir checkout) and with Rust (`parity
#      release-parse`);
#   4. compares the two dumps (`parity release-diff`): every difference must be
#      listed in parity/release-parser/exceptions.toml with a reason.
#
# Environment:
#   MYDIA_ELIXIR          Elixir mydia checkout (default: ../mydia next to this
#                         repo). Should be at the commit in BASELINE.toml.
#   MYDIA_ELIXIR_PATH     prepended to PATH for mix (default: <mydia>/.devenv/profile/bin
#                         when it exists; set it when the system Elixir is older
#                         than mydia's .elixir-version)
#   MYDIA_REPLAY_CACHE    Elixir prod builds (default: ~/.cache/mydia-rs-replay;
#                         the seeding step reuses replay.sh's build-sqlite cache)
#   MYDIA_REPLAY_KEEP=1   keep the work directory (inputs and both dumps)
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
[ $# -le 1 ] || { echo "usage: $0 [<mydia-repo>]" >&2; exit 2; }
mydia=$(cd "${1:-${MYDIA_ELIXIR:-$root/../mydia}}" && pwd)
[ -f "$mydia/mix.exs" ] || { echo "$mydia is not the Elixir mydia checkout (no mix.exs)" >&2; exit 1; }
cache=${MYDIA_REPLAY_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/mydia-rs-replay}
seed="$root/parity/elixir/replay-seed.exs"
dump="$root/parity/elixir/release-parser-dump.exs"
fixtures="$root/crates/shared/mydia_release_parser/tests/fixtures"
target_dir=${CARGO_TARGET_DIR:-$root/target}
case "$target_dir" in /*) ;; *) target_dir="$root/$target_dir" ;; esac

if [ -z "${MYDIA_ELIXIR_PATH:-}" ] && [ -x "$mydia/.devenv/profile/bin/mix" ]; then
  MYDIA_ELIXIR_PATH="$mydia/.devenv/profile/bin"
fi
if [ -n "${MYDIA_ELIXIR_PATH:-}" ]; then
  PATH="$MYDIA_ELIXIR_PATH:$PATH"
fi

secret() { head -c 48 /dev/urandom | base64 | tr -dc 'A-Za-z0-9' | head -c 64; }
secret_key_base=$(secret)
guardian_secret_key=$(secret)
work=$(mktemp -d)
keep=${MYDIA_REPLAY_KEEP:-}
cleanup() {
  set +e
  if [ "$keep" = 1 ]; then
    echo "kept $work" >&2
  else
    rm -rf "$work"
  fi
}
trap cleanup EXIT

baseline=$(sed -n 's/^mydia_commit = "\(.*\)"$/\1/p' "$root/crates/kernel/db/baseline/BASELINE.toml")
head=$(git -C "$mydia" rev-parse HEAD)
if [ "$(git -C "$mydia" rev-parse "$baseline^{commit}")" != "$head" ]; then
  echo "warning: $mydia is at $head, not the baseline commit $baseline" >&2
fi

# ---- 1. build ----------------------------------------------------------------------
(cd "$root" && cargo build -q -p mydia-parity)
parity="$target_dir/debug/parity"

# ---- 2. seed a library and build the inputs ------------------------------------------
mkdir -p "$cache" "$work/data-seed" "$work/data-elixir"
seed_db="$work/seed.db"
mix_env=(MIX_ENV=prod MYDIA_PREBUILT_NIFS=1 MIX_BUILD_PATH="$cache/build-sqlite"
  SECRET_KEY_BASE="$secret_key_base" GUARDIAN_SECRET_KEY="$guardian_secret_key"
  ENABLE_PLAYER=false ENABLE_REMOTE_ACCESS=false PUBLIC_IP_ENABLED=false LOG_LEVEL=warning)
seed_env=(MYDIA_DATA_DIR="$work/data-seed" P2P_KEYPAIR_PATH="$work/data-seed/p2p_keypair.bin"
  DATABASE_PATH="$seed_db")
echo "seeding a throwaway Elixir library..."
if ! (cd "$mydia" && env "${mix_env[@]}" "${seed_env[@]}" mix run --no-start "$seed" init \
  >"$work/mix.log" 2>&1); then
  tail -n 40 "$work/mix.log" >&2
  keep=1
  exit 1
fi

python3 -I - "$fixtures" "$seed_db" "$work/inputs.json" <<'PY'
import json, os, sqlite3, sys

fixtures_dir, seed_db, out_path = sys.argv[1:4]
corpus = set()

for name in ("sonarr_corpus.json", "radarr_corpus.json", "bitmagnet_sample.json"):
    with open(os.path.join(fixtures_dir, name), encoding="utf-8") as handle:
        fixture = json.load(handle)
    for case in fixture.get("cases", []):
        value = case.get("input")
        if isinstance(value, str) and value:
            corpus.add(value)

db = sqlite3.connect(seed_db)
seeded = set()


def dotted(value):
    return ".".join(value.split())


for title, year in db.execute(
    "SELECT title, year FROM media_items WHERE type = 'movie' ORDER BY title"
):
    if not title:
        continue
    dot = dotted(title)
    if year:
        seeded.add(f"{dot}.{year}.1080p.BluRay.x264-GROUP.mkv")
        seeded.add(f"{title} ({year}) 1080p.WEB-DL.DDP5.1.H.264-GROUP.mkv")
        seeded.add(f"{dot}.{year}.2160p.UHD.BluRay.REMUX.HDR.HEVC.TrueHD.7.1-GROUP.mkv")
    else:
        seeded.add(f"{dot}.1080p.BluRay.x264-GROUP.mkv")

for show_id, title, _year in db.execute(
    "SELECT id, title, year FROM media_items WHERE type = 'tv_show' ORDER BY title"
):
    dot = dotted(title)
    episodes = db.execute(
        "SELECT season_number, episode_number, title FROM episodes"
        " WHERE media_item_id = ? ORDER BY season_number, episode_number",
        (show_id,),
    ).fetchall()
    seasons = sorted({season for season, _, _ in episodes if season is not None})
    for season, episode, episode_title in episodes:
        if season is None or episode is None:
            continue
        code = f"S{season:02}E{episode:02}"
        seeded.add(f"{dot}.{code}.1080p.WEB-DL.x264-GROUP.mkv")
        if episode_title:
            seeded.add(f"{dot}.{code}.{dotted(episode_title)}.1080p.WEB-DL.x264-GROUP.mkv")
            seeded.add(f"{title} - {code} - {episode_title} 720p HDTV x264-CTU.mkv")
    for season in seasons:
        seeded.add(f"{dot}.S{season:02}.1080p.BluRay.x264-GROUP.mkv")

inputs = sorted(corpus | seeded)
with open(out_path, "w", encoding="utf-8") as handle:
    json.dump(inputs, handle, ensure_ascii=False, indent=1)
    handle.write("\n")
print(
    f"inputs: {len(inputs)} ({len(corpus)} corpus, {len(seeded)} seeded-library names)"
    f" -> {out_path}"
)
PY

# ---- 3. parse on both sides -----------------------------------------------------------
dump_env=(MYDIA_DATA_DIR="$work/data-elixir" P2P_KEYPAIR_PATH="$work/data-elixir/p2p_keypair.bin"
  DATABASE_PATH="$seed_db")
echo "parsing with Elixir..."
if ! (cd "$mydia" && env "${mix_env[@]}" "${dump_env[@]}" mix run --no-start "$dump" \
  "$work/inputs.json" "$work/elixir.json" >>"$work/mix.log" 2>&1); then
  tail -n 40 "$work/mix.log" >&2
  keep=1
  exit 1
fi
echo "parsing with Rust..."
"$parity" release-parse "$work/inputs.json" --out "$work/rust.json"

# ---- 4. compare -----------------------------------------------------------------------
status=0
"$parity" release-diff --left "$work/elixir.json" --right "$work/rust.json" \
  --exceptions "$root/parity/release-parser/exceptions.toml" || status=$?
if [ "$status" -ne 0 ]; then
  keep=1
fi
exit "$status"
