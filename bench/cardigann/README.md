# Library indexer benchmark

Runs the same searches through both library indexer engines, the built-in one
and the Prowlarr-based one, and through a real Prowlarr. The report says how
often each engine finds what Prowlarr finds, and `--write-support` updates the
"Verified" badges on the Indexers page. It is a tool for developers: nothing
here is part of the server, and CI never runs it.

A full run sends a few read-only searches to each public tracker that
Prowlarr/Indexers lists, and takes up to an hour or more. It fetches no
content, only the `.torrent` or magnet of one release per tracker.

## Run it

```sh
docker compose -f bench/cardigann/docker-compose.yml up -d
cargo run --release -p mydia-cardigann-bench -- --limit 5
```

Leave out `--limit` for all definitions. The path of `report.md` is printed at
the end, with `results.json` next to it.

Prowlarr is pinned to the version the Prowlarr-based engine is built from, and
the benchmark refuses another. It listens on `127.0.0.1:9696`. If something
else has that port, start it with `PROWLARR_PORT=19696` and add
`--prowlarr-url http://127.0.0.1:19696`. Its API key is read from
`bench/cardigann/data/config.xml`, or from `PROWLARR_API_KEY`.

| Option | |
| --- | --- |
| `--only ID,ID` | These definitions |
| `--limit N` | The first N that can run, in id order |
| `--commit SHA` | A commit of Prowlarr/Indexers instead of the newest |
| `--credentials FILE` | Settings of private trackers, see below |
| `--out DIR` | Where the report goes, by default a new folder in `~/.cache/mydia-cardigann-bench/out` |
| `--write-support` | Update the badges. Needs a full run, and at least 30 definitions that Prowlarr finds something on |

Run it with nothing else going on: other work on the machine counts as latency.
`RUST_LOG=mydia_indexers=debug` shows what the engines log.

## Private trackers

They are left out unless the credentials file has an entry for them, which maps
the definition's settings to texts:

```yaml
some-tracker:
  username: me
  password: secret
```

Keep the file out of the repository. Neither its values nor Prowlarr's API key
appear in what the benchmark writes. Prowlarr keeps an indexer it already has,
settings included, so delete it there after changing them.

## What it measures

- Each definition is searched twice: for `1080p`, `S01E01` or `2024`, whichever
  its categories suit, and for nothing, which lists the newest releases.
- Two results are the same release when their titles match apart from case and
  spacing, and their info hashes match or their sizes are within 1%.
- An engine **agrees** on a query when at least 95% of all releases that it and
  Prowlarr found are the same (Jaccard similarity).
- It is **verified** on a tracker when it found something and agrees on every
  query that Prowlarr found something for. No badge means that nothing was
  proven, not that the tracker is broken.
- **Added latency** is the time of a search minus the time of its requests.

## Stop it

```sh
docker compose -f bench/cardigann/docker-compose.yml down
```

`bench/cardigann/data` keeps its settings for the next run.
