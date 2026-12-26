# UI parity gap register

Generated from the differential visual harness (`scripts/ui-parity.sh --live`) against the Elixir Mydia server at baseline commit `870a9ecb0`, with the Elixir assets rebuilt from that checkout (`mix assets.build`). Run data: `web/visual/out/post-fixes/`.

Acceptance rule: initial-viewport and full-page screenshots match Elixir at 1920x1080 and 375x812 with zero differing pixels outside declared dynamic masks; visible text, headings, interactive controls (role + accessible name + target), document title and page dimensions match; every catalogued state is reachable through the shared semantic locator. `pixelmatch` uses a 0.1 colour threshold and ignores anti-aliased pixels.

`parityPage` links each screen to its existing surface in `parity/inventory.json` and the owning slice's `PARITY.toml`.

## Summary by slice

| Slice | Screens | Items | Passed | Gap | Error |
| --- | ---: | ---: | ---: | ---: | ---: |
| `accounts-settings` | 8 | 16 | 2 | 14 | 0 |
| `collections-metadata` | 7 | 20 | 7 | 13 | 0 |
| `downloads` | 4 | 10 | 0 | 10 | 0 |
| `indexers-quality` | 4 | 8 | 2 | 6 | 0 |
| `library` | 12 | 29 | 2 | 23 | 4 |
| `plugins` | 1 | 2 | 2 | 0 | 0 |
| `small-admin` | 7 | 14 | 4 | 10 | 0 |
| `system-streaming` | 6 | 12 | 4 | 8 | 0 |

23 of 109 full-seed items are pixel-identical; 82 full-seed items still show a gap and 4 manual-search states are unreachable on the SPA. The two fresh-seed setup items remain gaps.

## Remaining cross-screen work

- **Shared shell/mobile:** desktop navigation now matches the Elixir hubs and counts; the remaining shell-owned differences are mostly phone chrome (bottom dock, header theme controls, main height) and sub-pixel font/focus rendering. Several feature-local copies of hub chrome/components still need deduplicating with `web/src/components/AdminPage.tsx`.
- **Library detail pages:** `/media/:id`, `/movies/:id` and `/tv/:id` have Elixir's layout, actions and popups (the register below predates that).
- **Environment-dependent pages:** status, jobs, changelog and settings show runtime/host/ffmpeg data that cannot zero out across the two runtimes (debug `dev` badge, Rust vs Elixir version, live job timings, temp DB path, `PHX_HOST` vs localhost).
- **Content residuals named by the fix agents:** small-admin timezone and reduced approve modal; a few older accounts modals; shell Install/Send feedback menu items.
- **Intended differences:** a new account's first visit to Home goes to the guided setup at `/welcome`, which has no Elixir page and so no catalog entry; Home adds an invitation to it for accounts that predate it and a "Finish setting up" card for admins; first-run setup and Create Local User have no email field; Profile has a "Tour" card linking to `/welcome`.
- **Accepted exclusions:** plugin guest frames (`/plugins/:slug[/activity]`) still need a shared wasm fixture; third-party Elixir ErrorTracker pages and the separate Flutter `/player` app are not parity targets.

## Gap register

### Slice `library`

#### UI-LIB-01 — `library.admin_duplicates` (page:/admin/duplicates) — gap

- Owner slice: `library`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 1757 (0.08%); full pixels 1757 (0.08%)
- `default/phone`: viewport pixels 562 (0.18%); full pixels 562 (0.13%)

#### UI-LIB-02 — `library.admin_storage_backends` (page:/admin/storage-backends) — gap

- Owner slice: `library`; items: 2 (default/desktop=gap, default/phone=identical)

- `default/desktop`: viewport pixels 1563 (0.08%); full pixels 1563 (0.08%)
- `default/phone`: viewport pixels 0 (0.00%); full pixels 0 (0.00%)

#### UI-LIB-03 — `library.admin_trash` (page:/admin/trash) — gap

- Owner slice: `library`; items: 2 (default/desktop=gap, default/phone=identical)

- `default/desktop`: viewport pixels 1765 (0.09%); full pixels 1765 (0.09%)
- `default/phone`: viewport pixels 0 (0.00%); full pixels 0 (0.00%)

#### UI-LIB-04 — `library.calendar` (page:/calendar) — gap

- Owner slice: `library`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 2 (0.00%); full pixels 2 (0.00%)
- `default/phone`: viewport pixels 6002 (1.97%); full pixels 6002 (1.97%)

#### UI-LIB-05 — `library.home` (page:/) — gap

- Owner slice: `library`; items: 3 (default/desktop=gap, default/phone=gap, drawer/phone=gap)

- `default/desktop`: viewport pixels 2180 (0.11%); full pixels 7971 (0.17%); missing lines: Checking…; extra lines: 1 to review; missing controls: link | Duplicates Checking… | /admin/duplicates; extra controls: link | Duplicates 1 to review | /admin/duplicates
- `default/phone`: viewport pixels 0 (0.00%); full pixels 7045 (0.62%); missing lines: Checking…; extra lines: 1 to review; missing controls: link | Duplicates Checking… | /admin/duplicates; extra controls: link | Duplicates 1 to review | /admin/duplicates
- state `drawer/phone` (gap): viewport pixels 6255 (2.05%); full pixels 13254 (1.17%); missing lines: Checking…; extra lines: 1 to review, TV, Home (+3 more); missing controls: link | Duplicates Checking… | /admin/duplicates; extra controls: link | Duplicates 1 to review | /admin/duplicates, link | Movies | /movies, link | TV | /tv (+3 more)

#### UI-LIB-06 — `library.import` (page:/import) — gap

- Owner slice: `library`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 178 (0.01%); full pixels 178 (0.01%); missing controls: textbox | true |, textbox | on |, textbox | on | (+3 more); extra controls: button | All 0 |, button | Ready 0 |, button | Needs attention 0 | (+3 more)
- `default/phone`: viewport pixels 18 (0.01%); full pixels 177 (0.04%); missing controls: textbox | true |, textbox | on |, textbox | on | (+3 more); extra controls: button | All 0 |, button | Ready 0 |, button | Needs attention 0 | (+3 more)

#### UI-LIB-07 — `library.media_detail` (page:/media/:id) — gap

- Owner slice: `library`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 101659 (4.90%); full pixels 101659 (4.90%); missing lines: SEARCH, Auto, Manual (+23 more); extra lines: Files; missing controls: link | Play Movie | /player/#/player/movie/067229e2-bee5-4e29-88ee-e8..., button | Auto |, button | Manual | (+24 more); extra controls: link | Play Movie | /play/movie/067229e2-bee5-4e29-88ee-e85568acfb3c; missing headings: h2 | Media Files, h2 | History; extra headings: h2 | Files
- `default/phone`: viewport pixels 47820 (15.70%); full pixels 266085 (29.03%); full size differs (elixir 375x2444 vs spa 375x1868); missing lines: SEARCH, Auto, Manual (+21 more); extra lines: Files; missing controls: link | Play Movie | /player/#/player/movie/067229e2-bee5-4e29-88ee-e8..., button | Auto |, button | Manual | (+24 more); extra controls: link | Play Movie | /play/movie/067229e2-bee5-4e29-88ee-e85568acfb3c; missing headings: h2 | Media Files, h2 | History; extra headings: h2 | Files

#### UI-LIB-08 — `library.movie_detail` (page:/movies/:id) — error

- Owner slice: `library`; items: 6 (default/desktop=gap, default/phone=gap, manual-search/desktop=error, manual-search-filters/desktop=error, manual-search/phone=error, manual-search-filters/phone=error)

- `default/desktop`: viewport pixels 101659 (4.90%); full pixels 101659 (4.90%); missing lines: SEARCH, Auto, Manual (+23 more); extra lines: Files; missing controls: link | Play Movie | /player/#/player/movie/067229e2-bee5-4e29-88ee-e8..., button | Auto |, button | Manual | (+24 more); extra controls: link | Play Movie | /play/movie/067229e2-bee5-4e29-88ee-e85568acfb3c; missing headings: h2 | Media Files, h2 | History; extra headings: h2 | Files
- `default/phone`: viewport pixels 47820 (15.70%); full pixels 266014 (29.02%); full size differs (elixir 375x2444 vs spa 375x1868); missing lines: SEARCH, Auto, Manual (+21 more); extra lines: Files; missing controls: link | Play Movie | /player/#/player/movie/067229e2-bee5-4e29-88ee-e8..., button | Auto |, button | Manual | (+24 more); extra controls: link | Play Movie | /play/movie/067229e2-bee5-4e29-88ee-e85568acfb3c; missing headings: h2 | Media Files, h2 | History; extra headings: h2 | Files
- state `manual-search/desktop` (error): errors: spa: locator.click: Timeout 12000ms exceeded. Call log:   - waiting for getByRole('button', { name: 'Manual' }).first()
- state `manual-search-filters/desktop` (error): errors: spa: locator.click: Timeout 12000ms exceeded. Call log:   - waiting for getByRole('button', { name: 'Manual' }).first()
- state `manual-search/phone` (error): errors: spa: locator.click: Timeout 12000ms exceeded. Call log:   - waiting for getByRole('button', { name: 'Manual' }).first()
- state `manual-search-filters/phone` (error): errors: spa: locator.click: Timeout 12000ms exceeded. Call log:   - waiting for getByRole('button', { name: 'Manual' }).first()

#### UI-LIB-09 — `library.movies` (page:/movies) — gap

- Owner slice: `library`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 21569 (1.04%); full pixels 72810 (2.95%); full size differs (elixir 1920x1284 vs spa 1920x1256); missing controls: button | Grid |, button | List |, button | Comfortable | (+12 more); extra controls: textbox | Grid |, textbox | List |, textbox | Comfortable | (+12 more)
- `default/phone`: viewport pixels 6787 (2.23%); full pixels 76953 (10.10%); full size differs (elixir 375x2032 vs spa 375x1924); missing controls: button | Grid |, button | List |, button | Comfortable | (+9 more); extra controls: textbox | Grid |, textbox | List |, textbox | Comfortable | (+9 more)

#### UI-LIB-10 — `library.review` (page:/review) — gap

- Owner slice: `library`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 178 (0.01%); full pixels 178 (0.01%); missing controls: textbox | true |, textbox | on |, textbox | on | (+3 more); extra controls: button | All 0 |, button | Ready 0 |, button | Needs attention 0 | (+3 more)
- `default/phone`: viewport pixels 18 (0.01%); full pixels 177 (0.04%); missing controls: textbox | true |, textbox | on |, textbox | on | (+3 more); extra controls: button | All 0 |, button | Ready 0 |, button | Needs attention 0 | (+3 more)

#### UI-LIB-11 — `library.show_detail` (page:/tv/:id) — gap

- Owner slice: `library`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 94402 (4.55%); full pixels 94402 (4.55%); missing lines: SEARCH, Auto, Auto (+31 more); missing controls: link | Start Watching | /player/#/player/episode/b2f310e5-651b-4955-a..., button | Auto |, button | Manual | (+38 more); extra controls: link | Start Watching | /play/episode/b2f310e5-651b-4955-a9d7-630531e..., button | 3 An Unusually Long Fictional Episode Title Number 1x3 |, button | Unmonitor | (+5 more); missing headings: h2 | History
- `default/phone`: viewport pixels 47659 (15.65%); full pixels 333140 (39.22%); full size differs (elixir 375x2265 vs spa 375x1425); missing lines: SEARCH, Auto, Auto (+29 more); missing controls: link | Start Watching | /player/#/player/episode/b2f310e5-651b-4955-a..., button | Auto |, button | Manual | (+38 more); extra controls: link | Start Watching | /play/episode/b2f310e5-651b-4955-a9d7-630531e..., button | 3 An Unusually Long Fictional Episode Title Number 1x3 |, button | Unmonitor | (+5 more); missing headings: h2 | History

#### UI-LIB-12 — `library.tv` (page:/tv) — gap

- Owner slice: `library`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 9832 (0.47%); full pixels 9832 (0.47%); missing controls: button | Grid |, button | List |, button | Comfortable | (+4 more); extra controls: textbox | Grid |, textbox | List |, textbox | Comfortable | (+4 more)
- `default/phone`: viewport pixels 4747 (1.56%); full pixels 8685 (2.39%); full size differs (elixir 375x970 vs spa 375x958); missing controls: button | Grid |, button | List |, button | Comfortable | (+2 more); extra controls: textbox | Grid |, textbox | List |, textbox | Comfortable | (+2 more)

### Slice `downloads`

#### UI-DL-01 — `downloads.clients` (page:/admin/clients) — gap

- Owner slice: `downloads`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 55 (0.00%); full pixels 55 (0.00%)
- `default/phone`: viewport pixels 66 (0.02%); full pixels 66 (0.02%)

#### UI-DL-02 — `downloads.path_mappings` (page:/admin/path-mappings) — gap

- Owner slice: `downloads`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 18 (0.00%); full pixels 18 (0.00%)
- `default/phone`: viewport pixels 3 (0.00%); full pixels 3 (0.00%)

#### UI-DL-03 — `downloads.queue` (page:/downloads) — gap

- Owner slice: `downloads`; items: 4 (default/desktop=gap, default/phone=gap, issues/desktop=gap, issues/phone=gap)

- `default/desktop`: viewport pixels 34 (0.00%); full pixels 34 (0.00%)
- `default/phone`: viewport pixels 13 (0.00%); full pixels 13 (0.00%)
- state `issues/desktop` (gap): viewport pixels 35 (0.00%); full pixels 35 (0.00%)
- state `issues/phone` (gap): viewport pixels 13 (0.00%); full pixels 13 (0.00%)

#### UI-DL-04 — `downloads.release_blacklist` (page:/admin/release-blacklist) — gap

- Owner slice: `downloads`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 26 (0.00%); full pixels 26 (0.00%)
- `default/phone`: viewport pixels 4 (0.00%); full pixels 4 (0.00%)

### Slice `indexers-quality`

#### UI-IQ-01 — `indexers.admin` (page:/admin/indexers) — gap

- Owner slice: `indexers-quality`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 189016 (9.12%); full pixels 189016 (9.12%); missing lines: Success, 0% 0/4, Latency (+11 more); extra lines: No searches yet; missing controls: button | Show recent failures |
- `default/phone`: viewport pixels 1904 (0.63%); full pixels 54959 (11.25%); full size differs (elixir 375x1303 vs spa 375x1274); missing lines: Success, 0% 0/4, Latency (+11 more); extra lines: No searches yet; missing controls: button | Show recent failures |

#### UI-IQ-02 — `indexers.search` (page:/search) — gap

- Owner slice: `indexers-quality`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 707 (0.03%); full pixels 707 (0.03%); extra controls: button |  |, button |  |, textbox | on |
- `default/phone`: viewport pixels 528 (0.17%); full pixels 528 (0.17%); extra controls: button |  |, button |  |, textbox | on |

#### UI-IQ-03 — `quality.custom_formats` (page:/admin/custom-formats) — identical

- Owner slice: `indexers-quality`; items: 2 (default/desktop=identical, default/phone=identical)

- `default/desktop`: viewport pixels 0 (0.00%); full pixels 0 (0.00%)
- `default/phone`: viewport pixels 0 (0.00%); full pixels 0 (0.00%)

#### UI-IQ-04 — `quality.profiles` (page:/admin/quality) — gap

- Owner slice: `indexers-quality`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 587 (0.03%); full pixels 587 (0.03%)
- `default/phone`: viewport pixels 302 (0.10%); full pixels 302 (0.05%)

### Slice `collections-metadata`

#### UI-CM-01 — `collections.detail` (page:/collections/:id) — gap

- Owner slice: `collections-metadata`; items: 4 (default/desktop=identical, default/phone=identical, edit-modal/desktop=gap, edit-modal/phone=gap)

- `default/desktop`: viewport pixels 0 (0.00%); full pixels 0 (0.00%)
- `default/phone`: viewport pixels 0 (0.00%); full pixels 0 (0.00%)
- state `edit-modal/desktop` (gap): viewport pixels 431 (0.02%); full pixels 431 (0.02%)
- state `edit-modal/phone` (gap): viewport pixels 316 (0.10%); full pixels 316 (0.05%); extra lines: Home, Discover, Movies (+2 more); extra controls: link | Home | /, link | Discover | /discover, link | Movies | /movies (+2 more)

#### UI-CM-02 — `collections.detail_manual` (page:/collections/:id) — identical

- Owner slice: `collections-metadata`; items: 2 (default/desktop=identical, default/phone=identical)

- `default/desktop`: viewport pixels 0 (0.00%); full pixels 0 (0.00%)
- `default/phone`: viewport pixels 0 (0.00%); full pixels 0 (0.00%)

#### UI-CM-03 — `collections.list` (page:/collections) — gap

- Owner slice: `collections-metadata`; items: 6 (default/desktop=gap, default/phone=gap, new-modal/desktop=gap, preset-gallery/desktop=gap, new-modal/phone=gap, preset-gallery/phone=gap)

- `default/desktop`: viewport pixels 3045 (0.15%); full pixels 3045 (0.15%); missing lines: Manual, Favorites, 0 items; missing controls: link | Manual | /collections/fd17df63-8adf-483b-ad22-49fa972dd2af; missing headings: h3 | Favorites
- `default/phone`: viewport pixels 380 (0.12%); full pixels 106878 (24.05%); full size differs (elixir 375x1185 vs spa 375x854); missing lines: Manual, Favorites, 0 items; missing controls: link | Manual | /collections/fd17df63-8adf-483b-ad22-49fa972dd2af; missing headings: h3 | Favorites
- state `new-modal/desktop` (gap): viewport pixels 1929 (0.09%); full pixels 1929 (0.09%); missing lines: Manual, Favorites, 0 items; missing controls: link | Manual | /collections/fd17df63-8adf-483b-ad22-49fa972dd2af; missing headings: h3 | Favorites
- state `preset-gallery/desktop` (gap): viewport pixels 221 (0.01%); full pixels 221 (0.01%); missing lines: Manual, Favorites, 0 items; missing controls: link | Manual | /collections/fd17df63-8adf-483b-ad22-49fa972dd2af; missing headings: h3 | Favorites
- state `new-modal/phone` (gap): viewport pixels 2436 (0.80%); full pixels 108935 (24.51%); full size differs (elixir 375x1185 vs spa 375x854); missing lines: Manual, Favorites, 0 items; extra lines: Home, Discover, Movies (+2 more); missing controls: link | Manual | /collections/fd17df63-8adf-483b-ad22-49fa972dd2af; extra controls: link | Home | /, link | Discover | /discover, link | Movies | /movies (+2 more); missing headings: h3 | Favorites
- state `preset-gallery/phone` (gap): viewport pixels 0 (0.00%); full pixels 106499 (23.97%); full size differs (elixir 375x1185 vs spa 375x854); missing lines: Manual, Favorites, 0 items; extra lines: Home, Discover, Movies (+2 more); missing controls: link | Manual | /collections/fd17df63-8adf-483b-ad22-49fa972dd2af; extra controls: link | Home | /, link | Discover | /discover, link | Movies | /movies (+2 more); missing headings: h3 | Favorites

#### UI-CM-04 — `collections.section_detail` (page:/sections/:id) — gap

- Owner slice: `collections-metadata`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 16324 (0.79%); full pixels 67553 (2.74%); full size differs (elixir 1920x1284 vs spa 1920x1256); missing controls: button | Grid |, button | List |, button | Comfortable | (+12 more); extra controls: textbox | Grid |, textbox | List |, textbox | Comfortable | (+12 more)
- `default/phone`: viewport pixels 4441 (1.46%); full pixels 75247 (9.72%); full size differs (elixir 375x2064 vs spa 375x1956); missing controls: button | Grid |, button | List |, button | Comfortable | (+9 more); extra controls: textbox | Grid |, textbox | List |, textbox | Comfortable | (+9 more)

#### UI-CM-05 — `collections.section_new` (page:/sections/new) — identical

- Owner slice: `collections-metadata`; items: 2 (default/desktop=identical, default/phone=identical)

- `default/desktop`: viewport pixels 0 (0.00%); full pixels 0 (0.00%)
- `default/phone`: viewport pixels 0 (0.00%); full pixels 0 (0.00%)

#### UI-CM-06 — `collections.smart_space` (page:/admin/smart-space) — gap

- Owner slice: `collections-metadata`; items: 2 (default/desktop=gap, default/phone=identical)

- `default/desktop`: viewport pixels 14 (0.00%); full pixels 14 (0.00%)
- `default/phone`: viewport pixels 0 (0.00%); full pixels 0 (0.00%)

#### UI-CM-07 — `metadata.discover` (page:/discover) — gap

- Owner slice: `collections-metadata`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 14 (0.00%); full pixels 14 (0.00%)
- `default/phone`: viewport pixels 51 (0.02%); full pixels 51 (0.00%)

### Slice `accounts-settings`

#### UI-AS-01 — `accounts.admin_users` (page:/admin/users) — gap

- Owner slice: `accounts-settings`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 16387 (0.79%); full pixels 16387 (0.79%); missing lines: 0; extra lines: 1
- `default/phone`: viewport pixels 7771 (2.55%); full pixels 38035 (4.83%); missing lines: 0; extra lines: 1

#### UI-AS-02 — `accounts.api_keys` (page:/admin/api-keys) — gap

- Owner slice: `accounts-settings`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 15 (0.00%); full pixels 15 (0.00%)
- `default/phone`: viewport pixels 8 (0.00%); full pixels 8 (0.00%)

#### UI-AS-03 — `accounts.login` (—) — gap

- Owner slice: `accounts-settings`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 1736 (0.08%); full pixels 1736 (0.08%)
- `default/phone`: viewport pixels 1444 (0.47%); full pixels 1444 (0.47%)

#### UI-AS-04 — `accounts.login_totp` (—) — gap

- Owner slice: `accounts-settings`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 2528 (0.12%); full pixels 2528 (0.12%)
- `default/phone`: viewport pixels 2236 (0.73%); full pixels 2236 (0.73%)

#### UI-AS-05 — `accounts.profile` (page:/profile) — gap

- Owner slice: `accounts-settings`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 5418 (0.26%); full pixels 5418 (0.07%)
- `default/phone`: viewport pixels 0 (0.00%); full pixels 4999 (0.25%)

#### UI-AS-06 — `accounts.setup` (page:/setup) — gap

- Owner slice: `accounts-settings`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 2629 (0.13%); full pixels 2629 (0.13%)
- `default/phone`: viewport pixels 1441 (0.47%); full pixels 1441 (0.41%)

#### UI-AS-07 — `settings.admin_settings` (page:/admin/settings) — gap

- Owner slice: `accounts-settings`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 0 (0.00%); full pixels 4475 (0.05%); missing lines: /tmp/tmp.ZmP9GhGAG5/elixir.db, 40285, vaapi on /dev/dri/renderD128 · decodes mpeg2video, h264, vc1, vp8, he... (+1 more); extra lines: /tmp/tmp.ZmP9GhGAG5/rust.db, 34193, Unavailable: /dev/dri/renderD128: vainfo is not installed; /dev/dri/r... (+1 more); missing controls: textbox | 127.0.0.1 |; extra controls: textbox | localhost |
- `default/phone`: viewport pixels 0 (0.00%); full pixels 4185 (0.15%); missing lines: /tmp/tmp.ZmP9GhGAG5/elixir.db, 40285, vaapi on /dev/dri/renderD128 · decodes mpeg2video, h264, vc1, vp8, he... (+1 more); extra lines: /tmp/tmp.ZmP9GhGAG5/rust.db, 34193, Unavailable: /dev/dri/renderD128: vainfo is not installed; /dev/dri/r... (+1 more); missing controls: textbox | 127.0.0.1 |; extra controls: textbox | localhost |

#### UI-AS-08 — `settings.library_paths` (page:/admin/library-paths) — identical

- Owner slice: `accounts-settings`; items: 2 (default/desktop=identical, default/phone=identical)

- `default/desktop`: viewport pixels 0 (0.00%); full pixels 0 (0.00%)
- `default/phone`: viewport pixels 0 (0.00%); full pixels 0 (0.00%)

### Slice `system-streaming`

#### UI-SS-01 — `streaming.admin_dashboard` (page:/admin/dashboard) — gap

- Owner slice: `system-streaming`; items: 2 (default/desktop=gap, default/phone=identical)

- `default/desktop`: viewport pixels 3 (0.00%); full pixels 3 (0.00%)
- `default/phone`: viewport pixels 0 (0.00%); full pixels 0 (0.00%)

#### UI-SS-02 — `streaming.play` (page:/play/:type/:id) — identical

- Owner slice: `system-streaming`; items: 2 (default/desktop=identical, default/phone=identical)

- `default/desktop`: viewport pixels 0 (0.00%); full pixels 0 (0.00%)
- `default/phone`: viewport pixels 0 (0.00%); full pixels 0 (0.00%)

#### UI-SS-03 — `system.activity` (page:/activity) — gap

- Owner slice: `system-streaming`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 54740 (2.64%); full pixels 251498 (8.23%); full size differs (elixir 1920x1591 vs spa 1920x1478); missing lines: Download failed: The.Quiet.Harbor.S01E01.2160p.WEB-DL.DDP5.1.Atmos.DV..., Download failed: The.Quiet.Harbor.S01E01.2160p.WEB-DL.DDP5.1.Atmos.DV..., Download failed: The.Quiet.Harbor.S01E01.2160p.WEB-DL.DDP5.1.Atmos.DV... (+2 more); extra lines: Download failed: The.Quiet.Harbor.S01E01.2160p.WEB-DL.DDP5.1.Atmos.DV..., Download failed: The.Quiet.Harbor.S01E01.2160p.WEB-DL.DDP5.1.Atmos.DV..., Download failed: The.Quiet.Harbor.S01E01.2160p.WEB-DL.DDP5.1.Atmos.DV... (+2 more)
- `default/phone`: viewport pixels 4168 (1.37%); full pixels 236008 (19.67%); full size differs (elixir 390x3077 vs spa 390x2544); missing lines: Download failed: The.Quiet.Harbor.S01E01.2160p.WEB-DL.DDP5.1.Atmos.DV..., Download failed: The.Quiet.Harbor.S01E01.2160p.WEB-DL.DDP5.1.Atmos.DV..., Download failed: The.Quiet.Harbor.S01E01.2160p.WEB-DL.DDP5.1.Atmos.DV... (+2 more); extra lines: Download failed: The.Quiet.Harbor.S01E01.2160p.WEB-DL.DDP5.1.Atmos.DV..., Download failed: The.Quiet.Harbor.S01E01.2160p.WEB-DL.DDP5.1.Atmos.DV..., Download failed: The.Quiet.Harbor.S01E01.2160p.WEB-DL.DDP5.1.Atmos.DV... (+2 more)

#### UI-SS-04 — `system.changelog` (page:/changelog) — gap

- Owner slice: `system-streaming`; items: 2 (default/desktop=identical, default/phone=gap)

- `default/desktop`: viewport pixels 0 (0.00%); full pixels 0 (0.00%)
- `default/phone`: viewport pixels 1 (0.00%); full pixels 1 (0.00%)

#### UI-SS-05 — `system.jobs` (page:/admin/jobs) — gap

- Owner slice: `system-streaming`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 26017 (1.25%); full pixels 76095 (1.02%); missing lines: 2 minutes ago, 2 minutes ago, 2 minutes ago (+40 more); extra lines: in 44 seconds, Avg: 18ms, Avg: 18ms (+39 more)
- `default/phone`: viewport pixels 10702 (3.51%); full pixels 291923 (5.32%); full size differs (elixir 375x14622 vs spa 375x14606); missing lines: 2 minutes ago, 2 minutes ago, 2 minutes ago (+40 more); extra lines: in 39 seconds, Avg: 18ms, Avg: 18ms (+39 more)

#### UI-SS-06 — `system.status` (page:/admin/status) — gap

- Owner slice: `system-streaming`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 2421 (0.12%); full pixels 2421 (0.12%); missing lines: 0.0.0-dev, Elixir, 1.20.5 (+3 more); extra lines: 0.0.0-devdev, Rust, 1.97.0 (+3 more)
- `default/phone`: viewport pixels 1320 (0.43%); full pixels 1320 (0.32%); missing lines: 0.0.0-dev, Elixir, 1.20.5 (+3 more); extra lines: 0.0.0-devdev, Rust, 1.97.0 (+3 more)

### Slice `small-admin`

#### UI-SA-01 — `small.admin_requests` (page:/admin/requests) — gap

- Owner slice: `small-admin`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 3195 (0.15%); full pixels 3195 (0.15%)
- `default/phone`: viewport pixels 6693 (2.20%); full pixels 6693 (2.20%)

#### UI-SA-02 — `small.devices` (page:/devices) — gap

- Owner slice: `small-admin`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 11 (0.00%); full pixels 11 (0.00%)
- `default/phone`: viewport pixels 0 (0.00%); full pixels 11 (0.00%)

#### UI-SA-03 — `small.import_lists` (page:/admin/import-lists) — gap

- Owner slice: `small-admin`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 93 (0.00%); full pixels 93 (0.00%)
- `default/phone`: viewport pixels 93 (0.03%); full pixels 93 (0.03%)

#### UI-SA-04 — `small.media_servers` (page:/admin/media-servers) — gap

- Owner slice: `small-admin`; items: 2 (default/desktop=gap, default/phone=identical)

- `default/desktop`: viewport pixels 10 (0.00%); full pixels 10 (0.00%)
- `default/phone`: viewport pixels 0 (0.00%); full pixels 0 (0.00%)

#### UI-SA-05 — `small.remote_access` (page:/admin/remote-access) — gap

- Owner slice: `small-admin`; items: 2 (default/desktop=gap, default/phone=identical)

- `default/desktop`: viewport pixels 3 (0.00%); full pixels 3 (0.00%)
- `default/phone`: viewport pixels 0 (0.00%); full pixels 0 (0.00%)

#### UI-SA-06 — `small.requests` (page:/requests) — identical

- Owner slice: `small-admin`; items: 2 (default/desktop=identical, default/phone=identical)

- `default/desktop`: viewport pixels 0 (0.00%); full pixels 0 (0.00%)
- `default/phone`: viewport pixels 0 (0.00%); full pixels 0 (0.00%)

#### UI-SA-07 — `small.subtitle_providers` (page:/admin/subtitle-providers) — gap

- Owner slice: `small-admin`; items: 2 (default/desktop=gap, default/phone=gap)

- `default/desktop`: viewport pixels 16 (0.00%); full pixels 16 (0.00%)
- `default/phone`: viewport pixels 2 (0.00%); full pixels 2 (0.00%)

### Slice `plugins`

#### UI-PL-02 — `plugins.integrations` (page:/integrations) — identical

- Owner slice: `plugins`; items: 2 (default/desktop=identical, default/phone=identical)

- `default/desktop`: viewport pixels 0 (0.00%); full pixels 0 (0.00%)
- `default/phone`: viewport pixels 0 (0.00%); full pixels 0 (0.00%)

## Exclusions and accepted deviations

- `page:/admin/plugins` (`plugins.admin`): excluded in the catalog. Deliberate: plugins have their own sidebar entry instead of a System tab, on every admin page's navigation, and the page lists what to set up, what is installed and what can be added, where Elixir keeps the store in a modal.
- Plugin suggestions: Home shows admins a card for the Assistant, `/admin/requests` a line for Webhook Notifier, an empty `/admin/media-servers` a "Connect Plex" button, and `/integrations` a "Browse plugins" button in its header. Deliberate: Elixir points to plugins only from an empty Integrations page. Each suggestion but the last two can be dismissed for good.
- `page:/plugins/:slug` and `page:/plugins/:slug/activity` (`plugins.page`, `plugins.activity`): excluded in the catalog because the plugin guest frame requires an enabled wasm fixture not yet shared by both runtimes. Documented in `web/visual/screens/plugins.mjs`.
- Elixir's third-party ErrorTracker pages at `/admin/errors[/:id/:occurrence_id]`: not Mydia-authored layout; the SPA's own `/admin/errors` page is not a parity target.
- "Pair a player" (every page): the sidebar has a pinned primary button that opens the pairing dialog from any page, the Devices card uses a solid button instead of Elixir's pale row, and the header's "Player" button is softened so the two do not compete. Deliberate: Elixir hides pairing two levels deep under the account menu.
- Flutter `/player` app: separate existing app, intentionally not part of this SPA parity harness.
- Playback video decoder surface is masked (`streaming.play`); the surrounding player chrome is compared.
- Empty-state seed (`empty`) and the full theme/radius matrix screens are catalogued in the plan but not yet expanded in this run; only `full` and `fresh` seeds were captured here.
