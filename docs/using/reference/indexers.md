# Indexers Reference

Complete reference of the indexer types Mydia supports.

| Type | Description | Recommended |
|------|-------------|-------------|
| **Prowlarr** | Indexer manager with unified API | Yes |
| **Jackett** | Indexer proxy | Yes |
| **Newznab** | Generic NZB indexer API; connects to any compatible Usenet indexer, including meta aggregators such as NZBHydra2 | Yes |
| **Cardigann** | Built-in indexer support | Experimental |

## Configuration Fields

These fields appear when adding or editing an indexer on
**Admin > Configuration > Indexers**.

| Option | Description | Example |
|--------|-------------|---------|
| Name | Display name | `Prowlarr` |
| Type | Indexer type | `prowlarr` |
| Base URL | Indexer URL | `http://prowlarr:9696` |
| API Key | Authentication key | `abc123` |
| API Path | Newznab only. Endpoint path appended to the Base URL. Blank or omitted means `/api` | `/api` |
| Enabled | Enable or disable this indexer | `true` |
| Priority | Orders the indexer list for display and nothing else, see below | `1` |
| Indexer IDs | Which Prowlarr indexers to query, picked from a checklist that appears when you edit a saved Prowlarr connection | `1,2,3` |
| Min post age (minutes) | Usenet only. Drops NZB results posted more recently than this, giving articles time to propagate. Blank or `0` disables it. | `30` |
| Categories | Comma-separated Torznab category IDs, used by searches that do not pick categories of their own. Names are ignored. | `2000,5000` |
| Timeout (ms) | How long Mydia waits for the indexer | `30000` |
| Rate limit | Maximum searches **per minute** for this indexer. Blank means no limit. | `30` |

Each field has an `INDEXER_<N>_*` variable except the minimum post age. See
[Environment variables](environment-variables.md#indexers).

!!! warning "Rate limit is per minute, not per second"
    Mydia counts requests in a sliding one-minute window. `5` means five requests a
    minute. Reading it as five per second would let Mydia issue sixty times the
    traffic you intended, which is how indexer bans happen.

### Priority does not affect searching

Priority is not a search priority. Searches fan out to every enabled indexer
concurrently, the results are merged into one pool, and ranking is done by the
quality profile rather than by which indexer answered. The field only sorts the
indexer list in the admin UI. See
[The Media Pipeline](../explanation/media-pipeline.md#indexer-priority-does-not-do-what-its-name-suggests)
for the full picture, including how download client priority differs.
