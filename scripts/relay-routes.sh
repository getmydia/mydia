#!/usr/bin/env bash
# Lists the Elixir metadata relay's routes at the pinned commit, as sorted
# `METHOD PATH` lines (the authority for crates/relay's PARITY.toml). The
# routes the Rust relay adds (the dashboards' POST actions) are not here: they
# are in parity/relay/routes-rust-only.txt.
#
#   scripts/relay-routes.sh <mydia-repo> > parity/relay/routes.txt
set -euo pipefail

repo=${1:?usage: relay-routes.sh <mydia-repo>}
here=$(cd "$(dirname "$0")/.." && pwd)
pin=$(tr -d '[:space:]' < "$here/parity/relay/COMMIT")
src() { git -C "$repo" show "$pin:metadata-relay/lib/$1"; }

# `get "/x" do` (Plug.Router) and `get("/x", ...)` (Phoenix); comments and
# catch-all `match _` never match. METHOD PATH, with an optional path prefix.
routes() {
    local prefix=$1
    grep -E '^[[:space:]]*(get|post|put|delete|patch|options)[ (]+"/' |
        sed -E "s|^[[:space:]]*([a-z]+)[ (]+\"([^\"]*)\".*|\U\1\E ${prefix}\2|"
}

{
    src metadata_relay/router.ex | routes ""
    # `forward("/backup/v1", to: MetadataRelay.Backup.Handler)`
    src metadata_relay/backup/handler.ex | routes "/backup/v1"
    src metadata_relay_web/router.ex | routes ""
    # `live("/x", ...)` pages are GET routes.
    src metadata_relay_web/router.ex |
        sed -nE 's|^[[:space:]]*live\("(/[^"]*)".*|GET \1|p'
    # `error_tracker_dashboard("/errors")` expands (ErrorTracker.Web.Router,
    # 0.9.0) to `live "/"`, `live "/:id"` and `live "/:id/:occurrence_id"`.
    src metadata_relay_web/router.ex |
        sed -nE 's|^[[:space:]]*error_tracker_dashboard\("(/[^"]*)".*|GET \1\nGET \1/:id\nGET \1/:id/:occurrence_id|p'
} | LC_ALL=C sort -u
