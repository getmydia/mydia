# requests

Feature slice `requests` (package `mydia-requests`), mounted at `/api/v1/requests`. Slice rules: root `AGENTS.md` and spec §3.2.

## What it owns

- Elixir contexts (`[contexts]` in `parity/slices.toml`): `media_requests`. Individual modules, jobs, routes and config keys mapped to this slice are listed in `PARITY.toml`.
- Tables (`table:` entries in `PARITY.toml`), one entity each in `src/entities/`: `media_requests`.

## Public API

- `RequestsFeature`: implements `mydia_http::Feature`, mounts REST routes at `/api/v1/requests`, exposes OpenAPI (`operation_id = "requests_*"`), and registers `Arc<RequestsService>`, the `Arc<dyn RequestFulfillmentHook>` provider (`fulfillment::LibraryRequestFulfillment`) and the `Arc<dyn mydia_library::hooks::RequestAutoApprover>` provider (`LibraryRequestAutoApprover`, `src/auto_approve.rs`) in `Services`.
- `RequestsService`: request submission (guest accounts only, `Authorization.can_submit_request?/1`), deduplication (TMDB/TVDB ids only, pending requests only for request duplicates), listing (admin and user-scoped with restriction masking), approval (via the registered `RequestFulfillmentHook`, re-approval and re-linking of existing items without a pending-status guard), rejection (including rejecting an approved request to revoke the approval), cancellation (pending only), auto-approval, per-user statistics, poster backfill (`update_poster_path`), and `ActivityRecord` publishing.
- `LibraryRequestFulfillment` (`src/fulfillment.rs`): `MediaRequests.approve_request/4` + `Media.create_media_item/3`. Resolves the request's provider ref (TMDB wins, else TVDB) through the metadata slice's `MetadataLookup` hook and the library's derived TV metadata source (`LibraryPathDirectory`), adds or links the item with `Library::add_media` (quality profile, library path, monitored flag, actor user; `season_monitoring` and `search_on_add` resolved through `Library::resolve_add_defaults` for the approving admin, so a new movie queues `MovieSearch` and a new show's `EpisodeFetch` carries both), stores the content rating, queues `Mydia.Jobs.EpisodeFetch` for a new TV show when `Jobs` is wired (inline metadata/episode upsert when the queue is absent or the insert fails), and lets failures surface as `RequestsError::Fulfillment` (503, request untouched). It uses the hook's cached `fetch_by_ref` (not a direct uncached fetch), keeps TMDB metadata/poster for a TMDB TV show with no TVDB cross-reference (no TVDB title search), and skips the movie franchise-library pick when no library is chosen.
- `LibraryRequestAutoApprover` (`src/auto_approve.rs`): `library`'s `RequestAutoApprover` hook (`Media.Items.create_media_item/3` calling `MediaRequests.auto_approve_matching_requests/2`), approving matching pending requests for a newly added item and linking them to it.
- `entities` is public for this crate's tests; other slices must not use it (spec §3.2 rule 2).

The SPA's request submission button is on the Discover page (`web/src/features/metadata/DiscoverPage.tsx` via `DiscoverParts.tsx`): a guest's Request action posts to `POST /api/v1/requests` and shows Requested from `/api/v1/requests/me` (`DiscoverPage.test.tsx discover_guest_requests_*`).

## Endpoints

- `GET /api/v1/requests` (`requests_list_all`, `AdminUser`): list all requests, optionally filtered by `status`, `media_type`, and `requester_id`; starts a background poster backfill (the response does not wait for it).
- `POST /api/v1/requests` (`requests_create_request`, `CurrentUser`): submit a new media request (guest accounts only; 403 for every other role).
- `GET /api/v1/requests/me` (`requests_list_mine`, `CurrentUser`): list the caller's requests, optionally filtered by `status` and `media_type`; starts a background poster backfill (the response does not wait for it).
- `GET /api/v1/requests/stats` (`requests_get_stats`, `AdminUser`): aggregate and per-user request statistics, optionally filtered by `user_id`.
- `GET /api/v1/requests/{id}` (`requests_get_request`, `CurrentUser`): fetch a single request (owner or admin).
- `DELETE /api/v1/requests/{id}` (`requests_cancel_request`, `CurrentUser`): cancel a pending request (owner or admin).
- `POST /api/v1/requests/{id}/approve` (`requests_approve_request`, `AdminUser`): approve a request (pending, approved or rejected), resolving/linking or creating its library item through `LibraryRequestFulfillment`.
- `POST /api/v1/requests/{id}/reject` (`requests_reject_request`, `AdminUser`): reject a request (pending or approved, revoking a mistaken approval).

## Entities

- Generated with `sea-orm-cli generate entity --entity-format dense` from the baseline schema, then column types replaced by the `mydia_db::types` codecs (UUIDs, timestamps, JSON maps, dates, floats, string arrays) and relations to other slices' tables removed. Keep new columns in the same style.
- `unique` / `unique_key` attributes appear only where the column set is exactly a plain (not partial, not expression) unique index on both backends; `tests/entities.rs` checks this with `assert_unique_keys_are_indexes`. The generated `find_by_*`/`delete_by_*` helpers are only safe on such keys.

## Tests and ledger

- `tests/entities.rs`: one row per owned table round-trips through its entity on SQLite and Postgres (`cargo nextest run -p mydia-requests`; Postgres when `MYDIA_TEST_POSTGRES_URL` is set). `tests/auto_approve.rs`: the `RequestAutoApprover` hook auto-approving matching pending requests after `Library::add_media` creates an item (and leaving them alone without the hook).
- `tests/api.rs`: REST endpoint, auth/CSRF, guest-only submission, fulfillment hook (create/link/options/activity/inline TV episodes/metadata failure), auto-approval, approval/rejection/re-linking transitions, poster backfill, duplicate checks (no IMDb fallback, pending-only request duplicates), stats, and OpenAPI integration tests on SQLite and Postgres.
- `PARITY.toml`: parity ledger for every Elixir surface this slice owns. Check with `cargo run -p mydia-parity -- check`.
