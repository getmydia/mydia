# Monitoring with Prometheus

Mydia can expose metrics for Prometheus at `/metrics`. It is off by default.

## Turn it on

Set `MYDIA_METRICS_ENABLED=true` and restart Mydia.

The endpoint has **no authentication**. Anyone who can reach it can read your
library size, download counts and which queues are busy. Scrape it over your
LAN or container network, and do not route `/metrics` through a public reverse
proxy. With Traefik, Caddy or nginx in front, block the path there.

If the player is enabled, Mydia also starts an HTTPS listener on `HTTPS_PORT`
(default 4443) that serves the same router, so `/metrics` is reachable there
too. Do not publish or forward that port while metrics are on, unless
something in front of it blocks `/metrics`.

## Scrape it

```yaml
scrape_configs:
  - job_name: mydia
    scrape_interval: 30s
    static_configs:
      - targets: ["mydia:4000"]
```

## What you get

| Metric | What it tells you |
| --- | --- |
| `mydia_build_info{version}` | The running version |
| `mydia_uptime_seconds` | Time since the last restart |
| `mydia_vm_memory_bytes{kind}` | Memory use of the server process |
| `mydia_http_request_duration_milliseconds{route,method,status_class}` | Request latency and error rate by route |
| `mydia_oban_jobs{queue,state}` | Background jobs waiting, running or retrying |
| `mydia_oban_job_duration_milliseconds{queue,worker}` | How long jobs take |
| `mydia_oban_job_failures_total{queue,worker}` | Jobs that failed |
| `mydia_library_items{type}` | Movies and shows |
| `mydia_library_episodes{state,monitored}` | Downloaded, missing, upcoming and unannounced episodes |
| `mydia_library_media_files`, `mydia_library_size_bytes` | Files and bytes on disk, excluding trash |
| `mydia_downloads{state}` | Active, failed and awaiting-import downloads |
| `mydia_download_client_up{client}` | 1 when a download client's last health check passed |
| `mydia_hls_sessions{mode}`, `mydia_direct_play_sessions{kind}` | Active streams |
| `mydia_indexer_search_total{indexer_name,engine,kind,outcome}` | Indexer searches and health probes, by result |
| `mydia_indexer_search_duration_milliseconds{indexer_name,engine,kind}` | How long indexers take to answer |

Library, download, stream and job counts are read when Prometheus scrapes, so
they are as fresh as your `scrape_interval`. Request, job duration, job failure
and indexer series count from the last restart, and each appears after the
first event it counts.

A scrape never contacts your download clients. `mydia_download_client_up` is
the result of the last background health check, which runs every 2 minutes. A
client that is disabled or has not been checked yet has no value.

`mydia_http_request_duration_milliseconds` measures the time until the response
starts, so a long video stream does not count as a slow request. Its `route` is
a pattern such as `/api/v1/stream/file/:id`, never the address that was
requested. Loading the web UI's own pages and files is not counted, and neither
are `/metrics` and `/health`.

## Example alerts

```yaml
- alert: MydiaDownloadClientDown
  expr: mydia_download_client_up == 0
  for: 10m
- alert: MydiaJobsRetrying
  expr: sum(mydia_oban_jobs{state="retryable"}) > 20
  for: 30m
```
