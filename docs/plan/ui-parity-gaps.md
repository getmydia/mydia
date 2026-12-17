# UI parity gap register

Generated from the differential visual harness (`scripts/ui-parity.sh --live`) against Elixir mydia at baseline commit `870a9ecb0`. Run data: `web/visual/out/full-1/` (with refreshed captures for player-gated and collection screens under `web/visual/out/full-1-refresh/`).

Acceptance rule: initial-viewport and full-page screenshots match Elixir at 1920x1080 and 375x812 with zero differing pixels outside declared dynamic masks; visible text, headings, interactive controls (role + accessible name + target), document title and page dimensions match; every catalogued state is reachable through the shared semantic locator. `pixelmatch` uses a 0.1 colour threshold and ignores anti-aliased pixels.

`parityPage` links each screen to its existing surface in `parity/inventory.json` and the owning slice's `PARITY.toml`.

## Summary by slice

| Slice | Screens | Items | Passed | Gap | Error |
| --- | ---: | ---: | ---: | ---: | ---: |
| `accounts-settings` | 8 | 16 | 0 | 14 | 2 |
| `collections-metadata` | 7 | 20 | 0 | 14 | 6 |
| `downloads` | 4 | 10 | 0 | 10 | 0 |
| `indexers-quality` | 4 | 8 | 0 | 8 | 0 |
| `library` | 12 | 29 | 0 | 25 | 4 |
| `plugins` | 2 | 4 | 0 | 4 | 0 |
| `small-admin` | 7 | 14 | 0 | 14 | 0 |
| `system-streaming` | 6 | 12 | 0 | 12 | 0 |

Every captured full-seed and fresh-seed item currently has at least one gap or error.

## Shared gaps (fix first in the shell foundation batch)

- **App shell and navigation**: the SPA sidebar is a flat list while Elixir groups pages under `Configuration` / `Administration` / `System` hubs with icons, labels, descriptions, child links, counts (`Import 1`, `Requests 1`, `Storage 1`, active downloads) and `Add section`; Elixir's mobile header includes a theme toggle and mobile dock, and its account menu differs. This is visible on every authenticated screenshot.
- **Page titles and admin page chrome**: Elixir sets `<Page> · Mydia` titles (SPA usually `Mydia`) and renders the admin hub `h1`/description header (SPA renders page-specific headings or `Mydia`).
- **Page headers and action bars**: Elixir pages expose actions (e.g. `Edit Home`, `Scan library for new media`, `Manual`, `Drive subscribe`, `Export`, `Play All`, `Refresh`, `Cleanup expired`, `Block release`, `Sync`) that the SPA lacks or labels differently.

## Gap register

### Slice `library`

#### UI-LIB-01 — `library.admin_duplicates` (page:/admin/duplicates) — gap

- Owner slice: `library`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 81514 (3.93%); full pixels 81514 (3.93%); missing lines: Administration, Administration, Requests (+6 more); extra lines: Keep all, Trash 2 files (1.86 GB), Add section (+17 more); missing controls: link | Requests | /admin/requests, link | Background Jobs | /admin/jobs, link | Duplicates 1 | /admin/duplicates (+4 more); extra controls: link | Import | /import, link | Dashboard | /admin/dashboard, link | Users | /admin/users (+15 more); missing headings: h1 | Administration, h1 | Mydia; extra headings: h1 | Duplicates 1
- `default/phone`: viewport pixels 37392 (12.28%); full pixels 76100 (17.18%); full size differs (elixir 375x1181 vs spa 375x1102); missing lines: Administration, Items with more than one file to review, Home (+4 more); extra lines: Keep all, Trash 2 files (1.86 GB); missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+6 more); missing headings: h1 | Mydia, h1 | Administration; extra headings: h1 | Duplicates 1

#### UI-LIB-02 — `library.admin_storage_backends` (page:/admin/storage-backends) — gap

- Owner slice: `library`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 41596 (2.01%); full pixels 41596 (2.01%); missing lines: Configuration, Configuration, Library (+6 more); extra lines: Test connection, Edit, Delete (+14 more); missing controls: link | Library | /admin/library-paths, link | Storage 1 | /admin/storage-backends, link | Import 1 | /import (+3 more); extra controls: link | Import | /import, link | Dashboard | /admin/dashboard, link | Users | /admin/users (+11 more); missing headings: h1 | Configuration, h1 | Mydia; extra headings: h1 | Storage
- `default/phone`: viewport pixels 90393 (29.69%); full pixels 90393 (29.69%); missing lines: Configuration, 1, S3-compatible buckets that libraries can live in (+5 more); extra lines: Test connection, Edit, Delete; missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+6 more); missing headings: h1 | Mydia, h1 | Configuration; extra headings: h1 | Storage

#### UI-LIB-03 — `library.admin_trash` (page:/admin/trash) — gap

- Owner slice: `library`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 96734 (4.67%); full pixels 96734 (4.67%); missing lines: Administration, Administration, Requests (+7 more); extra lines: Add section, Dashboard, Users (+15 more); missing controls: link | Requests | /admin/requests, link | Background Jobs | /admin/jobs, link | Trash 0 | /admin/trash (+4 more); extra controls: link | Import | /import, link | Dashboard | /admin/dashboard, link | Users | /admin/users (+15 more); missing headings: h1 | Administration, h1 | Mydia; extra headings: h1 | Trash
- `default/phone`: viewport pixels 104050 (34.17%); full pixels 104050 (34.17%); missing lines: Administration, 0, Deleted files waiting to be purged (+5 more); missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+6 more); missing headings: h1 | Mydia, h1 | Administration; extra headings: h1 | Trash

#### UI-LIB-04 — `library.calendar` (page:/calendar) — gap

- Owner slice: `library`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 16160 (0.78%); full pixels 16160 (0.78%); title: elixir 'Calendar · Mydia' vs spa 'Mydia'; missing lines: 1, 1, Configuration (+2 more); extra lines: Add section, Dashboard, Users (+18 more); missing controls: link | Import 1 | /import, link | Configuration | /admin/quality, link | Administration 1 | /admin/requests (+1 more); extra controls: link | Import | /import, link | Dashboard | /admin/dashboard, link | Users | /admin/users (+18 more); missing headings: h1 | Mydia
- `default/phone`: viewport pixels 44909 (14.75%); full pixels 44909 (14.75%); title: elixir 'Calendar · Mydia' vs spa 'Mydia'; missing lines: Movies, Home, Discover (+2 more); missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+5 more); missing headings: h1 | Mydia

#### UI-LIB-05 — `library.home` (page:/) — gap

- Owner slice: `library`; items: 3 (default/desktop=gap, default/phone=gap, drawer/phone=gap)

- `default/desktop`: viewport pixels 722498 (34.84%); full pixels 2956710 (64.70%); full size differs (elixir 1920x2380 vs spa 1920x1080); title: elixir 'Home · Mydia' vs spa 'Mydia'; missing lines: Edit Home, Movies, 1 (+22 more); extra lines: Add section, Dashboard, Users (+14 more); missing controls: button | Edit Home |, link | Downloads 3 3 downloading | /downloads, link | Storage 4.7 GB Total storage used Movies TV | /admin/library-p... (+13 more); extra controls: link | The Quiet Harbor of the Fictional Salt Meridian Archipelago: A..., link | Westmarch Lanterns and the Considerably Longer Fictional Serie..., link | Import | /import (+20 more); missing headings: h2 | Downloads, h2 | Storage, h2 | System Health (+8 more)
- `default/phone`: viewport pixels 139121 (45.69%); full pixels 760166 (74.77%); full size differs (elixir 375x2711 vs spa 375x812); title: elixir 'Home · Mydia' vs spa 'Mydia'; missing lines: Edit Home, Movies, Movies (+26 more); missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+17 more); extra controls: link | The Quiet Harbor of the Fictional Salt Meridian Archipelago: A..., link | Westmarch Lanterns and the Considerably Longer Fictional Serie...; missing headings: h1 | Mydia, h2 | Downloads, h2 | Storage (+8 more)
- state `drawer/phone` (gap): viewport pixels 9789 (3.21%); full pixels 630838 (62.05%); full size differs (elixir 375x2711 vs spa 375x812); title: elixir 'Home · Mydia' vs spa 'Mydia'; missing lines: Edit Home, Movies, 1 (+22 more); extra lines: Add section, Dashboard, Users (+14 more); missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+16 more); extra controls: link | The Quiet Harbor of the Fictional Salt Meridian Archipelago: A..., link | Westmarch Lanterns and the Considerably Longer Fictional Serie..., link | Import | /import (+20 more); missing headings: h1 | Mydia, h1 | Mydia, h2 | Downloads (+9 more)

#### UI-LIB-06 — `library.import` (page:/import) — gap

- Owner slice: `library`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 20800 (1.00%); full pixels 20800 (1.00%); missing lines: Test Library 14274, Test Library 14274, Test Library 14402 (+6 more); extra lines: movies, series, movies (+22 more); missing controls: tab | Test Library 14274 0 |, tab | Test Library 14402 0 |, tab | Fictional Imports 1 | (+10 more); extra controls: tab | movies 0 |, tab | series 0 |, tab | movies 1 | (+27 more); missing headings: h1 | Mydia
- `default/phone`: viewport pixels 32000 (10.51%); full pixels 68409 (14.41%); full size differs (elixir 375x1266 vs spa 375x1170); missing lines: Test Library 14274, Test Library 14274, Test Library 14402 (+6 more); extra lines: movies, series, movies (+1 more); missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+14 more); extra controls: tab | movies 0 |, tab | series 0 |, tab | movies 1 | (+6 more); missing headings: h1 | Mydia

#### UI-LIB-07 — `library.media_detail` (page:/media/:id) — gap

- Owner slice: `library`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 99708 (4.81%); full pixels 99708 (4.81%); title: elixir 'The Quiet Harbor of the Fictional Salt Meridian Archipelago: An Extended Edition · Mydia' vs spa 'Mydia'; missing lines: SEARCH, Auto, Manual (+28 more); extra lines: Play Movie, Files, Add section (+20 more); missing controls: button | Auto |, button | Manual |, button | Add to Favorites | (+27 more); extra controls: link | Play Movie | /play/movie/067229e2-bee5-4e29-88ee-e85568acfb3c, link | Import | /import, link | Dashboard | /admin/dashboard (+19 more); missing headings: h2 | Media Files, h2 | History, h1 | Mydia; extra headings: h2 | Files
- `default/phone`: viewport pixels 39564 (12.99%); full pixels 243802 (27.87%); full size differs (elixir 375x2333 vs spa 375x1796); title: elixir 'The Quiet Harbor of the Fictional Salt Meridian Archipelago: An Extended Edition · Mydia' vs spa 'Mydia'; missing lines: SEARCH, Auto, Manual (+26 more); extra lines: Play Movie, Files; missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+31 more); extra controls: link | Play Movie | /play/movie/067229e2-bee5-4e29-88ee-e85568acfb3c; missing headings: h1 | Mydia, h2 | Media Files, h2 | History; extra headings: h2 | Files

#### UI-LIB-08 — `library.movie_detail` (page:/movies/:id) — error

- Owner slice: `library`; items: 6 (default/desktop=gap, default/phone=gap, manual-search/desktop=error, manual-search-filters/desktop=error, manual-search/phone=error, manual-search-filters/phone=error)

- `default/desktop`: viewport pixels 111464 (5.38%); full pixels 111464 (5.38%); title: elixir 'The Quiet Harbor of the Fictional Salt Meridian Archipelago: An Extended Edition · Mydia' vs spa 'Mydia'; missing lines: SEARCH, Auto, Manual (+29 more); extra lines: Files, Add section, Dashboard (+19 more); missing controls: link | Play Movie | /player/#/player/movie/067229e2-bee5-4e29-88ee-e8..., button | Auto |, button | Manual | (+29 more); extra controls: link | Play Movie | /play/movie/067229e2-bee5-4e29-88ee-e85568acfb3c, link | Import | /import, link | Dashboard | /admin/dashboard (+19 more); missing headings: h2 | Media Files, h2 | History, h1 | Mydia; extra headings: h2 | Files
- `default/phone`: viewport pixels 49355 (16.21%); full pixels 275735 (30.47%); full size differs (elixir 375x2413 vs spa 375x1796); title: elixir 'The Quiet Harbor of the Fictional Salt Meridian Archipelago: An Extended Edition · Mydia' vs spa 'Mydia'; missing lines: SEARCH, Auto, Manual (+26 more); extra lines: Files; missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+32 more); extra controls: link | Play Movie | /play/movie/067229e2-bee5-4e29-88ee-e85568acfb3c; missing headings: h1 | Mydia, h2 | Media Files, h2 | History; extra headings: h2 | Files
- state `manual-search/desktop` (error): errors: spa: locator.click: Timeout 12000ms exceeded. Call log:   - waiting for getByRole('button', { name: 'Manual' }).first()
- state `manual-search-filters/desktop` (error): errors: spa: locator.click: Timeout 12000ms exceeded. Call log:   - waiting for getByRole('button', { name: 'Manual' }).first()
- state `manual-search/phone` (error): errors: spa: locator.click: Timeout 12000ms exceeded. Call log:   - waiting for getByRole('button', { name: 'Manual' }).first()
- state `manual-search-filters/phone` (error): errors: spa: locator.click: Timeout 12000ms exceeded. Call log:   - waiting for getByRole('button', { name: 'Manual' }).first()

#### UI-LIB-09 — `library.movies` (page:/movies) — gap

- Owner slice: `library`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 45938 (2.22%); full pixels 95670 (3.88%); full size differs (elixir 1920x1283 vs spa 1920x1256); missing lines: Re-scan, Add Movie, Import Files (+5 more); extra lines: Add section, Dashboard, Users (+18 more); missing controls: button | Scan library for new media |, link | Add Movie | /discover?type=movie, link | Import Files | /import?type=movies (+19 more); extra controls: textbox | Grid |, textbox | List |, textbox | Comfortable | (+33 more); missing headings: h1 | Mydia
- `default/phone`: viewport pixels 25416 (8.35%); full pixels 140460 (18.48%); full size differs (elixir 375x2027 vs spa 375x1768); missing lines: Movies, Jump to letter, Q (+5 more); extra lines: Select; missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+21 more); extra controls: textbox | Grid |, textbox | List |, textbox | Comfortable | (+9 more); missing headings: h1 | Mydia

#### UI-LIB-10 — `library.review` (page:/review) — gap

- Owner slice: `library`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 20800 (1.00%); full pixels 20800 (1.00%); missing lines: Test Library 14274, Test Library 14274, Test Library 14402 (+6 more); extra lines: movies, series, movies (+22 more); missing controls: tab | Test Library 14274 0 |, tab | Test Library 14402 0 |, tab | Fictional Imports 1 | (+10 more); extra controls: tab | movies 0 |, tab | series 0 |, tab | movies 1 | (+27 more); missing headings: h1 | Mydia
- `default/phone`: viewport pixels 32000 (10.51%); full pixels 68409 (14.41%); full size differs (elixir 375x1266 vs spa 375x1170); missing lines: Test Library 14274, Test Library 14274, Test Library 14402 (+6 more); extra lines: movies, series, movies (+1 more); missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+14 more); extra controls: tab | movies 0 |, tab | series 0 |, tab | movies 1 | (+6 more); missing headings: h1 | Mydia

#### UI-LIB-11 — `library.show_detail` (page:/tv/:id) — gap

- Owner slice: `library`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 87239 (4.21%); full pixels 87239 (4.21%); title: elixir 'Westmarch Lanterns and the Considerably Longer Fictional Series Title · Mydia' vs spa 'Mydia'; missing lines: SEARCH, Auto, Auto (+34 more); extra lines: An Unusually Long Fictional Episode Title Number 2x3, An Unusually Long Fictional Episode Title Number 2x2, An Unusually Long Fictional Episode Title Number 2x1 (+21 more); missing controls: button | Auto |, button | Manual |, button | Add to Favorites | (+39 more); extra controls: button | 3 An Unusually Long Fictional Episode Title Number 2x3 |, button | Play, no file yet |, button | Unmonitor | (+27 more); missing headings: h2 | History, h1 | Mydia
- `default/phone`: viewport pixels 39857 (13.09%); full pixels 313150 (39.37%); full size differs (elixir 375x2121 vs spa 375x1297); title: elixir 'Westmarch Lanterns and the Considerably Longer Fictional Series Title · Mydia' vs spa 'Mydia'; missing lines: SEARCH, Auto, Auto (+32 more); extra lines: An Unusually Long Fictional Episode Title Number 2x3, An Unusually Long Fictional Episode Title Number 2x2, An Unusually Long Fictional Episode Title Number 2x1; missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+43 more); extra controls: button | 3 An Unusually Long Fictional Episode Title Number 2x3 |, button | Play, no file yet |, button | Unmonitor | (+6 more); missing headings: h1 | Mydia, h2 | History

#### UI-LIB-12 — `library.tv` (page:/tv) — gap

- Owner slice: `library`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 30768 (1.48%); full pixels 30768 (1.48%); missing lines: 1, 1, Re-scan (+5 more); extra lines: Add section, Dashboard, Users (+18 more); missing controls: button | Scan library for new media |, link | Add Series | /discover?type=tv_show, link | Import Files | /import?type=tv (+11 more); extra controls: textbox | Grid |, textbox | List |, textbox | Comfortable | (+25 more); missing headings: h1 | Mydia
- `default/phone`: viewport pixels 19242 (6.32%); full pixels 70753 (19.47%); full size differs (elixir 375x969 vs spa 375x812); missing lines: Jump to letter, W, TV (+4 more); extra lines: Select; missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+14 more); extra controls: textbox | Grid |, textbox | List |, textbox | Comfortable | (+2 more); missing headings: h1 | Mydia

### Slice `downloads`

#### UI-DL-01 — `downloads.clients` (page:/admin/clients) — gap

- Owner slice: `downloads`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 57234 (2.76%); full pixels 57234 (2.76%); missing lines: Configuration, Configuration, 1 (+11 more); extra lines: Download Clients, Refresh, http://localhost:8080 (+17 more); missing controls: link | Clients 1 | /admin/clients, link | Library | /admin/library-paths, button | Configure | (+4 more); extra controls: button | Refresh |, link | Import | /import, link | Dashboard | /admin/dashboard (+12 more); missing headings: h1 | Configuration, h3 | Built-in torrent client, h1 | Mydia; extra headings: h1 | Download Clients
- `default/phone`: viewport pixels 29781 (9.78%); full pixels 58652 (17.38%); full size differs (elixir 375x900 vs spa 375x812); missing lines: Configuration, Clients, 1 (+11 more); extra lines: Download Clients, Refresh, http://localhost:8080 (+4 more); missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+7 more); extra controls: button | Refresh |; missing headings: h1 | Mydia, h1 | Configuration, h3 | Built-in torrent client; extra headings: h1 | Download Clients

#### UI-DL-02 — `downloads.path_mappings` (page:/admin/path-mappings) — gap

- Owner slice: `downloads`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 106382 (5.13%); full pixels 106382 (5.13%); missing lines: Configuration, Configuration, Library (+6 more); extra lines: Add section, Dashboard, Users (+11 more); missing controls: link | Library | /admin/library-paths, link | Path Mappings 0 | /admin/path-mappings, link | Import 1 | /import (+3 more); extra controls: link | Import | /import, link | Dashboard | /admin/dashboard, link | Users | /admin/users (+11 more); missing headings: h1 | Configuration, h1 | Mydia; extra headings: h1 | Path Mappings
- `default/phone`: viewport pixels 112817 (37.05%); full pixels 112817 (37.05%); missing lines: Configuration, 0, Translate download client paths to paths this server sees (+5 more); missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+6 more); missing headings: h1 | Mydia, h1 | Configuration; extra headings: h1 | Path Mappings

#### UI-DL-03 — `downloads.queue` (page:/downloads) — gap

- Owner slice: `downloads`; items: 4 (default/desktop=gap, default/phone=gap, issues/desktop=gap, issues/phone=gap)

- `default/desktop`: viewport pixels 23342 (1.13%); full pixels 23342 (1.13%); missing lines: Downloads, Open fictional-transmission-seedbox-under-the-westmarch-lantern-archi..., / (+13 more); extra lines: Clear completed…, Add section, Dashboard (+19 more); missing controls: link | Open fictional-transmission-seedbox-under-the-westmarch-lanter..., button | More actions |, link | Downloads | /downloads (+13 more); extra controls: button | Clear completed… |, link | Import | /import, link | Dashboard | /admin/dashboard (+19 more); missing headings: h3 | Queue is empty, h1 | Mydia
- `default/phone`: viewport pixels 13501 (4.43%); full pixels 29573 (9.16%); full size differs (elixir 375x861 vs spa 375x812); missing lines: Downloads, Downloads, All clients (+11 more); extra lines: Refresh, Clear completed…; missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+18 more); extra controls: button | Refresh |, button | Clear completed… |; missing headings: h1 | Mydia, h3 | Queue is empty
- state `issues/desktop` (gap): viewport pixels 249411 (12.03%); full pixels 249411 (12.03%); missing lines: Downloads, Open fictional-transmission-seedbox-under-the-westmarch-lantern-archi..., Select (+53 more); extra lines: Clear completed…, Active, Imported (+22 more); missing controls: link | Open fictional-transmission-seedbox-under-the-westmarch-lanter..., button | Select |, button | More actions | (+50 more); extra controls: button | Clear completed… |, button | Active |, button | Imported | (+22 more); missing headings: h1 | Mydia
- state `issues/phone` (gap): viewport pixels 118554 (38.93%); full pixels 503550 (66.44%); full size differs (elixir 375x2021 vs spa 375x812); missing lines: Downloads, Downloads, Issues (+43 more); extra lines: Refresh, Clear completed…, Active (+2 more); missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+55 more); extra controls: button | Refresh |, button | Clear completed… |, button | Active | (+2 more); missing headings: h1 | Mydia

#### UI-DL-04 — `downloads.release_blacklist` (page:/admin/release-blacklist) — gap

- Owner slice: `downloads`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 62124 (3.00%); full pixels 62124 (3.00%); missing lines: Administration, Administration, Requests (+13 more); extra lines: Cleanup expired, Block release, client reported failure (+25 more); missing controls: link | Requests | /admin/requests, link | Background Jobs | /admin/jobs, link | Release Blacklist 1 | /admin/release-blacklist (+4 more); extra controls: button | Cleanup expired |, button | Block release |, link | Import | /import (+17 more); missing headings: h1 | Administration, h1 | Mydia; extra headings: h1 | Release Blacklist
- `default/phone`: viewport pixels 30647 (10.06%); full pixels 38189 (12.20%); full size differs (elixir 375x835 vs spa 375x812); missing lines: Administration, Releases blocked from future searches, Import failed: sample file detected, archive password protected (+10 more); extra lines: Cleanup expired, Block release, client reported failure (+8 more); missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+6 more); extra controls: button | Cleanup expired |, button | Block release |; missing headings: h1 | Mydia, h1 | Administration; extra headings: h1 | Release Blacklist

### Slice `indexers-quality`

#### UI-IQ-01 — `indexers.admin` (page:/admin/indexers) — gap

- Owner slice: `indexers-quality`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 195274 (9.42%); full pixels 195281 (9.42%); missing lines: Configuration, Configuration, 1 (+41 more); extra lines: Refresh, Browse Indexer Library, Add section (+13 more); missing controls: link | Indexers 1 | /admin/indexers, link | Library | /admin/library-paths, button | Test Connection | (+14 more); extra controls: button | Refresh |, button | Browse Indexer Library |, link | Import | /import (+13 more); missing headings: h1 | Configuration, h2 | Indexer Connections 1, h2 | Library Indexers 0 (+2 more); extra headings: h1 | Indexers
- `default/phone`: viewport pixels 23144 (7.60%); full pixels 182252 (37.30%); full size differs (elixir 375x1303 vs spa 375x812); missing lines: Configuration, 1, 1 (+40 more); extra lines: Refresh, Browse Indexer Library; missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+17 more); extra controls: button | Refresh |, button | Browse Indexer Library |; missing headings: h1 | Mydia, h1 | Configuration, h2 | Indexer Connections 1 (+2 more); extra headings: h1 | Indexers

#### UI-IQ-02 — `indexers.search` (page:/search) — gap

- Owner slice: `indexers-quality`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 23112 (1.11%); full pixels 23124 (1.12%); missing lines: Search, 1/1, 1 (+4 more); extra lines: Add section, Dashboard, Users (+17 more); missing controls: textbox | Search for movies, TV shows, or specific releases... |, button | Search |, button | Indexers 1/1 | (+4 more); extra controls: link | Import | /import, link | Dashboard | /admin/dashboard, link | Users | /admin/users (+18 more); missing headings: h1 | Mydia
- `default/phone`: viewport pixels 28963 (9.51%); full pixels 28971 (9.51%); missing lines: Indexers, 1/1, Home (+4 more); missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+8 more); missing headings: h1 | Mydia

#### UI-IQ-03 — `quality.custom_formats` (page:/admin/custom-formats) — gap

- Owner slice: `indexers-quality`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 58552 (2.82%); full pixels 58552 (2.82%); missing lines: Configuration, Configuration, 7 (+6 more); extra lines: Edit, Reset, Edit (+25 more); missing controls: link | Custom Formats 7 | /admin/custom-formats, link | Library | /admin/library-paths, button | Reset to the shipped definition | (+9 more); extra controls: button | Not modified |, button | Not modified |, button | Not modified | (+17 more); missing headings: h1 | Configuration, h1 | Mydia; extra headings: h1 | Custom Formats
- `default/phone`: viewport pixels 28192 (9.26%); full pixels 154786 (34.17%); full size differs (elixir 375x1208 vs spa 375x818); missing lines: Configuration, 7, Rules that score releases (+5 more); extra lines: Edit, Reset, Edit (+11 more); missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+12 more); extra controls: button | Not modified |, button | Not modified |, button | Not modified | (+3 more); missing headings: h1 | Mydia, h1 | Configuration; extra headings: h1 | Custom Formats

#### UI-IQ-04 — `quality.profiles` (page:/admin/quality) — gap

- Owner slice: `indexers-quality`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 85751 (4.14%); full pixels 85751 (4.14%); missing lines: Configuration, Configuration, Browse Presets (+16 more); extra lines: Quality Profiles, Codecs: h265, av1Res: 2160pMovies: 15360-81920MB, Edit (+59 more); missing controls: button | Browse Presets |, button | Import |, link | Quality 9 | /admin/quality (+15 more); extra controls: combobox | None (no default) |, textbox | Movie.2026.1080p.BluRay.x265-GRP |, combobox | Quality Profile (Optional) | (+16 more); missing headings: h1 | Configuration, h1 | Mydia; extra headings: h1 | Quality Profiles
- `default/phone`: viewport pixels 22304 (7.32%); full pixels 171380 (22.93%); full size differs (elixir 375x1583 vs spa 375x1993); missing lines: Configuration, Presets, Import (+16 more); extra lines: Quality Profiles, Custom Formats, Codecs: h265, av1Res: 2160pMovies: 15360-81920MB (+46 more); missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+18 more); extra controls: link | Custom Formats | /admin/custom-formats, combobox | None (no default) |, textbox | Movie.2026.1080p.BluRay.x265-GRP | (+2 more); missing headings: h1 | Mydia, h1 | Configuration; extra headings: h1 | Quality Profiles

### Slice `collections-metadata`

#### UI-CM-01 — `collections.detail` (page:/collections/:id) — error

- Owner slice: `collections-metadata`; items: 4 (default/desktop=gap, default/phone=gap, edit-modal/desktop=error, edit-modal/phone=error)

- `default/desktop`: viewport pixels 688620 (33.21%); full pixels 688620 (33.21%); missing lines: Play All, Player, 1 (+4 more); extra lines: Add section, Dashboard, Users (+18 more); missing controls: link |  | /collections, button | Play All |, button |  | (+13 more); extra controls: button | Actions |, link | The Quiet Harbor of the Fictional Salt Meridian Archipelago: A..., link | Test Movie 15362 | /movies/c532b738-45d5-4e2f-8940-e316051020e5 (+28 more); missing headings: h1 | Mydia
- `default/phone`: viewport pixels 96072 (31.55%); full pixels 295957 (43.82%); full size differs (elixir 375x1801 vs spa 375x1733); missing lines: Play All, Home, Discover (+3 more); missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+16 more); extra controls: link | Collections | /collections, button | Actions |, link | The Quiet Harbor of the Fictional Salt Meridian Archipelago: A... (+7 more); missing headings: h1 | Mydia
- state `edit-modal/desktop` (error): errors: spa: locator.waitFor: Timeout 12000ms exceeded. Call log:   - waiting for locator('#edit-collection-modal[open]').first...
- state `edit-modal/phone` (error): errors: spa: locator.waitFor: Timeout 12000ms exceeded. Call log:   - waiting for locator('#edit-collection-modal[open]').first...

#### UI-CM-02 — `collections.detail_manual` (page:/collections/:id) — gap

- Owner slice: `collections-metadata`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 110130 (5.31%); full pixels 110130 (5.31%); missing lines: Play All, Player, 1 (+4 more); extra lines: Add section, Dashboard, Users (+18 more); missing controls: link |  | /collections, button | Play All |, button |  | (+6 more); extra controls: button | Actions |, link | The Quiet Harbor of the Fictional Salt Meridian Archipelago: A..., link | Collections | /collections (+21 more); missing headings: h1 | Mydia
- `default/phone`: viewport pixels 58893 (19.34%); full pixels 58893 (19.34%); missing lines: Play All, Home, Discover (+3 more); missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+9 more); extra controls: link | Collections | /collections, button | Actions |, link | The Quiet Harbor of the Fictional Salt Meridian Archipelago: A...; missing headings: h1 | Mydia

#### UI-CM-03 — `collections.list` (page:/collections) — error

- Owner slice: `collections-metadata`; items: 6 (default/desktop=gap, default/phone=gap, new-modal/desktop=error, preset-gallery/desktop=error, new-modal/phone=error, preset-gallery/phone=error)

- `default/desktop`: viewport pixels 49018 (2.36%); full pixels 49018 (2.36%); missing lines: Player, 1, 1 (+3 more); extra lines: Add section, Dashboard, Users (+18 more); missing controls: button | Grid |, button | List |, link | Manual | /collections/923e846a-f090-4f66-9d08-75ecc4c13017 (+8 more); extra controls: textbox | Grid |, textbox | List |, link | A Collection With A Long Fictional Name For Wrapping | /collec... (+22 more); missing headings: h1 | Mydia
- `default/phone`: viewport pixels 27183 (8.93%); full pixels 40960 (12.79%); full size differs (elixir 375x854 vs spa 375x812); missing lines: Home, Discover, Movies (+2 more); missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+11 more); extra controls: textbox | Grid |, textbox | List |, link | A Collection With A Long Fictional Name For Wrapping | /collec... (+1 more); missing headings: h1 | Mydia
- state `new-modal/desktop` (error): errors: spa: locator.waitFor: Timeout 12000ms exceeded. Call log:   - waiting for locator('#new-collection-modal[open]').first()
- state `preset-gallery/desktop` (error): errors: spa: locator.waitFor: Timeout 12000ms exceeded. Call log:   - waiting for locator('#preset-gallery-modal[open]').first()
- state `new-modal/phone` (error): errors: spa: locator.waitFor: Timeout 12000ms exceeded. Call log:   - waiting for locator('#new-collection-modal[open]').first()
- state `preset-gallery/phone` (error): errors: spa: locator.waitFor: Timeout 12000ms exceeded. Call log:   - waiting for locator('#preset-gallery-modal[open]').first()

#### UI-CM-04 — `collections.section_detail` (page:/sections/:id) — gap

- Owner slice: `collections-metadata`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 43221 (2.08%); full pixels 92941 (3.77%); full size differs (elixir 1920x1283 vs spa 1920x1256); missing lines: 1, 1, Configuration (+2 more); extra lines: Add section, Dashboard, Users (+18 more); missing controls: button | Grid |, button | List |, button | Comfortable | (+16 more); extra controls: textbox | Grid |, textbox | List |, textbox | Comfortable | (+33 more); missing headings: h1 | Mydia
- `default/phone`: viewport pixels 26517 (8.71%); full pixels 132230 (17.13%); full size differs (elixir 375x2059 vs spa 375x1840); missing lines: Jump to letter, Q, T (+5 more); extra lines: Select; missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+18 more); extra controls: textbox | Grid |, textbox | List |, textbox | Comfortable | (+9 more); missing headings: h1 | Mydia

#### UI-CM-05 — `collections.section_new` (page:/sections/new) — gap

- Owner slice: `collections-metadata`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 20247 (0.98%); full pixels 20247 (0.98%); missing lines: 1, 1, Configuration (+2 more); extra lines: Add section, Dashboard, Users (+18 more); missing controls: link | Import 1 | /import, link | Configuration | /admin/quality, link | Administration 1 | /admin/requests (+1 more); extra controls: link | Import | /import, link | Dashboard | /admin/dashboard, link | Users | /admin/users (+18 more); missing headings: h1 | Mydia
- `default/phone`: viewport pixels 20852 (6.85%); full pixels 20852 (6.85%); missing lines: Home, Discover, Movies (+2 more); missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+5 more); missing headings: h1 | Mydia

#### UI-CM-06 — `collections.smart_space` (page:/admin/smart-space) — gap

- Owner slice: `collections-metadata`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 27909 (1.35%); full pixels 27909 (1.35%); missing lines: Administration, Requests, Background Jobs (+5 more); extra lines: Add section, Dashboard, Users (+15 more); missing controls: link | Requests | /admin/requests, link | Background Jobs | /admin/jobs, link | Import 1 | /import (+3 more); extra controls: link | Import | /import, link | Dashboard | /admin/dashboard, link | Users | /admin/users (+14 more); missing headings: h1 | Mydia; extra headings: h2 | Smart Space
- `default/phone`: viewport pixels 47697 (15.66%); full pixels 47697 (15.66%); missing lines: Watched shows that will move to the trash, and the ones you keep, Home, Discover (+3 more); missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+6 more); missing headings: h1 | Mydia; extra headings: h2 | Smart Space

#### UI-CM-07 — `metadata.discover` (page:/discover) — gap

- Owner slice: `collections-metadata`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 1067351 (51.47%); full pixels 3401900 (73.46%); full size differs (elixir 1920x2412 vs spa 1920x1080); title: elixir 'Discover · Mydia' vs spa 'Mydia'; missing lines: People, Your country, 1 (+4 more); extra lines: Add section, Dashboard, Users (+18 more); missing controls: button | People |, button | Comfortable |, button | Compact | (+6 more); extra controls: textbox | Comfortable |, textbox | Compact |, textbox | Dense | (+21 more); missing headings: h1 | Mydia
- `default/phone`: viewport pixels 92763 (30.46%); full pixels 1401449 (81.51%); full size differs (elixir 375x4585 vs spa 375x812); title: elixir 'Discover · Mydia' vs spa 'Mydia'; missing lines: Discover, Movies, People (+4 more); missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+9 more); extra controls: textbox | Comfortable |, textbox | Compact |; missing headings: h1 | Mydia

### Slice `accounts-settings`

#### UI-AS-01 — `accounts.admin_users` (page:/admin/users) — gap

- Owner slice: `accounts-settings`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 284053 (13.70%); full pixels 284053 (13.70%); missing lines: System, System, 5 (+61 more); extra lines: User Auth Type Role Requests Last Login, Local User - Never, Edit role (+38 more); missing controls: link | Users 5 | /admin/users, link | Import 1 | /import, link | Configuration | /admin/quality (+2 more); extra controls: link | Import | /import, link | Dashboard | /admin/dashboard, link | Users | /admin/users (+14 more); missing headings: h1 | System, h1 | Mydia; extra headings: h1 | Administration
- `default/phone`: viewport pixels 76848 (25.24%); full pixels 393166 (50.00%); full size differs (elixir 375x2097 vs spa 375x1139); missing lines: System, Users, 5 (+61 more); extra lines: Administration, User Auth Type Role Requests Last Login, Local User - Never (+23 more); missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+6 more); missing headings: h1 | Mydia, h1 | System; extra headings: h1 | Administration

#### UI-AS-02 — `accounts.api_keys` (page:/admin/api-keys) — gap

- Owner slice: `accounts-settings`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 42094 (2.03%); full pixels 42094 (2.03%); title: elixir 'Configuration - API Keys · Mydia' vs spa 'API Keys · Mydia'; missing lines: System, System, 1 (+4 more); extra lines: Revoke, Delete, Add section (+15 more); missing controls: link | API Keys 1 | /admin/api-keys, link | Import 1 | /import, link | Configuration | /admin/quality (+2 more); extra controls: link | Import | /import, link | Dashboard | /admin/dashboard, link | API Keys | /admin/api-keys (+14 more); missing headings: h1 | System, h1 | Mydia; extra headings: h1 | Administration
- `default/phone`: viewport pixels 96799 (31.79%); full pixels 96799 (31.79%); title: elixir 'Configuration - API Keys · Mydia' vs spa 'API Keys · Mydia'; missing lines: System, API Keys, 1 (+6 more); extra lines: Administration, Revoke, Delete; missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+6 more); missing headings: h1 | Mydia, h1 | System; extra headings: h1 | Administration

#### UI-AS-03 — `accounts.login` (—) — gap

- Owner slice: `accounts-settings`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 3560 (0.17%); full pixels 3560 (0.17%); title: elixir 'Mydia · Mydia' vs spa 'Mydia'
- `default/phone`: viewport pixels 5116 (1.68%); full pixels 5116 (1.68%); title: elixir 'Mydia · Mydia' vs spa 'Mydia'

#### UI-AS-04 — `accounts.login_totp` (—) — error

- Owner slice: `accounts-settings`; items: 2 (default/desktop=error, default/phone=error)

- `default/desktop`: errors: spa: page.goto: net::ERR_HTTP_RESPONSE_CODE_FAILURE at http://127.0.0.1:43077/auth/login/totp Call log:   - navigating ...
- `default/phone`: errors: spa: page.goto: net::ERR_HTTP_RESPONSE_CODE_FAILURE at http://127.0.0.1:43077/auth/login/totp Call log:   - navigating ...

#### UI-AS-05 — `accounts.profile` (page:/profile) — gap

- Owner slice: `accounts-settings`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 165838 (8.00%); full pixels 1470595 (21.42%); full size differs (elixir 1920x3575 vs spa 1920x2841); missing lines: Avatar Image, OR PROVIDE AN IMAGE URL, System (+125 more); extra lines: Español, Português (Brasil), Српски (+204 more); missing controls: textbox |  |, button | System |, button | Light | (+20 more); extra controls: textbox | system |, textbox | light |, textbox | dark | (+36 more); missing headings: h2 | Integrations, h2 | Devices, h1 | Mydia
- `default/phone`: viewport pixels 11519 (3.78%); full pixels 526750 (27.59%); full size differs (elixir 375x5091 vs spa 375x4288); missing lines: Avatar Image, OR PROVIDE AN IMAGE URL, Automatic follows your browser. Percentages show how much of Mydia is... (+125 more); extra lines: Español, Português (Brasil), Српски (+183 more); missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+24 more); extra controls: textbox | system |, textbox | light |, textbox | dark | (+15 more); missing headings: h1 | Mydia, h2 | Integrations, h2 | Devices

#### UI-AS-06 — `accounts.setup` (—) — gap

- Owner slice: `accounts-settings`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 27328 (1.32%); full pixels 27328 (1.32%); title: elixir 'Welcome to Mydia · Mydia' vs spa 'Mydia'
- `default/phone`: viewport pixels 18075 (5.94%); full pixels 48179 (13.19%); full size differs (elixir 413x812 vs spa 450x812); title: elixir 'Welcome to Mydia · Mydia' vs spa 'Mydia'

#### UI-AS-07 — `settings.admin_settings` (page:/admin/settings) — gap

- Owner slice: `accounts-settings`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 142870 (6.89%); full pixels 4179945 (34.13%); full size differs (elixir 1920x4084 vs spa 1920x6378); missing lines: System, System, Runtime server settings (+137 more); extra lines: Import Theme, No custom themes, Interface language Default (+174 more); missing controls: combobox | Original language |, textbox | English |, textbox | Spanish | (+41 more); extra controls: button | Import Theme |, textbox | Metadata language |, textbox | Local Auth Enabled | (+79 more); missing headings: h1 | System, h2 | Themes 0, h2 | Outbound proxy (+3 more); extra headings: h1 | Configuration, h2 | Themes, h2 | Proxy (+3 more)
- `default/phone`: viewport pixels 25965 (8.53%); full pixels 1256753 (36.06%); full size differs (elixir 375x6075 vs spa 375x9294); missing lines: System, Settings, Runtime server settings (+139 more); extra lines: Configuration, Import Theme, No custom themes (+159 more); missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+46 more); extra controls: button | Import Theme |, textbox | Metadata language |, textbox | Local Auth Enabled | (+63 more); missing headings: h1 | Mydia, h1 | System, h2 | Themes 0 (+3 more); extra headings: h1 | Configuration, h2 | Themes, h2 | Proxy (+3 more)

#### UI-AS-08 — `settings.library_paths` (page:/admin/library-paths) — gap

- Owner slice: `accounts-settings`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 65278 (3.15%); full pixels 65278 (3.15%); missing lines: Configuration, Export, Library (+9 more); extra lines: Edit, Delete, Edit (+16 more); missing controls: button | Export |, link | Library 3 | /admin/library-paths, button | Actions | (+6 more); extra controls: link | Import | /import, link | Dashboard | /admin/dashboard, link | Users | /admin/users (+10 more); missing headings: h1 | Mydia
- `default/phone`: viewport pixels 39249 (12.89%); full pixels 39249 (12.89%); missing lines: Export, Library, 3 (+6 more); extra lines: Edit, Delete, Edit (+3 more); missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+10 more); missing headings: h1 | Mydia

### Slice `system-streaming`

#### UI-SS-01 — `streaming.admin_dashboard` (page:/admin/dashboard) — gap

- Owner slice: `system-streaming`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 43261 (2.09%); full pixels 43261 (2.09%); missing lines: System, System, Playback activity and active sessions (+10 more); extra lines: Chart, Table, 2026-11-18 (+16 more); missing controls: link | Open Player | /player, link | Import 1 | /import, link | Configuration | /admin/quality (+2 more); extra controls: button | Chart |, button | Table |, link | Import | /import (+13 more); missing headings: h1 | System, h1 | Mydia; extra headings: h1 | Dashboard
- `default/phone`: viewport pixels 11300 (3.71%); full pixels 63565 (16.25%); full size differs (elixir 375x1043 vs spa 375x886); missing lines: System, Playback activity and active sessions, Nov 17 (+7 more); extra lines: Chart, Table, 2026-11-18 (+1 more); missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+6 more); extra controls: button | Chart |, button | Table |; missing headings: h1 | Mydia, h1 | System; extra headings: h1 | Dashboard

#### UI-SS-02 — `streaming.play` (page:/play/:type/:id) — gap

- Owner slice: `system-streaming`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 1329574 (64.12%); full pixels 1329574 (64.12%); title: elixir 'Playing: The Quiet Harbor of the Fictional Salt Meridian Archipelago: An Extended Edition · Mydia' vs spa 'Mydia'; missing lines: The Quiet Harbor of the Fictional Salt Meridian Archipelago: An Exten..., 2021, 10 (+4 more); extra lines: Back, Direct Play, Mydia (+40 more); missing controls: link |  | /media/067229e2-bee5-4e29-88ee-e85568acfb3c, textbox | 0 |, button | Play/Pause | (+7 more); extra controls: button | Back |, link | Home | /, link | Discover | /discover (+31 more); missing headings: h1 | The Quiet Harbor of the Fictional Salt Meridian Archipelago: An ...
- `default/phone`: viewport pixels 239269 (78.58%); full pixels 239269 (78.58%); title: elixir 'Playing: The Quiet Harbor of the Fictional Salt Meridian Archipelago: An Extended Edition · Mydia' vs spa 'Mydia'; missing lines: The Quiet Harbor of the Fictional Salt Meridian Archipelago: An Exten..., 2021, 10 (+2 more); extra lines: Mydia, Back, Direct Play; missing controls: link |  | /media/067229e2-bee5-4e29-88ee-e85568acfb3c, textbox | 0 |, button | Play/Pause | (+5 more); extra controls: button | Back |; missing headings: h1 | The Quiet Harbor of the Fictional Salt Meridian Archipelago: An ...

#### UI-SS-03 — `system.activity` (page:/activity) — gap

- Owner slice: `system-streaming`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 88614 (4.27%); full pixels 285897 (9.36%); full size differs (elixir 1920x1591 vs spa 1920x1478); missing lines: System, Download failed: The.Quiet.Harbor.S01E01.2160p.WEB-DL.DDP5.1.Atmos.DV..., Download failed: The.Quiet.Harbor.S01E01.2160p.WEB-DL.DDP5.1.Atmos.DV... (+7 more); extra lines: Download failed: The.Quiet.Harbor.S01E01.2160p.WEB-DL.DDP5.1.Atmos.DV..., Download failed: The.Quiet.Harbor.S01E01.2160p.WEB-DL.DDP5.1.Atmos.DV..., Download failed: The.Quiet.Harbor.S01E01.2160p.WEB-DL.DDP5.1.Atmos.DV... (+23 more); missing controls: link | Import 1 | /import, link | Configuration | /admin/quality, link | Administration 1 | /admin/requests (+1 more); extra controls: link | Import | /import, link | Dashboard | /admin/dashboard, link | Users | /admin/users (+18 more); missing headings: h1 | Mydia
- `default/phone`: viewport pixels 16812 (5.52%); full pixels 298760 (24.90%); full size differs (elixir 375x3077 vs spa 390x2472); missing lines: Downloads, Download failed: The.Quiet.Harbor.S01E01.2160p.WEB-DL.DDP5.1.Atmos.DV..., Download failed: The.Quiet.Harbor.S01E01.2160p.WEB-DL.DDP5.1.Atmos.DV... (+7 more); extra lines: Download failed: The.Quiet.Harbor.S01E01.2160p.WEB-DL.DDP5.1.Atmos.DV..., Download failed: The.Quiet.Harbor.S01E01.2160p.WEB-DL.DDP5.1.Atmos.DV..., Download failed: The.Quiet.Harbor.S01E01.2160p.WEB-DL.DDP5.1.Atmos.DV... (+2 more); missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+5 more); missing headings: h1 | Mydia

#### UI-SS-04 — `system.changelog` (page:/changelog) — gap

- Owner slice: `system-streaming`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 72199 (3.48%); full pixels 80391487 (79.68%); full size differs (elixir 1920x3308 vs spa 1920x52548); title: elixir "What's new · Mydia" vs spa 'Changelog · Mydia'; missing lines: What's new, Release notes for the version of Mydia this server is running., v0.20.0 (+64 more); extra lines: Changelog, What's new in Mydia., 0.20.0 (+593 more); missing controls: button | v0.20.0 |, button | v0.19.1 |, link |  | https://github.com/getmydia/mydia/compare/v0.19.0...v0.19.1 (+86 more); extra controls: link | rqbit | https://github.com/ikatson/rqbit, link | getmydia/mydia | https://github.com/getmydia/mydia/issues, link | Import | /import (+20 more); missing headings: h1 | What's new, h2 | v0.20.0, h2 | (+117 more); extra headings: h1 | Changelog, h2 | 0.20.0, h2 | Built-in VPN and downloads (+117 more)
- `default/phone`: viewport pixels 23541 (7.73%); full pixels 34831501 (80.34%); full size differs (elixir 375x3440 vs spa 441x98307); title: elixir "What's new · Mydia" vs spa 'Changelog · Mydia'; missing lines: What's new, Release notes for the version of Mydia this server is running., v0.20.0 (+47 more); extra lines: Changelog, What's new in Mydia., 0.20.0 (+595 more); missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+90 more); extra controls: link | rqbit | https://github.com/ikatson/rqbit, link | getmydia/mydia | https://github.com/getmydia/mydia/issues; missing headings: h1 | Mydia, h1 | What's new, h2 | v0.20.0 (+117 more); extra headings: h1 | Changelog, h2 | 0.20.0, h2 | Built-in VPN and downloads (+117 more)

#### UI-SS-05 — `system.jobs` (page:/admin/jobs) — gap

- Owner slice: `system-streaming`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 85606 (4.13%); full pixels 2840247 (38.88%); full size differs (elixir 1920x3805 vs spa 1920x2204); missing lines: Administration, Administration, Requests (+436 more); extra lines: Queue Stats, maintenance, scheduled: 1 (+95 more); missing controls: link | Requests | /admin/requests, link | Background Jobs | /admin/jobs, button | Trigger now | (+29 more); extra controls: button | maintenance 1 scheduled: 1 |, combobox | All Queues |, link | Import | /import (+16 more); missing headings: h1 | Administration, h2 | Scheduled Jobs 26, h2 | Job History (+1 more); extra headings: h1 | Background Jobs, h2 | Queue Stats, h2 | Workers 12 (+1 more)
- `default/phone`: viewport pixels 23844 (7.83%); full pixels 3863558 (72.22%); full size differs (elixir 375x14265 vs spa 375x2451); missing lines: Administration, Scheduled jobs and execution history, Scheduled Jobs (+432 more); extra lines: Queue Stats, maintenance, 1 (+79 more); missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+32 more); extra controls: button | maintenance 1 scheduled: 1 |, combobox | All Queues |; missing headings: h1 | Mydia, h1 | Administration, h2 | Scheduled Jobs 26 (+1 more); extra headings: h1 | Background Jobs, h2 | Queue Stats, h2 | Workers 12 (+1 more)

#### UI-SS-06 — `system.status` (page:/admin/status) — gap

- Owner slice: `system-streaming`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 46534 (2.24%); full pixels 46534 (2.24%); missing lines: System, Server, database and service health, 0.0.0-dev (+12 more); extra lines: 0.1.0dev, 156.16 MB, /tmp/tmp.iWlY87Vu1V/rust.db (+18 more); missing controls: link | 0.0.0-dev | /changelog, link | Import 1 | /import, link | Configuration | /admin/quality (+2 more); extra controls: link | Import | /import, link | Dashboard | /admin/dashboard, link | Library Paths | /admin/library-paths (+13 more); missing headings: h1 | Mydia
- `default/phone`: viewport pixels 29227 (9.60%); full pixels 99372 (24.07%); full size differs (elixir 375x1101 vs spa 375x888); missing lines: Status, Server, database and service health, 0.0.0-dev (+14 more); extra lines: 0.1.0dev, 156.3 MB, 7m 50s (+3 more); missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+7 more); missing headings: h1 | Mydia

### Slice `small-admin`

#### UI-SA-01 — `small.admin_requests` (page:/admin/requests) — gap

- Owner slice: `small-admin`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 38294 (1.85%); full pixels 38294 (1.85%); missing lines: Administration, Administration, Requests (+4 more); extra lines: Manage Requests, Request Statistics, Total (+32 more); missing controls: link | Requests 1 | /admin/requests, link | Background Jobs | /admin/jobs, button | Pending | (+7 more); extra controls: button | Parity Editor 3 1 |, tab | Pending |, tab | All | (+20 more); missing headings: h1 | Administration, h1 | Mydia; extra headings: h1 | Manage Requests, h2 | Request Statistics, h3 | Requests by User
- `default/phone`: viewport pixels 29299 (9.62%); full pixels 29299 (9.62%); missing lines: Administration, Requests, Approve or reject media requests from guests (+5 more); extra lines: Manage Requests, Request Statistics, Total (+17 more); missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+10 more); extra controls: button | Parity Editor 3 1 |, tab | Pending |, tab | All | (+3 more); missing headings: h1 | Mydia, h1 | Administration; extra headings: h1 | Manage Requests, h2 | Request Statistics, h3 | Requests by User

#### UI-SA-02 — `small.devices` (page:/devices) — gap

- Owner slice: `small-admin`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 52925 (2.55%); full pixels 81485 (3.87%); full size differs (elixir 1920x1080 vs spa 1920x1097); missing lines: Web, Play in this browser, Player (+5 more); extra lines: ios, Revoke access, Remove device (+25 more); missing controls: button | Revoke access |, button | Remove device |, button | Remove device | (+6 more); extra controls: button | Revoke access: Parity Phone |, button | Remove device: Parity Phone |, button | Remove device: Parity Old Tablet | (+22 more); missing headings: h1 | Mydia
- `default/phone`: viewport pixels 19959 (6.55%); full pixels 54183 (9.02%); full size differs (elixir 375x1601 vs spa 375x1548); missing lines: Web, Play in this browser, Home (+4 more); extra lines: ios, Revoke access, Remove device (+4 more); missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+9 more); extra controls: button | Revoke access: Parity Phone |, button | Remove device: Parity Phone |, button | Remove device: Parity Old Tablet | (+1 more); missing headings: h1 | Mydia

#### UI-SA-03 — `small.import_lists` (page:/admin/import-lists) — gap

- Owner slice: `small-admin`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 31859 (1.54%); full pixels 31859 (1.54%); missing lines: 1, 1, Configuration (+2 more); extra lines: Add section, Dashboard, Users (+18 more); missing controls: button | Sync |, button | Items |, button | Edit | (+5 more); extra controls: button | Sync Fictional Trending Movies |, button | Items Fictional Trending Movies |, button | Edit Fictional Trending Movies | (+22 more); missing headings: h1 | Import Lists 1, h1 | Mydia; extra headings: h1 | Import Lists, h3 | Fictional Trending Movies
- `default/phone`: viewport pixels 15632 (5.13%); full pixels 18911 (6.13%); full size differs (elixir 375x822 vs spa 375x812); missing lines: Home, Discover, Movies (+2 more); missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+9 more); extra controls: button | Sync Fictional Trending Movies |, button | Items Fictional Trending Movies |, button | Edit Fictional Trending Movies | (+1 more); missing headings: h1 | Mydia, h1 | Import Lists 1; extra headings: h1 | Import Lists, h3 | Fictional Trending Movies

#### UI-SA-04 — `small.media_servers` (page:/admin/media-servers) — gap

- Owner slice: `small-admin`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 34142 (1.65%); full pixels 34142 (1.65%); missing lines: Configuration, Configuration, Library (+5 more); extra lines: Refresh, Sync runs, Test (+16 more); missing controls: link | Library | /admin/library-paths, link | Media Servers 1 | /admin/media-servers, link | Import 1 | /import (+3 more); extra controls: button | Refresh |, button | Sync runs |, link | Import | /import (+13 more); missing headings: h1 | Configuration, h1 | Mydia; extra headings: h1 | Media Servers, h2 | Fictional Jellyfin
- `default/phone`: viewport pixels 85615 (28.12%); full pixels 85615 (28.12%); missing lines: Configuration, Plex and Jellyfin refresh and watched-status sync, Home (+4 more); extra lines: Refresh, Sync runs, Test (+2 more); missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+6 more); extra controls: button | Refresh |, button | Sync runs |; missing headings: h1 | Mydia, h1 | Configuration; extra headings: h1 | Media Servers, h2 | Fictional Jellyfin

#### UI-SA-05 — `small.remote_access` (page:/admin/remote-access) — gap

- Owner slice: `small-admin`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 35270 (1.70%); full pixels 35270 (1.70%); missing lines: System, System, Player (+4 more); extra lines: Add section, Library Paths, Subtitle Providers (+12 more); missing controls: textbox | on |, link | Open Player | /player, link | Import 1 | /import (+3 more); extra controls: switch | Allow player connections |, link | Import | /import, link | Library Paths | /admin/library-paths (+12 more); missing headings: h1 | System, h1 | Mydia; extra headings: h1 | Remote Access
- `default/phone`: viewport pixels 77018 (25.29%); full pixels 77018 (25.29%); missing lines: System, Home, Discover (+3 more); missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+7 more); extra controls: switch | Allow player connections |; missing headings: h1 | Mydia, h1 | System; extra headings: h1 | Remote Access

#### UI-SA-06 — `small.requests` (page:/requests) — gap

- Owner slice: `small-admin`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 36124 (1.74%); full pixels 36124 (1.74%); missing lines: 1, 1, Configuration (+2 more); extra lines: New Request, All, Movie (+23 more); missing controls: link | Request Movie | /discover?type=movie, link | Request Movie | /discover?type=movie, link | Import 1 | /import (+3 more); extra controls: button | New Request |, link | Request Movie | /discover, combobox | Filter by media type | (+23 more); missing headings: h1 | Mydia
- `default/phone`: viewport pixels 51076 (16.77%); full pixels 51076 (16.77%); missing lines: Home, Discover, Movies (+2 more); extra lines: New Request, All, Movie (+2 more); missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+7 more); extra controls: button | New Request |, link | Request Movie | /discover, combobox | Filter by media type | (+2 more); missing headings: h1 | Mydia

#### UI-SA-07 — `small.subtitle_providers` (page:/admin/subtitle-providers) — gap

- Owner slice: `small-admin`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 52480 (2.53%); full pixels 52480 (2.53%); missing lines: Configuration, Configuration, Library (+10 more); extra lines: Gestdown Default, gestdown, Test configuration (+20 more); missing controls: link | Library | /admin/library-paths, link | Subtitle Providers 2 | /admin/subtitle-providers, link | Import 1 | /import (+3 more); extra controls: link | Import | /import, link | Dashboard | /admin/dashboard, link | Users | /admin/users (+11 more); missing headings: h1 | Configuration, h1 | Mydia; extra headings: h1 | Subtitle Providers
- `default/phone`: viewport pixels 50099 (16.45%); full pixels 50099 (16.45%); missing lines: Configuration, 2, Where subtitles are searched and downloaded (+9 more); extra lines: Gestdown Default, gestdown, Test configuration (+6 more); missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+6 more); missing headings: h1 | Mydia, h1 | Configuration; extra headings: h1 | Subtitle Providers

### Slice `plugins`

#### UI-PL-01 — `plugins.admin` (page:/admin/plugins) — gap

- Owner slice: `plugins`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 65704 (3.17%); full pixels 65704 (3.17%); missing lines: System, System, 3 (+31 more); extra lines: 0, Sideload plugin, No plugins installed yet. Browse the store to add one. (+18 more); missing controls: link | Plugins 3 | /admin/plugins, button | More |, button | More | (+17 more); extra controls: button | Sideload plugin |, link | Import | /import, link | Dashboard | /admin/dashboard (+15 more); missing headings: h1 | System, h2 | Plugin sources, h1 | Mydia; extra headings: h1 | Plugins, h3 | Plugin sources
- `default/phone`: viewport pixels 26950 (8.85%); full pixels 177538 (37.04%); full size differs (elixir 375x1278 vs spa 375x812); missing lines: System, 3, Sandboxed extensions and their capabilities (+30 more); extra lines: 0, Sideload plugin, No plugins installed yet. Browse the store to add one. (+2 more); missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+21 more); extra controls: button | Sideload plugin |; missing headings: h1 | Mydia, h1 | System, h2 | Plugin sources; extra headings: h1 | Plugins, h3 | Plugin sources

#### UI-PL-02 — `plugins.integrations` (page:/integrations) — gap

- Owner slice: `plugins`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 18832 (0.91%); full pixels 18832 (0.91%); missing lines: Simkl Sync, This connection is managed by the third-party plugin Simkl Sync; it w..., Connect Simkl Sync (+5 more); extra lines: No integrations yet. Install a plugin that connects to a service., Browse plugins, Add section (+20 more); missing controls: button | Connect Simkl Sync |, link | Import 1 | /import, link | Configuration | /admin/quality (+2 more); extra controls: link | Browse plugins | /admin/plugins, link | Import | /import, link | Dashboard | /admin/dashboard (+19 more); missing headings: h3 | Simkl Sync, h1 | Mydia
- `default/phone`: viewport pixels 90582 (29.75%); full pixels 90582 (29.75%); missing lines: Simkl Sync, This connection is managed by the third-party plugin Simkl Sync; it w..., Connect Simkl Sync (+5 more); extra lines: No integrations yet. Install a plugin that connects to a service., Browse plugins; missing controls: button | System theme |, button | Light theme |, button | Dark theme | (+6 more); extra controls: link | Browse plugins | /admin/plugins; missing headings: h1 | Mydia, h3 | Simkl Sync

## Exclusions and accepted deviations

- `page:/plugins/:slug` and `page:/plugins/:slug/activity` (`plugins.page`, `plugins.activity`): excluded in the catalog because the plugin guest frame requires an enabled wasm fixture not yet shared by both runtimes. Documented in `web/visual/screens/plugins.mjs`.
- Elixir's third-party ErrorTracker pages at `/admin/errors[/:id/:occurrence_id]`: not Mydia-authored layout; the SPA's own `/admin/errors` page is not a parity target.
- Flutter `/player` app: separate existing app, intentionally not part of this SPA parity harness.
- Playback video decoder surface is masked (`streaming.play`); the surrounding player chrome is compared.
- Empty-state seed (`empty`) and the full theme/radius matrix screens are catalogued in the plan but not yet expanded in this run; only `full` and `fresh` seeds were captured here.
