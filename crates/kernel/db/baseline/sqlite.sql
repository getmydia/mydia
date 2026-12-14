CREATE TABLE "schema_migrations" ("version" INTEGER PRIMARY KEY, "inserted_at" TEXT);
CREATE TABLE "quality_profiles" ("id" TEXT PRIMARY KEY, "name" TEXT NOT NULL, "upgrades_allowed" INTEGER DEFAULT true, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL, "description" TEXT, "is_system" INTEGER DEFAULT false, "version" INTEGER DEFAULT 1, "source_url" TEXT, "last_synced_at" TEXT, "quality_standards" TEXT, "upgrade_until_score" INTEGER DEFAULT 85, "min_upgrade_margin" INTEGER DEFAULT 5, "grab_delay_hours" INTEGER DEFAULT 0 NOT NULL);
CREATE UNIQUE INDEX "quality_profiles_name_index" ON "quality_profiles" ("name");
CREATE TABLE "users" ("id" TEXT PRIMARY KEY, "username" TEXT, "email" TEXT, "password_hash" TEXT, "oidc_sub" TEXT, "oidc_issuer" TEXT, "role" TEXT DEFAULT 'user' NOT NULL, "display_name" TEXT, "avatar_url" TEXT, "last_login_at" TEXT, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL, "username_source" TEXT, "totp_secret_encrypted" TEXT, "totp_enabled_at" TEXT, "totp_last_used_at" TEXT);
CREATE UNIQUE INDEX "users_username_index" ON "users" ("username");
CREATE UNIQUE INDEX "users_email_index" ON "users" ("email");
CREATE UNIQUE INDEX "users_oidc_sub_index" ON "users" ("oidc_sub");
CREATE INDEX "users_oidc_sub_oidc_issuer_index" ON "users" ("oidc_sub", "oidc_issuer");
CREATE TABLE "config_settings" ("id" TEXT PRIMARY KEY, "key" TEXT NOT NULL, "value" TEXT, "category" TEXT NOT NULL, "description" TEXT, "updated_by_id" TEXT CONSTRAINT "config_settings_updated_by_id_fkey" REFERENCES "users"("id") ON DELETE SET NULL, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
CREATE UNIQUE INDEX "config_settings_key_index" ON "config_settings" ("key");
CREATE INDEX "config_settings_category_index" ON "config_settings" ("category");
CREATE TABLE "oban_jobs" ("id" INTEGER PRIMARY KEY AUTOINCREMENT, "state" TEXT DEFAULT 'available' NOT NULL, "queue" TEXT DEFAULT 'default' NOT NULL, "worker" TEXT NOT NULL, "args" JSON DEFAULT ('{}') NOT NULL, "meta" JSON DEFAULT ('{}') NOT NULL, "tags" JSON DEFAULT ('[]') NOT NULL, "errors" JSON DEFAULT ('[]') NOT NULL, "attempt" INTEGER DEFAULT 0 NOT NULL, "max_attempts" INTEGER DEFAULT 20 NOT NULL, "priority" INTEGER DEFAULT 0 NOT NULL, "inserted_at" TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')) NOT NULL, "scheduled_at" TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')) NOT NULL, "attempted_at" TEXT, "attempted_by" JSON DEFAULT ('[]') NOT NULL, "cancelled_at" TEXT, "completed_at" TEXT, "discarded_at" TEXT);
CREATE INDEX "oban_jobs_state_queue_priority_scheduled_at_id_index" ON "oban_jobs" ("state", "queue", "priority", "scheduled_at", "id");
CREATE TABLE "media_items" ("id" TEXT PRIMARY KEY, "type" TEXT NOT NULL, "title" TEXT NOT NULL, "original_title" TEXT, "year" INTEGER, "tmdb_id" INTEGER, "imdb_id" TEXT, "metadata" TEXT, "monitored" INTEGER DEFAULT true, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL, "quality_profile_id" TEXT CONSTRAINT "media_items_quality_profile_id_fkey" REFERENCES "quality_profiles"("id") ON DELETE SET NULL, "category" TEXT, "category_override" INTEGER DEFAULT false NOT NULL, "seasons_refreshed_at" TEXT, "tvdb_id" INTEGER, "metadata_source" TEXT, "last_upgrade_check_at" TEXT, "library_path_id" TEXT CONSTRAINT "media_items_library_path_id_fkey" REFERENCES "library_paths"("id") ON DELETE SET NULL, "monitor_new_seasons" TEXT DEFAULT 'all', "season_order" TEXT, "content_rating_age" INTEGER, "last_language_check_at" TEXT, "download_audio_language" TEXT, "metadata_source_pinned" INTEGER DEFAULT false NOT NULL, "poster_override" TEXT, "minimum_availability" TEXT);
CREATE INDEX "media_items_imdb_id_index" ON "media_items" ("imdb_id");
CREATE INDEX "media_items_title_index" ON "media_items" ("title");
CREATE INDEX "media_items_type_index" ON "media_items" ("type");
CREATE TABLE "episodes" ("id" TEXT PRIMARY KEY, "media_item_id" TEXT NOT NULL CONSTRAINT "episodes_media_item_id_fkey" REFERENCES "media_items"("id") ON DELETE CASCADE, "season_number" INTEGER NOT NULL, "episode_number" INTEGER NOT NULL, "title" TEXT, "air_date" TEXT, "metadata" TEXT, "monitored" INTEGER DEFAULT true, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL, "last_upgrade_check_at" TEXT, "absolute_number" INTEGER, "provider_episode_id" TEXT, "last_language_check_at" TEXT);
CREATE UNIQUE INDEX "episodes_media_item_id_season_number_episode_number_index" ON "episodes" ("media_item_id", "season_number", "episode_number");
CREATE INDEX "episodes_media_item_id_index" ON "episodes" ("media_item_id");
CREATE INDEX "episodes_air_date_index" ON "episodes" ("air_date");
CREATE TABLE "api_keys" ("id" TEXT PRIMARY KEY, "user_id" TEXT NOT NULL CONSTRAINT "api_keys_user_id_fkey" REFERENCES "users"("id") ON DELETE CASCADE, "name" TEXT NOT NULL, "key_hash" TEXT NOT NULL, "last_used_at" TEXT, "expires_at" TEXT, "inserted_at" TEXT NOT NULL, "key_prefix" TEXT, "permissions" TEXT, "revoked_at" TEXT);
CREATE UNIQUE INDEX "api_keys_key_hash_index" ON "api_keys" ("key_hash");
CREATE INDEX "api_keys_user_id_index" ON "api_keys" ("user_id");
CREATE INDEX "media_items_quality_profile_id_index" ON "media_items" ("quality_profile_id");
CREATE TABLE "media_requests" ("id" TEXT PRIMARY KEY, "media_type" TEXT NOT NULL, "title" TEXT NOT NULL, "original_title" TEXT, "year" INTEGER, "tmdb_id" INTEGER, "imdb_id" TEXT, "status" TEXT DEFAULT 'pending' NOT NULL, "requester_notes" TEXT, "admin_notes" TEXT, "rejection_reason" TEXT, "approved_at" TEXT, "rejected_at" TEXT, "requester_id" TEXT NOT NULL CONSTRAINT "media_requests_requester_id_fkey" REFERENCES "users"("id") ON DELETE RESTRICT, "approved_by_id" TEXT CONSTRAINT "media_requests_approved_by_id_fkey" REFERENCES "users"("id") ON DELETE SET NULL, "media_item_id" TEXT CONSTRAINT "media_requests_media_item_id_fkey" REFERENCES "media_items"("id") ON DELETE SET NULL, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL, "tvdb_id" INTEGER, "poster_path" TEXT);
CREATE INDEX "media_requests_requester_id_index" ON "media_requests" ("requester_id");
CREATE INDEX "media_requests_status_index" ON "media_requests" ("status");
CREATE INDEX "media_requests_tmdb_id_index" ON "media_requests" ("tmdb_id");
CREATE INDEX "media_requests_media_type_index" ON "media_requests" ("media_type");
CREATE INDEX "media_requests_approved_by_id_index" ON "media_requests" ("approved_by_id");
CREATE INDEX "media_requests_media_item_id_index" ON "media_requests" ("media_item_id");
CREATE INDEX "media_requests_tmdb_id_status_index" ON "media_requests" ("tmdb_id", "status");
CREATE INDEX "media_requests_imdb_id_status_index" ON "media_requests" ("imdb_id", "status");
CREATE TABLE "error_tracker_meta" ("key" TEXT PRIMARY KEY, "value" TEXT NOT NULL);
CREATE TABLE "error_tracker_errors" ("id" INTEGER PRIMARY KEY AUTOINCREMENT, "kind" TEXT NOT NULL, "reason" TEXT NOT NULL, "source_line" TEXT NOT NULL, "source_function" TEXT NOT NULL, "status" TEXT NOT NULL, "fingerprint" TEXT NOT NULL, "last_occurrence_at" TEXT NOT NULL, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL, "muted" INTEGER DEFAULT false NOT NULL);
CREATE UNIQUE INDEX "error_tracker_errors_fingerprint_index" ON "error_tracker_errors" ("fingerprint");
CREATE TABLE "error_tracker_occurrences" ("id" INTEGER PRIMARY KEY AUTOINCREMENT, "context" TEXT NOT NULL, "reason" TEXT NOT NULL, "stacktrace" TEXT NOT NULL, "error_id" INTEGER NOT NULL CONSTRAINT "error_tracker_occurrences_error_id_fkey" REFERENCES "error_tracker_errors"("id") ON DELETE CASCADE, "inserted_at" TEXT NOT NULL, "breadcrumbs" TEXT DEFAULT ('[]') NOT NULL);
CREATE INDEX "error_tracker_occurrences_error_id_index" ON "error_tracker_occurrences" ("error_id");
CREATE INDEX "error_tracker_errors_last_occurrence_at_index" ON "error_tracker_errors" ("last_occurrence_at");
CREATE TABLE "subtitles" ("id" TEXT PRIMARY KEY, "media_file_id" TEXT NOT NULL CONSTRAINT "subtitles_media_file_id_fkey" REFERENCES "media_files"("id") ON DELETE CASCADE, "language" TEXT NOT NULL, "provider" TEXT NOT NULL, "subtitle_hash" TEXT NOT NULL, "file_path" TEXT NOT NULL, "format" TEXT NOT NULL, "rating" NUMERIC, "download_count" INTEGER, "hearing_impaired" INTEGER DEFAULT false NOT NULL, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL, "origin" TEXT DEFAULT 'provider' NOT NULL, "forced" INTEGER DEFAULT false NOT NULL);
CREATE INDEX "subtitles_media_file_id_index" ON "subtitles" ("media_file_id");
CREATE INDEX "subtitles_language_index" ON "subtitles" ("language");
CREATE TABLE "media_hashes" ("media_file_id" TEXT PRIMARY KEY CONSTRAINT "media_hashes_media_file_id_fkey" REFERENCES "media_files"("id") ON DELETE CASCADE, "opensubtitles_hash" TEXT NOT NULL, "file_size" INTEGER NOT NULL, "calculated_at" TEXT NOT NULL);
CREATE INDEX "media_hashes_opensubtitles_hash_index" ON "media_hashes" ("opensubtitles_hash");
CREATE TABLE "cardigann_definitions" ("id" TEXT PRIMARY KEY, "indexer_id" TEXT NOT NULL, "name" TEXT NOT NULL, "description" TEXT, "language" TEXT, "type" TEXT NOT NULL, "encoding" TEXT, "links" TEXT NOT NULL, "capabilities" TEXT NOT NULL, "definition" TEXT NOT NULL, "schema_version" TEXT NOT NULL, "enabled" INTEGER DEFAULT false NOT NULL, "config" TEXT, "last_synced_at" TEXT, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL, "health_status" TEXT DEFAULT 'unknown', "last_health_check_at" TEXT, "last_successful_query_at" TEXT, "consecutive_failures" INTEGER DEFAULT 0, "flaresolverr_required" INTEGER DEFAULT false, "flaresolverr_enabled" INTEGER DEFAULT false, "active_link" TEXT, "link_status" TEXT, "in_library" INTEGER DEFAULT false NOT NULL);
CREATE UNIQUE INDEX "cardigann_definitions_indexer_id_index" ON "cardigann_definitions" ("indexer_id");
CREATE INDEX "cardigann_definitions_enabled_index" ON "cardigann_definitions" ("enabled");
CREATE INDEX "cardigann_definitions_type_index" ON "cardigann_definitions" ("type");
CREATE INDEX "cardigann_definitions_health_status_index" ON "cardigann_definitions" ("health_status");
CREATE INDEX "cardigann_definitions_last_health_check_at_index" ON "cardigann_definitions" ("last_health_check_at");
CREATE INDEX "quality_profiles_is_system_index" ON "quality_profiles" ("is_system");
CREATE INDEX "quality_profiles_version_index" ON "quality_profiles" ("version");
CREATE TABLE "events" ("id" TEXT PRIMARY KEY, "category" TEXT NOT NULL, "type" TEXT NOT NULL, "actor_type" TEXT, "actor_id" TEXT, "resource_type" TEXT, "resource_id" TEXT, "severity" TEXT DEFAULT 'info' NOT NULL, "metadata" TEXT, "inserted_at" TEXT NOT NULL);
CREATE INDEX "events_type_index" ON "events" ("type");
CREATE INDEX "events_category_index" ON "events" ("category");
CREATE INDEX "events_actor_type_actor_id_index" ON "events" ("actor_type", "actor_id");
CREATE INDEX "events_resource_type_resource_id_index" ON "events" ("resource_type", "resource_id");
CREATE INDEX "events_inserted_at_index" ON "events" ("inserted_at");
CREATE INDEX "events_category_type_inserted_at_index" ON "events" ("category", "type", "inserted_at");
CREATE INDEX "cardigann_definitions_flaresolverr_required_index" ON "cardigann_definitions" ("flaresolverr_required");
CREATE INDEX "cardigann_definitions_flaresolverr_enabled_index" ON "cardigann_definitions" ("flaresolverr_enabled");
CREATE TABLE "library_paths" (
  id TEXT PRIMARY KEY NOT NULL,
  path TEXT NOT NULL UNIQUE,
  type TEXT NOT NULL CHECK(type IN ('movies', 'series', 'mixed', 'music', 'books', 'adult')),
  monitored INTEGER DEFAULT 1 CHECK(monitored IN (0, 1)),
  last_scan_at TEXT,
  last_scan_status TEXT CHECK(last_scan_status IS NULL OR last_scan_status IN ('success', 'failed', 'in_progress')),
  last_scan_error TEXT,
  quality_profile_id TEXT REFERENCES quality_profiles(id) ON DELETE SET NULL,
  updated_by_id TEXT REFERENCES users(id) ON DELETE SET NULL,
  inserted_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
, "from_env" INTEGER DEFAULT false NOT NULL, "disabled" INTEGER DEFAULT false NOT NULL, "category_paths" TEXT DEFAULT ('{}'), "auto_organize" INTEGER DEFAULT false, "auto_import" INTEGER DEFAULT false, "auto_rename" INTEGER DEFAULT true, "write_nfo" INTEGER DEFAULT false NOT NULL, "tv_metadata_source" TEXT DEFAULT 'tvdb' NOT NULL, scan_interval INTEGER, "default_for_movies" INTEGER DEFAULT false NOT NULL, "default_for_series" INTEGER DEFAULT false NOT NULL, "name" TEXT);
CREATE INDEX library_paths_monitored_index ON library_paths (monitored);
CREATE INDEX library_paths_type_index ON library_paths (type);
CREATE INDEX library_paths_quality_profile_id_index ON library_paths (quality_profile_id);
CREATE TABLE "download_client_configs" (
  id BLOB PRIMARY KEY,
  name TEXT NOT NULL,
  type TEXT NOT NULL,
  enabled INTEGER DEFAULT 1,
  priority INTEGER DEFAULT 1,
  host TEXT,
  port INTEGER,
  use_ssl INTEGER DEFAULT 0,
  url_base TEXT,
  username TEXT,
  password TEXT,
  api_key TEXT,
  category TEXT,
  download_directory TEXT,
  connection_settings TEXT,
  updated_by_id BLOB REFERENCES users(id) ON DELETE SET NULL,
  inserted_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
, "remove_completed" INTEGER DEFAULT false, "categories" TEXT DEFAULT ('{}'), "priority_profile" TEXT DEFAULT ('{}'), "incomplete_grace_minutes" INTEGER DEFAULT 60, "external_torrents" TEXT DEFAULT 'auto' NOT NULL, "web_ui_url" TEXT);
CREATE UNIQUE INDEX "download_client_configs_name_index" ON "download_client_configs" ("name");
CREATE INDEX "download_client_configs_enabled_index" ON "download_client_configs" ("enabled");
CREATE INDEX "download_client_configs_priority_index" ON "download_client_configs" ("priority");
CREATE INDEX "download_client_configs_type_index" ON "download_client_configs" ("type");
CREATE TABLE "import_lists" ("id" TEXT PRIMARY KEY, "name" TEXT NOT NULL, "type" TEXT NOT NULL, "media_type" TEXT NOT NULL, "enabled" INTEGER DEFAULT true NOT NULL, "sync_interval" INTEGER DEFAULT 360 NOT NULL, "auto_add" INTEGER DEFAULT false NOT NULL, "monitored" INTEGER DEFAULT true NOT NULL, "config" TEXT DEFAULT ('{}'), "last_synced_at" TEXT, "sync_error" TEXT, "quality_profile_id" TEXT CONSTRAINT "import_lists_quality_profile_id_fkey" REFERENCES "quality_profiles"("id") ON DELETE SET NULL, "library_path_id" TEXT CONSTRAINT "import_lists_library_path_id_fkey" REFERENCES "library_paths"("id") ON DELETE SET NULL, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL, "target_collection_id" TEXT CONSTRAINT "import_lists_target_collection_id_fkey" REFERENCES "collections"("id") ON DELETE SET NULL);
CREATE INDEX "import_lists_type_index" ON "import_lists" ("type");
CREATE INDEX "import_lists_media_type_index" ON "import_lists" ("media_type");
CREATE INDEX "import_lists_enabled_index" ON "import_lists" ("enabled");
CREATE UNIQUE INDEX "import_lists_type_media_type_unique" ON "import_lists" ("type", "media_type");
CREATE TABLE "import_list_items" ("id" TEXT PRIMARY KEY, "import_list_id" TEXT NOT NULL CONSTRAINT "import_list_items_import_list_id_fkey" REFERENCES "import_lists"("id") ON DELETE CASCADE, "tmdb_id" INTEGER NOT NULL, "title" TEXT NOT NULL, "year" INTEGER, "poster_path" TEXT, "status" TEXT DEFAULT 'pending' NOT NULL, "skip_reason" TEXT, "discovered_at" TEXT NOT NULL, "media_item_id" TEXT CONSTRAINT "import_list_items_media_item_id_fkey" REFERENCES "media_items"("id") ON DELETE SET NULL, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
CREATE INDEX "import_list_items_import_list_id_index" ON "import_list_items" ("import_list_id");
CREATE INDEX "import_list_items_tmdb_id_index" ON "import_list_items" ("tmdb_id");
CREATE INDEX "import_list_items_status_index" ON "import_list_items" ("status");
CREATE INDEX "import_list_items_media_item_id_index" ON "import_list_items" ("media_item_id");
CREATE UNIQUE INDEX "import_list_items_list_tmdb_unique" ON "import_list_items" ("import_list_id", "tmdb_id");
CREATE INDEX "media_items_category_index" ON "media_items" ("category");
CREATE TABLE "user_favorites" ("id" TEXT PRIMARY KEY, "user_id" TEXT NOT NULL CONSTRAINT "user_favorites_user_id_fkey" REFERENCES "users"("id") ON DELETE CASCADE, "media_item_id" TEXT NOT NULL CONSTRAINT "user_favorites_media_item_id_fkey" REFERENCES "media_items"("id") ON DELETE CASCADE, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
CREATE UNIQUE INDEX "user_favorites_user_id_media_item_id_index" ON "user_favorites" ("user_id", "media_item_id");
CREATE INDEX "user_favorites_user_id_index" ON "user_favorites" ("user_id");
CREATE INDEX "user_favorites_media_item_id_index" ON "user_favorites" ("media_item_id");
CREATE TABLE "remote_access_config" ("id" TEXT PRIMARY KEY, "instance_id" TEXT NOT NULL, "direct_urls" TEXT, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL, "cert_fingerprint" TEXT);
CREATE UNIQUE INDEX "remote_access_config_instance_id_index" ON "remote_access_config" ("instance_id");
CREATE TABLE "remote_devices" ("id" TEXT PRIMARY KEY, "device_name" TEXT NOT NULL, "platform" TEXT NOT NULL, "token_hash" TEXT NOT NULL, "last_seen_at" TEXT, "revoked_at" TEXT, "user_id" TEXT NOT NULL CONSTRAINT "remote_devices_user_id_fkey" REFERENCES "users"("id") ON DELETE CASCADE, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL, "node_id" TEXT, "client_device_id" TEXT);
CREATE UNIQUE INDEX "remote_devices_token_hash_index" ON "remote_devices" ("token_hash");
CREATE INDEX "remote_devices_user_id_index" ON "remote_devices" ("user_id");
CREATE TABLE "pairing_claims" ("id" TEXT PRIMARY KEY, "code" TEXT NOT NULL, "user_id" TEXT NOT NULL CONSTRAINT "pairing_claims_user_id_fkey" REFERENCES "users"("id") ON DELETE CASCADE, "expires_at" TEXT NOT NULL, "used_at" TEXT, "device_id" TEXT CONSTRAINT "pairing_claims_device_id_fkey" REFERENCES "remote_devices"("id") ON DELETE SET NULL, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL, "lookup_key" TEXT);
CREATE UNIQUE INDEX "pairing_claims_code_index" ON "pairing_claims" ("code");
CREATE INDEX "pairing_claims_user_id_index" ON "pairing_claims" ("user_id");
CREATE INDEX "pairing_claims_expires_at_index" ON "pairing_claims" ("expires_at");
CREATE INDEX "pairing_claims_device_id_index" ON "pairing_claims" ("device_id");
CREATE INDEX "api_keys_key_prefix_index" ON "api_keys" ("key_prefix");
CREATE TABLE "transcode_jobs" ("id" TEXT PRIMARY KEY, "media_file_id" TEXT NOT NULL CONSTRAINT "transcode_jobs_media_file_id_fkey" REFERENCES "media_files"("id") ON DELETE CASCADE, "resolution" TEXT NOT NULL, "status" TEXT NOT NULL, "progress" NUMERIC, "output_path" TEXT, "file_size" INTEGER, "error" TEXT, "started_at" TEXT, "completed_at" TEXT, "last_accessed_at" TEXT, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL, "type" TEXT DEFAULT 'download' NOT NULL, "user_id" TEXT CONSTRAINT "transcode_jobs_user_id_fkey" REFERENCES "users"("id") ON DELETE SET NULL);
CREATE INDEX "transcode_jobs_status_index" ON "transcode_jobs" ("status");
CREATE INDEX "transcode_jobs_media_file_id_index" ON "transcode_jobs" ("media_file_id");
CREATE TABLE "collections" ("id" TEXT PRIMARY KEY, "name" TEXT NOT NULL, "description" TEXT, "type" TEXT DEFAULT 'manual' NOT NULL, "poster_path" TEXT, "sort_order" TEXT DEFAULT 'position' NOT NULL, "smart_rules" TEXT, "visibility" TEXT DEFAULT 'private' NOT NULL, "is_system" INTEGER DEFAULT false NOT NULL, "position" INTEGER DEFAULT 0 NOT NULL, "user_id" TEXT NOT NULL CONSTRAINT "collections_user_id_fkey" REFERENCES "users"("id") ON DELETE CASCADE, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL, "pinned_position" INTEGER, "sidebar_icon" TEXT, "exclusive" INTEGER DEFAULT false NOT NULL);
CREATE INDEX "collections_user_id_index" ON "collections" ("user_id");
CREATE INDEX "collections_visibility_index" ON "collections" ("visibility");
CREATE INDEX "collections_type_index" ON "collections" ("type");
CREATE INDEX "collections_is_system_index" ON "collections" ("is_system");
CREATE TABLE "collection_items" ("id" TEXT PRIMARY KEY, "collection_id" TEXT NOT NULL CONSTRAINT "collection_items_collection_id_fkey" REFERENCES "collections"("id") ON DELETE CASCADE, "media_item_id" TEXT NOT NULL CONSTRAINT "collection_items_media_item_id_fkey" REFERENCES "media_items"("id") ON DELETE CASCADE, "position" INTEGER DEFAULT 0 NOT NULL, "inserted_at" TEXT NOT NULL);
CREATE UNIQUE INDEX "collection_items_collection_id_media_item_id_index" ON "collection_items" ("collection_id", "media_item_id");
CREATE INDEX "collection_items_collection_id_index" ON "collection_items" ("collection_id");
CREATE INDEX "collection_items_media_item_id_index" ON "collection_items" ("media_item_id");
CREATE INDEX "import_lists_target_collection_id_index" ON "import_lists" ("target_collection_id");
CREATE UNIQUE INDEX "transcode_jobs_media_file_id_resolution_index" ON "transcode_jobs" ("media_file_id", "resolution") WHERE type = 'download';
CREATE INDEX "transcode_jobs_type_index" ON "transcode_jobs" ("type");
CREATE TABLE "indexer_configs" (
  id BLOB PRIMARY KEY,
  name TEXT NOT NULL,
  type TEXT NOT NULL,
  enabled INTEGER DEFAULT 1,
  priority INTEGER DEFAULT 1,
  base_url TEXT,
  api_key TEXT,
  indexer_ids TEXT,
  categories TEXT,
  rate_limit INTEGER,
  connection_settings TEXT,
  env_name TEXT,
  updated_by_id BLOB REFERENCES users(id) ON DELETE SET NULL,
  inserted_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
, "min_post_age_minutes" INTEGER);
CREATE UNIQUE INDEX "indexer_configs_name_index" ON "indexer_configs" ("name");
CREATE INDEX "indexer_configs_enabled_index" ON "indexer_configs" ("enabled");
CREATE INDEX "indexer_configs_priority_index" ON "indexer_configs" ("priority");
CREATE INDEX "indexer_configs_type_index" ON "indexer_configs" ("type");
CREATE TABLE "search_backoffs" ("id" TEXT PRIMARY KEY, "resource_type" TEXT NOT NULL, "resource_id" TEXT NOT NULL, "season_number" INTEGER, "failure_count" INTEGER DEFAULT 0 NOT NULL, "last_failure_reason" TEXT, "next_eligible_at" TEXT, "first_failed_at" TEXT, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
CREATE UNIQUE INDEX "search_backoffs_resource_unique" ON "search_backoffs" ("resource_type", "resource_id", "season_number");
CREATE INDEX "search_backoffs_resource_type_next_eligible_at_index" ON "search_backoffs" ("resource_type", "next_eligible_at");
CREATE TABLE "user_preferences" ("id" TEXT PRIMARY KEY, "user_id" TEXT NOT NULL CONSTRAINT "user_preferences_user_id_fkey" REFERENCES "users"("id") ON DELETE CASCADE, "preferences" TEXT DEFAULT ('{}'), "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
CREATE UNIQUE INDEX "user_preferences_user_id_index" ON "user_preferences" ("user_id");
CREATE TABLE "user_integrations" ("id" TEXT PRIMARY KEY, "user_id" TEXT NOT NULL CONSTRAINT "user_integrations_user_id_fkey" REFERENCES "users"("id") ON DELETE CASCADE, "provider" TEXT NOT NULL, "access_token" TEXT NOT NULL, "refresh_token" TEXT, "token_expires_at" TEXT, "external_user_id" TEXT, "external_username" TEXT, "scopes" TEXT, "enabled" INTEGER DEFAULT true NOT NULL, "last_synced_at" TEXT, "settings" TEXT DEFAULT ('{}'), "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
CREATE UNIQUE INDEX "user_integrations_user_id_provider_index" ON "user_integrations" ("user_id", "provider");
CREATE INDEX "user_integrations_provider_index" ON "user_integrations" ("provider");
CREATE INDEX "media_requests_tvdb_id_index" ON "media_requests" ("tvdb_id");
CREATE TABLE "downloads" ("id" TEXT PRIMARY KEY, "media_item_id" TEXT CONSTRAINT "downloads_new_media_item_id_fkey" REFERENCES "media_items"("id") ON DELETE CASCADE, "episode_id" TEXT CONSTRAINT "downloads_new_episode_id_fkey" REFERENCES "episodes"("id") ON DELETE SET NULL, "indexer" TEXT, "title" TEXT NOT NULL, "download_url" TEXT, "download_client" TEXT, "download_client_id" TEXT, "completed_at" TEXT, "error_message" TEXT, "metadata" TEXT, "import_retry_count" INTEGER DEFAULT 0, "import_last_error" TEXT, "import_next_retry_at" TEXT, "import_failed_at" TEXT, "library_path_id" TEXT CONSTRAINT "downloads_new_library_path_id_fkey" REFERENCES "library_paths"("id") ON DELETE SET NULL, "imported_at" TEXT, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL, "match_status" TEXT, "last_progress_at" TEXT, "last_known_bytes" INTEGER DEFAULT 0, "bytes_pulled" INTEGER, "import_failure_reason" TEXT, "import_reported_path" TEXT, "last_observed_at" TEXT, "stalled_since" TEXT, "content_checked_at" TEXT, "client_removed_at" TEXT, "removal_requested_at" TEXT, "removal_kind" TEXT, "removal_delete_files" INTEGER DEFAULT false NOT NULL, "removal_error" TEXT, "path_mapping_remote_prefix" TEXT, "path_mapping_local_prefix" TEXT, "path_mapping_searched_at" TEXT);
CREATE INDEX "downloads_media_item_id_index" ON "downloads" ("media_item_id");
CREATE INDEX "downloads_episode_id_index" ON "downloads" ("episode_id");
CREATE INDEX "downloads_inserted_at_index" ON "downloads" ("inserted_at");
CREATE INDEX "downloads_download_client_id_index" ON "downloads" ("download_client_id");
CREATE UNIQUE INDEX "downloads_download_client_download_client_id_index" ON "downloads" ("download_client", "download_client_id");
CREATE INDEX "downloads_import_next_retry_at_index" ON "downloads" ("import_next_retry_at");
CREATE INDEX "downloads_import_failed_at_index" ON "downloads" ("import_failed_at");
CREATE INDEX "downloads_library_path_id_index" ON "downloads" ("library_path_id");
CREATE INDEX "downloads_imported_at_index" ON "downloads" ("imported_at");
CREATE TABLE "playback_progress" ("id" TEXT PRIMARY KEY, "user_id" TEXT NOT NULL CONSTRAINT "playback_progress_new_user_id_fkey" REFERENCES "users"("id") ON DELETE CASCADE, "media_item_id" TEXT CONSTRAINT "playback_progress_new_media_item_id_fkey" REFERENCES "media_items"("id") ON DELETE CASCADE, "episode_id" TEXT CONSTRAINT "playback_progress_new_episode_id_fkey" REFERENCES "episodes"("id") ON DELETE SET NULL, "position_seconds" INTEGER NOT NULL, "duration_seconds" INTEGER NOT NULL, "completion_percentage" NUMERIC NOT NULL, "watched" INTEGER DEFAULT false, "last_watched_at" TEXT, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL, "last_write_origin" TEXT);
CREATE UNIQUE INDEX "playback_progress_user_id_media_item_id_index" ON "playback_progress" ("user_id", "media_item_id") WHERE media_item_id IS NOT NULL;
CREATE UNIQUE INDEX "playback_progress_user_id_episode_id_index" ON "playback_progress" ("user_id", "episode_id") WHERE episode_id IS NOT NULL;
CREATE INDEX "playback_progress_user_id_index" ON "playback_progress" ("user_id");
CREATE INDEX "playback_progress_media_item_id_index" ON "playback_progress" ("media_item_id");
CREATE INDEX "playback_progress_episode_id_index" ON "playback_progress" ("episode_id");
CREATE INDEX "playback_progress_last_watched_at_index" ON "playback_progress" ("last_watched_at");
CREATE INDEX "downloads_match_status_index" ON "downloads" ("match_status");
CREATE TABLE "release_blacklist" ("id" TEXT PRIMARY KEY, "indexer" TEXT NOT NULL, "guid" TEXT NOT NULL, "title" TEXT NOT NULL, "failure_reason" TEXT NOT NULL, "expires_at" TEXT, "inserted_at" TEXT NOT NULL, "info_hash" TEXT, "fallback_guid" TEXT);
CREATE UNIQUE INDEX "release_blacklist_indexer_guid_unique" ON "release_blacklist" ("indexer", "guid");
CREATE INDEX "release_blacklist_expires_at_index" ON "release_blacklist" ("expires_at");
CREATE TABLE "plugin_configs" ("id" TEXT PRIMARY KEY, "slug" TEXT NOT NULL, "name" TEXT NOT NULL, "version" TEXT, "enabled" INTEGER DEFAULT false, "priority" INTEGER DEFAULT 1, "settings" TEXT, "granted_capabilities" TEXT, "source_url" TEXT, "integrity_hash" TEXT, "updated_by_id" TEXT CONSTRAINT "plugin_configs_updated_by_id_fkey" REFERENCES "users"("id") ON DELETE SET NULL, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL, "wasm_module" BLOB, "manifest" TEXT, "last_scheduled_at" TEXT, "consecutive_schedule_failures" INTEGER DEFAULT 0 NOT NULL, "role_ceilings" TEXT, "plugin_source_id" TEXT CONSTRAINT "plugin_configs_plugin_source_id_fkey" REFERENCES "plugin_sources"("id") ON DELETE SET NULL);
CREATE UNIQUE INDEX "plugin_configs_slug_index" ON "plugin_configs" ("slug");
CREATE INDEX "plugin_configs_enabled_index" ON "plugin_configs" ("enabled");
CREATE TABLE "path_mapping_configs" ("id" TEXT PRIMARY KEY, "remote_prefix" TEXT NOT NULL, "local_prefix" TEXT NOT NULL, "updated_by_id" TEXT CONSTRAINT "path_mapping_configs_updated_by_id_fkey" REFERENCES "users"("id") ON DELETE SET NULL, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
CREATE UNIQUE INDEX "path_mapping_configs_remote_prefix_index" ON "path_mapping_configs" ("remote_prefix");
CREATE TABLE "plugin_logs" ("id" TEXT PRIMARY KEY, "plugin_config_id" TEXT CONSTRAINT "plugin_logs_plugin_config_id_fkey" REFERENCES "plugin_configs"("id") ON DELETE CASCADE, "slug" TEXT NOT NULL, "invocation_id" TEXT NOT NULL, "source" TEXT NOT NULL, "level" TEXT NOT NULL, "message" TEXT, "metadata" TEXT, "test_run" INTEGER DEFAULT false NOT NULL, "inserted_at" TEXT NOT NULL, "instance_id" TEXT CONSTRAINT "plugin_logs_instance_id_fkey" REFERENCES "plugin_instances"("id") ON DELETE CASCADE);
CREATE INDEX "plugin_logs_slug_inserted_at_index" ON "plugin_logs" ("slug", "inserted_at");
CREATE INDEX "plugin_logs_invocation_id_index" ON "plugin_logs" ("invocation_id");
CREATE TABLE "plugin_kv" ("id" TEXT PRIMARY KEY, "plugin_config_id" TEXT NOT NULL CONSTRAINT "plugin_kv_plugin_config_id_fkey" REFERENCES "plugin_configs"("id") ON DELETE CASCADE, "plugin_slug" TEXT NOT NULL, "key" TEXT NOT NULL, "value" TEXT, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL, "instance_id" TEXT CONSTRAINT "plugin_kv_instance_id_fkey" REFERENCES "plugin_instances"("id") ON DELETE CASCADE, "size_bytes" INTEGER DEFAULT 0 NOT NULL);
CREATE INDEX "plugin_kv_plugin_slug_index" ON "plugin_kv" ("plugin_slug");
CREATE INDEX "media_items_last_upgrade_check_at_index" ON "media_items" ("last_upgrade_check_at");
CREATE INDEX "episodes_last_upgrade_check_at_index" ON "episodes" ("last_upgrade_check_at");
CREATE TABLE "media_segments" ("id" TEXT PRIMARY KEY, "media_file_id" TEXT NOT NULL CONSTRAINT "media_segments_media_file_id_fkey" REFERENCES "media_files"("id") ON DELETE CASCADE, "type" TEXT NOT NULL, "start_ms" INTEGER NOT NULL, "end_ms" INTEGER NOT NULL, "source" TEXT NOT NULL, "confidence" NUMERIC NOT NULL, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
CREATE INDEX "media_segments_media_file_id_index" ON "media_segments" ("media_file_id");
CREATE TABLE "custom_formats" ("id" TEXT PRIMARY KEY, "slug" TEXT NOT NULL, "name" TEXT NOT NULL, "description" TEXT, "patterns" TEXT DEFAULT ('[]') NOT NULL, "overrides_builtin" INTEGER DEFAULT false NOT NULL, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
CREATE UNIQUE INDEX "custom_formats_slug_index" ON "custom_formats" ("slug");
CREATE TABLE "quality_profile_custom_formats" ("id" TEXT PRIMARY KEY, "quality_profile_id" TEXT NOT NULL CONSTRAINT "quality_profile_custom_formats_quality_profile_id_fkey" REFERENCES "quality_profiles"("id") ON DELETE CASCADE, "format_slug" TEXT NOT NULL, "score" INTEGER DEFAULT 0 NOT NULL, "reject" INTEGER DEFAULT false NOT NULL, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
CREATE UNIQUE INDEX "quality_profile_custom_formats_quality_profile_id_format_slug_index" ON "quality_profile_custom_formats" ("quality_profile_id", "format_slug");
CREATE INDEX "quality_profile_custom_formats_format_slug_index" ON "quality_profile_custom_formats" ("format_slug");
CREATE TABLE "media_server_configs" ("id" TEXT PRIMARY KEY, "name" TEXT NOT NULL, "type" TEXT NOT NULL, "enabled" INTEGER DEFAULT true, "url" TEXT, "token" TEXT, "connection_settings" TEXT, "machine_identifier" TEXT, "connections" TEXT, "server_access_token" TEXT, "last_auth_error" TEXT, "last_auth_error_at" TEXT, "updated_by_id" TEXT CONSTRAINT "media_server_configs_new_updated_by_id_fkey" REFERENCES "users"("id") ON DELETE SET NULL, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL, "connections_refreshed_at" TEXT);
CREATE UNIQUE INDEX "media_server_configs_name_index" ON "media_server_configs" ("name");
CREATE INDEX "media_server_configs_enabled_index" ON "media_server_configs" ("enabled");
CREATE INDEX "media_server_configs_type_index" ON "media_server_configs" ("type");
CREATE INDEX "media_server_configs_machine_identifier_index" ON "media_server_configs" ("machine_identifier");
CREATE TABLE "sync_runs" ("id" TEXT PRIMARY KEY, "provider" TEXT NOT NULL, "provider_instance_id" TEXT NOT NULL, "user_id" TEXT CONSTRAINT "sync_runs_user_id_fkey" REFERENCES "users"("id") ON DELETE CASCADE, "direction" TEXT, "status" TEXT NOT NULL, "skip_reason" TEXT, "started_at" TEXT, "finished_at" TEXT, "counts" TEXT, "error" TEXT, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
CREATE INDEX "sync_runs_provider_provider_instance_id_inserted_at_index" ON "sync_runs" ("provider", "provider_instance_id", "inserted_at");
CREATE INDEX "sync_runs_inserted_at_index" ON "sync_runs" ("inserted_at");
CREATE TABLE "remote_item_mappings" ("id" TEXT PRIMARY KEY, "provider" TEXT NOT NULL, "provider_instance_id" TEXT NOT NULL, "media_item_id" TEXT CONSTRAINT "remote_item_mappings_media_item_id_fkey" REFERENCES "media_items"("id") ON DELETE CASCADE, "episode_id" TEXT CONSTRAINT "remote_item_mappings_episode_id_fkey" REFERENCES "episodes"("id") ON DELETE CASCADE, "remote_id" TEXT NOT NULL, "last_seen_at" TEXT, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
CREATE INDEX "remote_item_mappings_provider_provider_instance_id_remote_id_index" ON "remote_item_mappings" ("provider", "provider_instance_id", "remote_id");
CREATE TABLE "watch_sync_states" ("id" TEXT PRIMARY KEY, "user_id" TEXT NOT NULL CONSTRAINT "watch_sync_states_user_id_fkey" REFERENCES "users"("id") ON DELETE CASCADE, "provider" TEXT NOT NULL, "provider_instance_id" TEXT NOT NULL, "media_item_id" TEXT CONSTRAINT "watch_sync_states_media_item_id_fkey" REFERENCES "media_items"("id") ON DELETE CASCADE, "episode_id" TEXT CONSTRAINT "watch_sync_states_episode_id_fkey" REFERENCES "episodes"("id") ON DELETE CASCADE, "synced_watched" INTEGER DEFAULT false NOT NULL, "synced_position_seconds" INTEGER, "synced_at" TEXT, "remote_last_watched_at" TEXT, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
CREATE UNIQUE INDEX "watch_sync_states_movie_index" ON "watch_sync_states" ("user_id", "provider", "provider_instance_id", "media_item_id");
CREATE UNIQUE INDEX "watch_sync_states_episode_index" ON "watch_sync_states" ("user_id", "provider", "provider_instance_id", "episode_id");
CREATE INDEX "media_items_library_path_id_index" ON "media_items" ("library_path_id");
CREATE UNIQUE INDEX "library_paths_single_default_for_movies" ON "library_paths" ("default_for_movies") WHERE default_for_movies = true;
CREATE UNIQUE INDEX "library_paths_single_default_for_series" ON "library_paths" ("default_for_series") WHERE default_for_series = true;
CREATE TABLE "media_server_user_links" ("id" TEXT PRIMARY KEY, "media_server_config_id" TEXT NOT NULL CONSTRAINT "media_server_user_links_media_server_config_id_fkey" REFERENCES "media_server_configs"("id") ON DELETE CASCADE, "user_id" TEXT NOT NULL CONSTRAINT "media_server_user_links_user_id_fkey" REFERENCES "users"("id") ON DELETE CASCADE, "remote_user_id" TEXT, "remote_username" TEXT, "access_token" TEXT, "enabled" INTEGER DEFAULT true NOT NULL, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
CREATE UNIQUE INDEX "media_server_user_links_media_server_config_id_user_id_index" ON "media_server_user_links" ("media_server_config_id", "user_id");
CREATE INDEX "media_server_user_links_user_id_index" ON "media_server_user_links" ("user_id");
CREATE UNIQUE INDEX "media_server_user_links_config_remote_user_index" ON "media_server_user_links" ("media_server_config_id", "remote_user_id") WHERE remote_user_id IS NOT NULL;
CREATE TABLE "subtitle_provider_configs" ("id" TEXT PRIMARY KEY, "name" TEXT NOT NULL, "type" TEXT NOT NULL, "enabled" INTEGER DEFAULT true NOT NULL, "priority" INTEGER DEFAULT 0 NOT NULL, "username" TEXT, "password" TEXT, "api_key" TEXT, "env_name" TEXT, "connection_settings" TEXT, "quota_remaining" INTEGER, "quota_total" INTEGER, "quota_reset_at" TEXT, "vip_status" INTEGER DEFAULT false NOT NULL, "updated_by_id" TEXT CONSTRAINT "subtitle_provider_configs_updated_by_id_fkey" REFERENCES "users"("id") ON DELETE SET NULL, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
CREATE UNIQUE INDEX "subtitle_provider_configs_name_index" ON "subtitle_provider_configs" ("name");
CREATE INDEX "subtitle_provider_configs_enabled_priority_index" ON "subtitle_provider_configs" ("enabled", "priority");
CREATE UNIQUE INDEX "subtitles_media_file_id_subtitle_hash_index" ON "subtitles" ("media_file_id", "subtitle_hash");
CREATE TABLE "audio_language_preferences" ("id" TEXT PRIMARY KEY, "user_id" TEXT NOT NULL CONSTRAINT "audio_language_preferences_user_id_fkey" REFERENCES "users"("id") ON DELETE CASCADE, "media_item_id" TEXT NOT NULL CONSTRAINT "audio_language_preferences_media_item_id_fkey" REFERENCES "media_items"("id") ON DELETE CASCADE, "language" TEXT NOT NULL, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
CREATE UNIQUE INDEX "audio_language_preferences_user_id_media_item_id_index" ON "audio_language_preferences" ("user_id", "media_item_id");
CREATE TABLE "import_runs" ("id" TEXT PRIMARY KEY, "library_path_id" TEXT NOT NULL CONSTRAINT "import_runs_library_path_id_fkey" REFERENCES "library_paths"("id") ON DELETE CASCADE, "user_id" TEXT CONSTRAINT "import_runs_user_id_fkey" REFERENCES "users"("id") ON DELETE SET NULL, "mode" TEXT DEFAULT 'review' NOT NULL, "status" TEXT DEFAULT 'running' NOT NULL, "phase" TEXT DEFAULT 'scanning' NOT NULL, "files_discovered" INTEGER DEFAULT 0 NOT NULL, "files_matched" INTEGER DEFAULT 0 NOT NULL, "files_linked" INTEGER DEFAULT 0 NOT NULL, "current_file" TEXT, "error" TEXT, "started_at" TEXT, "finished_at" TEXT, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
CREATE INDEX "import_runs_library_path_id_index" ON "import_runs" ("library_path_id");
CREATE UNIQUE INDEX "import_runs_one_active_per_library_path" ON "import_runs" ("library_path_id") WHERE status IN ('running', 'stopping');
CREATE UNIQUE INDEX "episodes_media_item_id_provider_episode_id_index" ON "episodes" ("media_item_id", "provider_episode_id") WHERE provider_episode_id IS NOT NULL;
CREATE TABLE "continue_watching_dismissals" ("id" TEXT PRIMARY KEY, "user_id" TEXT NOT NULL CONSTRAINT "continue_watching_dismissals_user_id_fkey" REFERENCES "users"("id") ON DELETE CASCADE, "media_item_id" TEXT NOT NULL CONSTRAINT "continue_watching_dismissals_media_item_id_fkey" REFERENCES "media_items"("id") ON DELETE CASCADE, "dismissed_at" TEXT NOT NULL, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
CREATE UNIQUE INDEX "continue_watching_dismissals_user_id_media_item_id_index" ON "continue_watching_dismissals" ("user_id", "media_item_id");
CREATE INDEX "pairing_claims_lookup_key_index" ON "pairing_claims" ("lookup_key");
CREATE INDEX "remote_devices_node_id_index" ON "remote_devices" ("node_id");
CREATE INDEX "media_items_content_rating_age_index" ON "media_items" ("content_rating_age");
CREATE TABLE "user_access_restrictions" ("id" TEXT PRIMARY KEY, "user_id" TEXT NOT NULL CONSTRAINT "user_access_restrictions_user_id_fkey" REFERENCES "users"("id") ON DELETE CASCADE, "allowed_categories" TEXT, "max_content_age" INTEGER, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
CREATE UNIQUE INDEX "user_access_restrictions_user_id_index" ON "user_access_restrictions" ("user_id");
CREATE TABLE "subtitle_track_settings" ("id" TEXT PRIMARY KEY, "media_file_id" TEXT NOT NULL CONSTRAINT "subtitle_track_settings_media_file_id_fkey" REFERENCES "media_files"("id") ON DELETE CASCADE, "track_ref" TEXT NOT NULL, "offset_ms" INTEGER DEFAULT 0 NOT NULL, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL, "resync_state" TEXT, "resync_score" NUMERIC, "resync_at" TEXT);
CREATE UNIQUE INDEX "subtitle_track_settings_media_file_id_track_ref_index" ON "subtitle_track_settings" ("media_file_id", "track_ref");
CREATE INDEX "subtitle_track_settings_media_file_id_index" ON "subtitle_track_settings" ("media_file_id");
CREATE TABLE "import_candidates" ("id" TEXT PRIMARY KEY, "library_path_id" TEXT NOT NULL CONSTRAINT "import_candidates_library_path_id_fkey" REFERENCES "library_paths"("id") ON DELETE CASCADE, "relative_path" TEXT NOT NULL, "anchor_key" TEXT NOT NULL, "size" INTEGER, "mtime" TEXT, "parsed_info" TEXT, "provider_type" TEXT, "provider_id" TEXT, "title" TEXT, "year" INTEGER, "media_type" TEXT, "confidence" NUMERIC, "attempts" INTEGER DEFAULT 0 NOT NULL, "last_error" TEXT, "next_retry_at" TEXT, "dismissed_at" TEXT, "discovered_at" TEXT NOT NULL, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL, "queued_op" TEXT, "queued_at" TEXT, "queue_error" TEXT, "returned_at" TEXT);
CREATE UNIQUE INDEX "import_candidates_library_path_id_relative_path_index" ON "import_candidates" ("library_path_id", "relative_path");
CREATE INDEX "import_candidates_library_path_id_anchor_key_index" ON "import_candidates" ("library_path_id", "anchor_key");
CREATE INDEX "import_candidates_library_path_id_dismissed_at_index" ON "import_candidates" ("library_path_id", "dismissed_at");
CREATE TABLE "media_files" ("id" TEXT CONSTRAINT "media_files_has_parent" CHECK (media_item_id IS NOT NULL OR episode_id IS NOT NULL) PRIMARY KEY, "media_item_id" TEXT CONSTRAINT "media_files_new_media_item_id_fkey" REFERENCES "media_items"("id") ON DELETE CASCADE, "episode_id" TEXT CONSTRAINT "media_files_new_episode_id_fkey" REFERENCES "episodes"("id"), "path" TEXT, "size" INTEGER, "quality_profile_id" TEXT CONSTRAINT "media_files_new_quality_profile_id_fkey" REFERENCES "quality_profiles"("id"), "resolution" TEXT, "codec" TEXT, "hdr_format" TEXT, "dolby_vision_profile" INTEGER, "dolby_vision_bl_compat_id" INTEGER, "hdr_backfilled_at" TEXT, "audio_codec" TEXT, "bitrate" INTEGER, "verified_at" TEXT, "analyzed_at" TEXT, "analysis_attempts" INTEGER DEFAULT 0 NOT NULL, "last_analysis_error" TEXT, "metadata" TEXT, "cover_blob" TEXT, "sprite_blob" TEXT, "vtt_blob" TEXT, "preview_blob" TEXT, "phash" TEXT, "generated_at" TEXT, "trashed_at" TEXT, "extra_kind" TEXT, "extra_source" TEXT, "extra_checked_at" TEXT, "segment_analysis_state" TEXT DEFAULT 'pending' NOT NULL, "segments_analyzed_at" TEXT, "segment_analysis_attempts" INTEGER DEFAULT 0 NOT NULL, "last_segment_analysis_error" TEXT, "fingerprint_blob" TEXT, "relative_path" TEXT, "library_path_id" TEXT CONSTRAINT "media_files_new_library_path_id_fkey" REFERENCES "library_paths"("id") ON DELETE CASCADE, "supersedes_media_file_id" TEXT CONSTRAINT "media_files_new_supersedes_media_file_id_fkey" REFERENCES "media_files"("id") ON DELETE SET NULL, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL, "trashed_reason" TEXT);
CREATE INDEX "media_files_media_item_id_index" ON "media_files" ("media_item_id");
CREATE INDEX "media_files_episode_id_index" ON "media_files" ("episode_id");
CREATE INDEX "media_files_library_path_id_index" ON "media_files" ("library_path_id");
CREATE INDEX "media_files_phash_index" ON "media_files" ("phash");
CREATE INDEX "media_files_unanalyzed_idx" ON "media_files" ("analysis_attempts", "inserted_at", "id") WHERE analyzed_at IS NULL;
CREATE INDEX "media_files_supersedes_media_file_id_index" ON "media_files" ("supersedes_media_file_id");
CREATE INDEX "media_files_segment_analysis_state_index" ON "media_files" ("segment_analysis_state");
CREATE INDEX "media_files_library_path_id_relative_path_index" ON "media_files" ("library_path_id", "relative_path");
CREATE INDEX "collections_user_id_pinned_position_index" ON "collections" ("user_id", "pinned_position");
CREATE INDEX "import_candidates_queued_op_index" ON "import_candidates" ("library_path_id", "queued_op") WHERE queued_op IS NOT NULL;
CREATE UNIQUE INDEX "remote_devices_user_id_client_device_id_index" ON "remote_devices" ("user_id", "client_device_id");
CREATE UNIQUE INDEX "media_files_active_library_path_relative_path_index" ON "media_files" ("library_path_id", "relative_path") WHERE trashed_at IS NULL;
CREATE TABLE "media_file_episodes" ("id" TEXT PRIMARY KEY, "media_file_id" TEXT NOT NULL CONSTRAINT "media_file_episodes_media_file_id_fkey" REFERENCES "media_files"("id") ON DELETE CASCADE, "episode_id" TEXT NOT NULL CONSTRAINT "media_file_episodes_episode_id_fkey" REFERENCES "episodes"("id") ON DELETE CASCADE, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
CREATE UNIQUE INDEX "media_file_episodes_media_file_id_episode_id_index" ON "media_file_episodes" ("media_file_id", "episode_id");
CREATE INDEX "media_file_episodes_episode_id_index" ON "media_file_episodes" ("episode_id");
CREATE UNIQUE INDEX "media_items_type_tmdb_id_index" ON "media_items" ("type", "tmdb_id") WHERE tmdb_id IS NOT NULL;
CREATE UNIQUE INDEX "media_items_type_tvdb_id_index" ON "media_items" ("type", "tvdb_id") WHERE tvdb_id IS NOT NULL;
CREATE INDEX "media_requests_type_tmdb_id_status_index" ON "media_requests" ("media_type", "tmdb_id", "status");
CREATE INDEX "media_requests_type_tvdb_id_status_index" ON "media_requests" ("media_type", "tvdb_id", "status");
CREATE TABLE media_item_revisions (
  revision INTEGER PRIMARY KEY AUTOINCREMENT,
  media_item_id TEXT NOT NULL UNIQUE,
  deleted INTEGER NOT NULL DEFAULT 0,
  changed_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f', 'now'))
);
CREATE TABLE library_revision_clock (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  last_processed_date DATE NOT NULL
);
CREATE TRIGGER mydia_library_revision_media_items_insert
AFTER INSERT ON media_items FOR EACH ROW BEGIN
  INSERT INTO media_item_revisions (media_item_id, deleted, changed_at)
VALUES (NEW.id, 0, strftime('%Y-%m-%d %H:%M:%f', 'now'))
ON CONFLICT (media_item_id) DO UPDATE SET
  revision = excluded.revision,
  deleted = excluded.deleted,
  changed_at = excluded.changed_at
WHERE media_item_revisions.revision < excluded.revision;

END;
CREATE TRIGGER mydia_library_revision_media_items_update
AFTER UPDATE ON media_items FOR EACH ROW BEGIN
  INSERT INTO media_item_revisions (media_item_id, deleted, changed_at)
VALUES (NEW.id, 0, strftime('%Y-%m-%d %H:%M:%f', 'now'))
ON CONFLICT (media_item_id) DO UPDATE SET
  revision = excluded.revision,
  deleted = excluded.deleted,
  changed_at = excluded.changed_at
WHERE media_item_revisions.revision < excluded.revision;

END;
CREATE TRIGGER mydia_library_revision_media_items_delete
AFTER DELETE ON media_items FOR EACH ROW BEGIN
  INSERT INTO media_item_revisions (media_item_id, deleted, changed_at)
VALUES (OLD.id, 1, strftime('%Y-%m-%d %H:%M:%f', 'now'))
ON CONFLICT (media_item_id) DO UPDATE SET
  revision = excluded.revision,
  deleted = excluded.deleted,
  changed_at = excluded.changed_at
WHERE media_item_revisions.revision < excluded.revision;

END;
CREATE TRIGGER mydia_library_revision_episodes_insert
AFTER INSERT ON episodes FOR EACH ROW BEGIN
  INSERT INTO media_item_revisions (media_item_id, deleted, changed_at)
SELECT m.id, 0, strftime('%Y-%m-%d %H:%M:%f', 'now')
FROM media_items AS m
WHERE m.id = NEW.media_item_id
ON CONFLICT (media_item_id) DO UPDATE SET
  revision = excluded.revision,
  deleted = excluded.deleted,
  changed_at = excluded.changed_at
WHERE media_item_revisions.revision < excluded.revision;

END;
CREATE TRIGGER mydia_library_revision_episodes_update
AFTER UPDATE OF media_item_id, season_number, episode_number, title, air_date, monitored, provider_episode_id, metadata ON episodes FOR EACH ROW WHEN (OLD.media_item_id IS NOT NEW.media_item_id OR OLD.season_number IS NOT NEW.season_number OR OLD.episode_number IS NOT NEW.episode_number OR OLD.title IS NOT NEW.title OR OLD.air_date IS NOT NEW.air_date OR OLD.monitored IS NOT NEW.monitored OR OLD.provider_episode_id IS NOT NEW.provider_episode_id OR OLD.metadata IS NOT NEW.metadata)BEGIN
  INSERT INTO media_item_revisions (media_item_id, deleted, changed_at)
SELECT m.id, 0, strftime('%Y-%m-%d %H:%M:%f', 'now')
FROM media_items AS m
WHERE m.id IN (OLD.media_item_id, NEW.media_item_id)
ON CONFLICT (media_item_id) DO UPDATE SET
  revision = excluded.revision,
  deleted = excluded.deleted,
  changed_at = excluded.changed_at
WHERE media_item_revisions.revision < excluded.revision;

END;
CREATE TRIGGER mydia_library_revision_episodes_delete
AFTER DELETE ON episodes FOR EACH ROW BEGIN
  INSERT INTO media_item_revisions (media_item_id, deleted, changed_at)
SELECT m.id, 0, strftime('%Y-%m-%d %H:%M:%f', 'now')
FROM media_items AS m
WHERE m.id = OLD.media_item_id
ON CONFLICT (media_item_id) DO UPDATE SET
  revision = excluded.revision,
  deleted = excluded.deleted,
  changed_at = excluded.changed_at
WHERE media_item_revisions.revision < excluded.revision;

END;
CREATE TRIGGER mydia_library_revision_media_files_insert
AFTER INSERT ON media_files FOR EACH ROW BEGIN
  INSERT INTO media_item_revisions (media_item_id, deleted, changed_at)
SELECT m.id, 0, strftime('%Y-%m-%d %H:%M:%f', 'now')
FROM media_items AS m
WHERE m.id IN (
    SELECT NEW.media_item_id
    UNION SELECT e.media_item_id FROM episodes e WHERE e.id IN (NEW.episode_id)
    UNION SELECT e2.media_item_id
          FROM media_file_episodes mfe JOIN episodes e2 ON e2.id = mfe.episode_id
          WHERE mfe.media_file_id = NEW.id
  )

ON CONFLICT (media_item_id) DO UPDATE SET
  revision = excluded.revision,
  deleted = excluded.deleted,
  changed_at = excluded.changed_at
WHERE media_item_revisions.revision < excluded.revision;

END;
CREATE TRIGGER mydia_library_revision_media_files_update
AFTER UPDATE OF media_item_id, episode_id, trashed_at, extra_kind ON media_files FOR EACH ROW WHEN (OLD.media_item_id IS NOT NEW.media_item_id OR OLD.episode_id IS NOT NEW.episode_id OR OLD.trashed_at IS NOT NEW.trashed_at OR OLD.extra_kind IS NOT NEW.extra_kind)BEGIN
  INSERT INTO media_item_revisions (media_item_id, deleted, changed_at)
SELECT m.id, 0, strftime('%Y-%m-%d %H:%M:%f', 'now')
FROM media_items AS m
WHERE m.id IN (
    SELECT OLD.media_item_id UNION SELECT NEW.media_item_id
    UNION SELECT e.media_item_id FROM episodes e WHERE e.id IN (OLD.episode_id, NEW.episode_id)
    UNION SELECT e2.media_item_id
          FROM media_file_episodes mfe JOIN episodes e2 ON e2.id = mfe.episode_id
          WHERE mfe.media_file_id = NEW.id
  )

ON CONFLICT (media_item_id) DO UPDATE SET
  revision = excluded.revision,
  deleted = excluded.deleted,
  changed_at = excluded.changed_at
WHERE media_item_revisions.revision < excluded.revision;

END;
CREATE TRIGGER mydia_library_revision_media_files_delete
AFTER DELETE ON media_files FOR EACH ROW BEGIN
  INSERT INTO media_item_revisions (media_item_id, deleted, changed_at)
SELECT m.id, 0, strftime('%Y-%m-%d %H:%M:%f', 'now')
FROM media_items AS m
WHERE m.id IN (
    SELECT OLD.media_item_id
    UNION SELECT e.media_item_id FROM episodes e WHERE e.id IN (OLD.episode_id)
    UNION SELECT e2.media_item_id
          FROM media_file_episodes mfe JOIN episodes e2 ON e2.id = mfe.episode_id
          WHERE mfe.media_file_id = OLD.id
  )

ON CONFLICT (media_item_id) DO UPDATE SET
  revision = excluded.revision,
  deleted = excluded.deleted,
  changed_at = excluded.changed_at
WHERE media_item_revisions.revision < excluded.revision;

END;
CREATE TRIGGER mydia_library_revision_media_file_episodes_insert
AFTER INSERT ON media_file_episodes FOR EACH ROW BEGIN
  INSERT INTO media_item_revisions (media_item_id, deleted, changed_at)
SELECT m.id, 0, strftime('%Y-%m-%d %H:%M:%f', 'now')
FROM media_items AS m
WHERE m.id IN (
    SELECT mf.media_item_id FROM media_files mf WHERE mf.id = NEW.media_file_id
    UNION SELECT mp.media_item_id
          FROM media_files mf JOIN episodes mp ON mp.id = mf.episode_id
          WHERE mf.id = NEW.media_file_id
    UNION SELECT e.media_item_id FROM episodes e WHERE e.id = NEW.episode_id
    UNION SELECT e2.media_item_id
          FROM media_file_episodes mfe JOIN episodes e2 ON e2.id = mfe.episode_id
          WHERE mfe.media_file_id = NEW.media_file_id
  )

ON CONFLICT (media_item_id) DO UPDATE SET
  revision = excluded.revision,
  deleted = excluded.deleted,
  changed_at = excluded.changed_at
WHERE media_item_revisions.revision < excluded.revision;

END;
CREATE TRIGGER mydia_library_revision_media_file_episodes_delete
AFTER DELETE ON media_file_episodes FOR EACH ROW BEGIN
  INSERT INTO media_item_revisions (media_item_id, deleted, changed_at)
SELECT m.id, 0, strftime('%Y-%m-%d %H:%M:%f', 'now')
FROM media_items AS m
WHERE m.id IN (
    SELECT mf.media_item_id FROM media_files mf WHERE mf.id = OLD.media_file_id
    UNION SELECT mp.media_item_id
          FROM media_files mf JOIN episodes mp ON mp.id = mf.episode_id
          WHERE mf.id = OLD.media_file_id
    UNION SELECT e.media_item_id FROM episodes e WHERE e.id = OLD.episode_id
    UNION SELECT e2.media_item_id
          FROM media_file_episodes mfe JOIN episodes e2 ON e2.id = mfe.episode_id
          WHERE mfe.media_file_id = OLD.media_file_id
  )

ON CONFLICT (media_item_id) DO UPDATE SET
  revision = excluded.revision,
  deleted = excluded.deleted,
  changed_at = excluded.changed_at
WHERE media_item_revisions.revision < excluded.revision;

END;
CREATE TRIGGER mydia_library_revision_downloads_insert
AFTER INSERT ON downloads FOR EACH ROW BEGIN
  INSERT INTO media_item_revisions (media_item_id, deleted, changed_at)
SELECT m.id, 0, strftime('%Y-%m-%d %H:%M:%f', 'now')
FROM media_items AS m
WHERE m.id = NEW.media_item_id OR m.id IN (SELECT e.media_item_id FROM episodes e WHERE e.id IN (NEW.episode_id))
ON CONFLICT (media_item_id) DO UPDATE SET
  revision = excluded.revision,
  deleted = excluded.deleted,
  changed_at = excluded.changed_at
WHERE media_item_revisions.revision < excluded.revision;

END;
CREATE TRIGGER mydia_library_revision_downloads_update
AFTER UPDATE OF media_item_id, episode_id, completed_at, error_message ON downloads FOR EACH ROW WHEN (OLD.media_item_id IS NOT NEW.media_item_id OR OLD.episode_id IS NOT NEW.episode_id OR OLD.completed_at IS NOT NEW.completed_at OR OLD.error_message IS NOT NEW.error_message)BEGIN
  INSERT INTO media_item_revisions (media_item_id, deleted, changed_at)
SELECT m.id, 0, strftime('%Y-%m-%d %H:%M:%f', 'now')
FROM media_items AS m
WHERE m.id IN (OLD.media_item_id, NEW.media_item_id) OR m.id IN (SELECT e.media_item_id FROM episodes e WHERE e.id IN (OLD.episode_id, NEW.episode_id))
ON CONFLICT (media_item_id) DO UPDATE SET
  revision = excluded.revision,
  deleted = excluded.deleted,
  changed_at = excluded.changed_at
WHERE media_item_revisions.revision < excluded.revision;

END;
CREATE TRIGGER mydia_library_revision_downloads_delete
AFTER DELETE ON downloads FOR EACH ROW BEGIN
  INSERT INTO media_item_revisions (media_item_id, deleted, changed_at)
SELECT m.id, 0, strftime('%Y-%m-%d %H:%M:%f', 'now')
FROM media_items AS m
WHERE m.id = OLD.media_item_id OR m.id IN (SELECT e.media_item_id FROM episodes e WHERE e.id IN (OLD.episode_id))
ON CONFLICT (media_item_id) DO UPDATE SET
  revision = excluded.revision,
  deleted = excluded.deleted,
  changed_at = excluded.changed_at
WHERE media_item_revisions.revision < excluded.revision;

END;
CREATE TRIGGER mydia_library_revision_quality_profiles_update
AFTER UPDATE OF name ON quality_profiles FOR EACH ROW WHEN (OLD.name IS NOT NEW.name)BEGIN
  INSERT INTO media_item_revisions (media_item_id, deleted, changed_at)
SELECT m.id, 0, strftime('%Y-%m-%d %H:%M:%f', 'now')
FROM media_items AS m
WHERE m.quality_profile_id = NEW.id
ON CONFLICT (media_item_id) DO UPDATE SET
  revision = excluded.revision,
  deleted = excluded.deleted,
  changed_at = excluded.changed_at
WHERE media_item_revisions.revision < excluded.revision;

END;
CREATE TRIGGER mydia_library_revision_quality_profiles_delete
BEFORE DELETE ON quality_profiles FOR EACH ROW BEGIN
  INSERT INTO media_item_revisions (media_item_id, deleted, changed_at)
SELECT m.id, 0, strftime('%Y-%m-%d %H:%M:%f', 'now')
FROM media_items AS m
WHERE m.quality_profile_id = OLD.id
ON CONFLICT (media_item_id) DO UPDATE SET
  revision = excluded.revision,
  deleted = excluded.deleted,
  changed_at = excluded.changed_at
WHERE media_item_revisions.revision < excluded.revision;

END;
CREATE INDEX "media_files_trashed_at_index" ON "media_files" ("trashed_at") WHERE NOT (trashed_at IS NULL);
CREATE TABLE "perf_rollups" ("id" TEXT PRIMARY KEY, "hour" TEXT NOT NULL, "boot_id" TEXT NOT NULL, "metric" TEXT NOT NULL, "tags" TEXT NOT NULL, "count" INTEGER NOT NULL, "sum_us" INTEGER NOT NULL, "buckets" TEXT NOT NULL, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
CREATE UNIQUE INDEX "perf_rollups_hour_boot_id_metric_tags_index" ON "perf_rollups" ("hour", "boot_id", "metric", "tags");
CREATE INDEX "media_items_last_language_check_at_index" ON "media_items" ("last_language_check_at");
CREATE INDEX "episodes_last_language_check_at_index" ON "episodes" ("last_language_check_at");
CREATE TABLE "subtitle_language_preferences" ("id" TEXT PRIMARY KEY, "user_id" TEXT NOT NULL CONSTRAINT "subtitle_language_preferences_user_id_fkey" REFERENCES "users"("id") ON DELETE CASCADE, "media_item_id" TEXT NOT NULL CONSTRAINT "subtitle_language_preferences_media_item_id_fkey" REFERENCES "media_items"("id") ON DELETE CASCADE, "mode" TEXT NOT NULL, "language" TEXT, "forced" INTEGER DEFAULT false NOT NULL, "hearing_impaired" INTEGER DEFAULT false NOT NULL, "track_title" TEXT, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
CREATE UNIQUE INDEX "subtitle_language_preferences_user_id_media_item_id_index" ON "subtitle_language_preferences" ("user_id", "media_item_id");
CREATE INDEX "release_blacklist_info_hash_index" ON "release_blacklist" ("info_hash");
CREATE TABLE "user_recovery_codes" ("id" TEXT PRIMARY KEY, "user_id" TEXT NOT NULL CONSTRAINT "user_recovery_codes_user_id_fkey" REFERENCES "users"("id") ON DELETE CASCADE, "code_hash" TEXT NOT NULL, "used_at" TEXT, "inserted_at" TEXT NOT NULL);
CREATE INDEX "user_recovery_codes_user_id_index" ON "user_recovery_codes" ("user_id");
CREATE TABLE "user_passkeys" ("id" TEXT PRIMARY KEY, "user_id" TEXT NOT NULL CONSTRAINT "user_passkeys_user_id_fkey" REFERENCES "users"("id") ON DELETE CASCADE, "credential_id" TEXT NOT NULL, "public_key" BLOB NOT NULL, "rp_id" TEXT NOT NULL, "sign_count" INTEGER DEFAULT 0 NOT NULL, "aaguid" TEXT, "transports" TEXT DEFAULT '[]' NOT NULL, "name" TEXT NOT NULL, "last_used_at" TEXT, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
CREATE UNIQUE INDEX "user_passkeys_credential_id_index" ON "user_passkeys" ("credential_id");
CREATE INDEX "user_passkeys_user_id_index" ON "user_passkeys" ("user_id");
CREATE TABLE "plugin_instances" ("id" TEXT PRIMARY KEY, "plugin_config_id" TEXT CONSTRAINT "plugin_instances_plugin_config_id_fkey" REFERENCES "plugin_configs"("id") ON DELETE CASCADE, "plugin_slug" TEXT NOT NULL, "name" TEXT NOT NULL, "enabled" INTEGER DEFAULT true NOT NULL, "settings" TEXT, "approved_endpoints" TEXT, "remote_accounts" TEXT, "last_scheduled_at" TEXT, "schedule_failures" INTEGER DEFAULT 0 NOT NULL, "runtime_key" TEXT, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
CREATE INDEX "plugin_instances_plugin_slug_index" ON "plugin_instances" ("plugin_slug");
CREATE INDEX "plugin_instances_plugin_config_id_index" ON "plugin_instances" ("plugin_config_id");
CREATE UNIQUE INDEX "plugin_instances_plugin_slug_runtime_key_index" ON "plugin_instances" ("plugin_slug", "runtime_key");
CREATE TABLE "plugin_account_links" ("id" TEXT PRIMARY KEY, "instance_id" TEXT NOT NULL CONSTRAINT "plugin_account_links_instance_id_fkey" REFERENCES "plugin_instances"("id") ON DELETE CASCADE, "plugin_slug" TEXT NOT NULL, "user_id" TEXT CONSTRAINT "plugin_account_links_user_id_fkey" REFERENCES "users"("id") ON DELETE CASCADE, "role" TEXT DEFAULT 'user' NOT NULL, "source" TEXT DEFAULT 'user_flow' NOT NULL, "status" TEXT DEFAULT 'active' NOT NULL, "access_token" TEXT, "external_user_id" TEXT, "external_username" TEXT, "last_error" TEXT, "meta" TEXT, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
CREATE UNIQUE INDEX "plugin_account_links_instance_user_index" ON "plugin_account_links" ("instance_id", "user_id") WHERE user_id IS NOT NULL;
CREATE UNIQUE INDEX "plugin_account_links_instance_external_index" ON "plugin_account_links" ("instance_id", "external_user_id") WHERE role = 'user' AND external_user_id IS NOT NULL;
CREATE UNIQUE INDEX "plugin_account_links_instance_credential_index" ON "plugin_account_links" ("instance_id", "role") WHERE role IN ('owner', 'endpoint');
CREATE INDEX "plugin_account_links_plugin_slug_index" ON "plugin_account_links" ("plugin_slug");
CREATE INDEX "plugin_account_links_user_id_index" ON "plugin_account_links" ("user_id");
CREATE UNIQUE INDEX "plugin_kv_instance_id_key_index" ON "plugin_kv" ("instance_id", "key");
CREATE INDEX "plugin_logs_instance_id_inserted_at_index" ON "plugin_logs" ("instance_id", "inserted_at");
CREATE INDEX "plugin_kv_instance_size_index" ON "plugin_kv" ("instance_id", "size_bytes");
CREATE TABLE "plugin_write_grants" ("id" TEXT PRIMARY KEY, "plugin_slug" TEXT NOT NULL, "user_id" TEXT NOT NULL CONSTRAINT "plugin_write_grants_user_id_fkey" REFERENCES "users"("id") ON DELETE CASCADE, "surface" TEXT NOT NULL, "scope" TEXT NOT NULL, "session_id" TEXT DEFAULT '' NOT NULL, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
CREATE UNIQUE INDEX "plugin_write_grants_plugin_slug_user_id_surface_scope_session_id_index" ON "plugin_write_grants" ("plugin_slug", "user_id", "surface", "scope", "session_id");
CREATE INDEX "plugin_write_grants_user_id_index" ON "plugin_write_grants" ("user_id");
CREATE TABLE "plugin_pending_writes" ("id" TEXT PRIMARY KEY, "plugin_slug" TEXT NOT NULL, "user_id" TEXT NOT NULL CONSTRAINT "plugin_pending_writes_user_id_fkey" REFERENCES "users"("id") ON DELETE CASCADE, "session_id" TEXT NOT NULL, "op" TEXT NOT NULL, "surface" TEXT NOT NULL, "args" TEXT NOT NULL, "description" TEXT NOT NULL, "expires_at" TEXT NOT NULL, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
CREATE INDEX "plugin_pending_writes_plugin_slug_user_id_session_id_index" ON "plugin_pending_writes" ("plugin_slug", "user_id", "session_id");
CREATE TABLE "plugin_write_journal" ("id" TEXT PRIMARY KEY, "plugin_slug" TEXT NOT NULL, "user_id" TEXT NOT NULL CONSTRAINT "plugin_write_journal_user_id_fkey" REFERENCES "users"("id") ON DELETE CASCADE, "op" TEXT NOT NULL, "surface" TEXT NOT NULL, "args" TEXT NOT NULL, "result" TEXT NOT NULL, "inverse" TEXT, "description" TEXT NOT NULL, "batch_id" TEXT NOT NULL, "status" TEXT NOT NULL, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
CREATE INDEX "plugin_write_journal_plugin_slug_user_id_inserted_at_index" ON "plugin_write_journal" ("plugin_slug", "user_id", "inserted_at");
CREATE INDEX "plugin_write_journal_batch_id_index" ON "plugin_write_journal" ("batch_id");
CREATE TABLE "plugin_shelves" ("id" TEXT PRIMARY KEY, "plugin_slug" TEXT NOT NULL, "shelf_key" TEXT NOT NULL, "user_id" TEXT NOT NULL CONSTRAINT "plugin_shelves_user_id_fkey" REFERENCES "users"("id") ON DELETE CASCADE, "status" TEXT DEFAULT 'idle' NOT NULL, "filled_at" TEXT, "stale_at" TEXT, "failure_count" INTEGER DEFAULT 0 NOT NULL, "last_error" TEXT, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
CREATE UNIQUE INDEX "plugin_shelves_plugin_slug_shelf_key_user_id_index" ON "plugin_shelves" ("plugin_slug", "shelf_key", "user_id");
CREATE INDEX "plugin_shelves_user_id_index" ON "plugin_shelves" ("user_id");
CREATE TABLE "plugin_shelf_items" ("id" TEXT PRIMARY KEY, "shelf_id" TEXT NOT NULL CONSTRAINT "plugin_shelf_items_shelf_id_fkey" REFERENCES "plugin_shelves"("id") ON DELETE CASCADE, "position" INTEGER NOT NULL, "media_type" TEXT NOT NULL, "provider" TEXT NOT NULL, "provider_id" INTEGER NOT NULL, "reason" TEXT, "title" TEXT NOT NULL, "year" INTEGER, "poster_path" TEXT, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
CREATE INDEX "plugin_shelf_items_shelf_id_position_index" ON "plugin_shelf_items" ("shelf_id", "position");
CREATE TABLE "plugin_shelf_dismissals" ("id" TEXT PRIMARY KEY, "plugin_slug" TEXT NOT NULL, "shelf_key" TEXT NOT NULL, "user_id" TEXT NOT NULL CONSTRAINT "plugin_shelf_dismissals_user_id_fkey" REFERENCES "users"("id") ON DELETE CASCADE, "media_type" TEXT NOT NULL, "provider" TEXT NOT NULL, "provider_id" INTEGER NOT NULL, "inserted_at" TEXT NOT NULL, "rating" TEXT DEFAULT 'down' NOT NULL, "via" TEXT, "title" TEXT, "year" INTEGER);
CREATE UNIQUE INDEX "plugin_shelf_dismissals_unique" ON "plugin_shelf_dismissals" ("plugin_slug", "shelf_key", "user_id", "media_type", "provider", "provider_id");
CREATE TABLE "plugin_sources" ("id" TEXT PRIMARY KEY, "url" TEXT NOT NULL, "name" TEXT, "public_key" TEXT NOT NULL, "key_id" TEXT NOT NULL, "declared" INTEGER DEFAULT false NOT NULL, "enabled" INTEGER DEFAULT true NOT NULL, "last_error" TEXT, "last_fetched_at" TEXT, "plugin_count" INTEGER, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
CREATE UNIQUE INDEX "plugin_sources_url_index" ON "plugin_sources" ("url");
CREATE INDEX "plugin_configs_plugin_source_id_index" ON "plugin_configs" ("plugin_source_id");
CREATE TABLE "storage_backends" ("id" TEXT PRIMARY KEY, "name" TEXT NOT NULL, "endpoint" TEXT, "region" TEXT DEFAULT 'us-east-1' NOT NULL, "bucket" TEXT NOT NULL, "access_key_id" TEXT NOT NULL, "secret_access_key" TEXT NOT NULL, "path_style" INTEGER DEFAULT true NOT NULL, "updated_by_id" TEXT CONSTRAINT "storage_backends_updated_by_id_fkey" REFERENCES "users"("id") ON DELETE SET NULL, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
CREATE UNIQUE INDEX "storage_backends_name_index" ON "storage_backends" ("name");
CREATE UNIQUE INDEX "remote_item_mappings_movie_copy_index" ON "remote_item_mappings" ("provider", "provider_instance_id", "media_item_id", "remote_id");
CREATE UNIQUE INDEX "remote_item_mappings_episode_copy_index" ON "remote_item_mappings" ("provider", "provider_instance_id", "episode_id", "remote_id");
CREATE TABLE "cardigann_search_sessions" ("id" TEXT PRIMARY KEY, "cardigann_definition_id" TEXT NOT NULL CONSTRAINT "cardigann_search_sessions_cardigann_definition_id_fkey" REFERENCES "cardigann_definitions"("id") ON DELETE CASCADE, "cookies" TEXT NOT NULL, "expires_at" TEXT, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
CREATE UNIQUE INDEX "cardigann_search_sessions_cardigann_definition_id_index" ON "cardigann_search_sessions" ("cardigann_definition_id");
CREATE TABLE "indexer_search_events" ("id" TEXT PRIMARY KEY, "indexer_id" TEXT NOT NULL, "indexer_name" TEXT NOT NULL, "indexer_type" TEXT NOT NULL, "engine" TEXT, "kind" TEXT NOT NULL, "outcome" TEXT NOT NULL, "error_message" TEXT, "duration_ms" INTEGER NOT NULL, "network_ms" INTEGER, "result_count" INTEGER DEFAULT 0 NOT NULL, "inserted_at" TEXT NOT NULL, "http_requests" INTEGER);
CREATE INDEX "indexer_search_events_indexer_id_inserted_at_index" ON "indexer_search_events" ("indexer_id", "inserted_at");
CREATE INDEX "indexer_search_events_inserted_at_index" ON "indexer_search_events" ("inserted_at");
CREATE INDEX "release_blacklist_indexer_fallback_guid_index" ON "release_blacklist" ("indexer", "fallback_guid");
CREATE TABLE "tracker_rule_configs" ("id" TEXT PRIMARY KEY, "tracker" TEXT NOT NULL, "tracker_key" TEXT NOT NULL, "seed_ratio" NUMERIC, "seed_time" INTEGER, "private" INTEGER, "updated_by_id" TEXT CONSTRAINT "tracker_rule_configs_updated_by_id_fkey" REFERENCES "users"("id") ON DELETE SET NULL, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL, "grab_limit" INTEGER, "query_limit" INTEGER);
CREATE UNIQUE INDEX "tracker_rule_configs_tracker_key_index" ON "tracker_rule_configs" ("tracker_key");
CREATE TABLE "tracker_sightings" ("id" TEXT PRIMARY KEY, "tracker" TEXT NOT NULL, "tracker_key" TEXT NOT NULL, "private" INTEGER, "minimum_ratio" NUMERIC, "minimum_seed_time" INTEGER, "last_seen_at" TEXT NOT NULL);
CREATE UNIQUE INDEX "tracker_sightings_tracker_key_index" ON "tracker_sightings" ("tracker_key");
CREATE TABLE "discover_ignored_titles" ("id" TEXT PRIMARY KEY, "user_id" TEXT NOT NULL CONSTRAINT "discover_ignored_titles_user_id_fkey" REFERENCES "users"("id") ON DELETE CASCADE, "media_type" TEXT NOT NULL, "provider" TEXT NOT NULL, "provider_id" INTEGER NOT NULL, "inserted_at" TEXT NOT NULL);
CREATE UNIQUE INDEX "discover_ignored_titles_user_id_media_type_provider_provider_id_index" ON "discover_ignored_titles" ("user_id", "media_type", "provider", "provider_id");
CREATE UNIQUE INDEX "media_segments_media_file_id_type_index" ON "media_segments" ("media_file_id", "type") WHERE type IN ('intro', 'credits');
CREATE TABLE "smart_space_overrides" ("id" TEXT PRIMARY KEY, "media_item_id" TEXT NOT NULL CONSTRAINT "smart_space_overrides_media_item_id_fkey" REFERENCES "media_items"("id") ON DELETE CASCADE, "mode" TEXT NOT NULL, "unit" TEXT, "grace_days" INTEGER, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
CREATE UNIQUE INDEX "smart_space_overrides_media_item_id_index" ON "smart_space_overrides" ("media_item_id");
CREATE TABLE "smart_space_keeps" ("id" TEXT PRIMARY KEY, "media_item_id" TEXT NOT NULL CONSTRAINT "smart_space_keeps_media_item_id_fkey" REFERENCES "media_items"("id") ON DELETE CASCADE, "season_number" INTEGER, "episode_id" TEXT CONSTRAINT "smart_space_keeps_episode_id_fkey" REFERENCES "episodes"("id") ON DELETE CASCADE, "created_by_id" TEXT CONSTRAINT "smart_space_keeps_created_by_id_fkey" REFERENCES "users"("id") ON DELETE SET NULL, "inserted_at" TEXT NOT NULL, CONSTRAINT "smart_space_keeps_one_level" CHECK (season_number IS NULL OR episode_id IS NULL));
CREATE INDEX "smart_space_keeps_media_item_id_index" ON "smart_space_keeps" ("media_item_id");
CREATE UNIQUE INDEX "smart_space_keeps_show_index" ON "smart_space_keeps" ("media_item_id") WHERE season_number IS NULL AND episode_id IS NULL;
CREATE UNIQUE INDEX "smart_space_keeps_season_index" ON "smart_space_keeps" ("media_item_id", "season_number") WHERE season_number IS NOT NULL;
CREATE UNIQUE INDEX "smart_space_keeps_episode_index" ON "smart_space_keeps" ("episode_id") WHERE episode_id IS NOT NULL;
CREATE TABLE "custom_themes" ("id" TEXT PRIMARY KEY, "slug" TEXT NOT NULL, "label" TEXT NOT NULL, "scheme" TEXT NOT NULL, "variables" TEXT NOT NULL, "base" TEXT NOT NULL, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
CREATE UNIQUE INDEX "custom_themes_slug_index" ON "custom_themes" ("slug");
CREATE TABLE "calendar_feed_tokens" ("id" TEXT PRIMARY KEY, "user_id" TEXT NOT NULL CONSTRAINT "calendar_feed_tokens_user_id_fkey" REFERENCES "users"("id") ON DELETE CASCADE, "token_hash" TEXT NOT NULL, "last_used_at" TEXT, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
CREATE UNIQUE INDEX "calendar_feed_tokens_user_id_index" ON "calendar_feed_tokens" ("user_id");
CREATE UNIQUE INDEX "calendar_feed_tokens_token_hash_index" ON "calendar_feed_tokens" ("token_hash");
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251103225445, '2026-12-14T23:34:50');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251103225446, '2026-12-14T23:34:50');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251103225447, '2026-12-14T23:34:50');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251104022339, '2026-12-14T23:34:50');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251104023000, '2026-12-14T23:34:50');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251104023001, '2026-12-14T23:34:50');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251104023003, '2026-12-14T23:34:50');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251104023004, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251104023006, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251104211435, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251105033610, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251105212851, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251106183710, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251106191246, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251108213827, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251108213906, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251108220600, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251109154026, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251112034834, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251114212620, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251115185757, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251115195206, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251116022802, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251116051018, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251116051145, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251116052601, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251116152505, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251118193530, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251120222936, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251124004619, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251124184927, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251124185243, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251125032719, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251125194517, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251128014213, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251128025915, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251128234700, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251128234701, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251129040242, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251129040723, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251129041017, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251129041018, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251129052609, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251129200111, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251129200227, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251206040615, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251206224051, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251207000000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251208025951, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251208030219, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251209183656, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251209185148, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251210013242, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251210013336, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251210154247, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251213051135, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251225044807, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251225060000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251225132113, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251226020220, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251226051714, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251226052500, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251226204340, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251228214554, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251228233655, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251228233656, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20251229080825, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260110133111, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260111001128, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260113121442, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260119193326, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260119194743, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260119223125, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260120150000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260120200000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260222000000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260223000000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260223100000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260224023323, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260225023400, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260322000000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260326000000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260326025526, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260329231421, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260514073704, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260514113509, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260514131906, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260515135634, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260516152731, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260604120000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260604120100, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260608020000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260608030000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260608120000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260608120100, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260609000001, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260609000002, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260609000003, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260609000004, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260616040800, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260616120000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260628000000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260730000000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260730153426, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260730160558, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260730170000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260731000000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260731120000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260731130000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260731130100, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260804120000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260804182323, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260809202500, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260811100000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260811105000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260811110000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260811120000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260811120100, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260811130000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260811130001, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260811172639, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260811172941, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260811173217, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260811180000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260811190000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260812000000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260812120000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260812150000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260812170000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260812180000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260812190000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260813120000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260813130000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260813140000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260813160000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260813215500, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260815094137, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260815094512, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260815143726, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260815221245, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260815234517, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260817143012, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260817143147, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260817143311, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260817143452, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260817143638, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260817161500, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260817163000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260819142737, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260819154217, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260819171204, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260819171533, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260819183042, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260820143712, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260822151843, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260823032730, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260824141207, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260824142931, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260825001815, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260826201450, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260827151000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260828174312, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260830143721, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260901120000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260901145004, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260901173000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260901234336, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260902104517, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260902200319, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260902200320, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260905143000, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260905143001, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260905143012, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260905173317, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260906003007, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260910183841, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260911131949, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260912203657, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260912205942, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260912232615, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260914202511, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260915010335, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260915013905, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260915030611, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260915040110, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260915145012, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260920043400, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260920043401, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260922084004, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260924161507, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260924231512, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260929141207, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260929141855, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260929142233, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260929142410, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20260930001305, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20261002031600, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20261003004354, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20261003183450, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20261004013855, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20261007193125, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20261007211437, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20261011110156, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20261011182448, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20261011231535, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20261012195307, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20261013015421, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20261013230540, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20261015143712, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20261016200422, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20261017144407, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20261018173349, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20261023004320, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20261024164324, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20261025170251, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20261028014807, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20261029050412, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20261030221440, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20261030232004, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20261101010332, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20261111231518, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20261117153412, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20261120012842, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20261121202526, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20261123155008, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20261127191049, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20261128174841, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20261204202431, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20261210172735, '2026-12-14T23:34:51');
INSERT INTO schema_migrations (version, inserted_at) VALUES (20261213123300, '2026-12-14T23:34:51');
