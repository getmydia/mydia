-- step 20251103225445 create_quality_profiles sql
CREATE TABLE IF NOT EXISTS "quality_profiles" ("id" uuid, "name" varchar(255) NOT NULL, "upgrades_allowed" boolean DEFAULT true, "upgrade_until_quality" varchar(255), "qualities" text NOT NULL, "rules" text, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX IF NOT EXISTS "quality_profiles_name_index" ON "quality_profiles" ("name");
-- step 20251103225446 create_users sql
CREATE TABLE IF NOT EXISTS "users" ("id" uuid, "username" varchar(255), "email" varchar(255), "password_hash" varchar(255), "oidc_sub" varchar(255), "oidc_issuer" varchar(255), "role" varchar(255) DEFAULT 'user' NOT NULL, "display_name" varchar(255), "avatar_url" varchar(255), "last_login_at" timestamp(0), "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX IF NOT EXISTS "users_username_index" ON "users" ("username");
CREATE UNIQUE INDEX IF NOT EXISTS "users_email_index" ON "users" ("email");
CREATE UNIQUE INDEX IF NOT EXISTS "users_oidc_sub_index" ON "users" ("oidc_sub");
CREATE INDEX IF NOT EXISTS "users_oidc_sub_oidc_issuer_index" ON "users" ("oidc_sub", "oidc_issuer");
-- step 20251103225447 create_config_tables sql
CREATE TABLE "config_settings" ("id" uuid, "key" varchar(255) NOT NULL, "value" text, "category" varchar(255) NOT NULL, "description" text, "updated_by_id" uuid, CONSTRAINT "config_settings_updated_by_id_fkey" FOREIGN KEY ("updated_by_id") REFERENCES "users"("id") ON DELETE SET NULL, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "config_settings_key_index" ON "config_settings" ("key");
CREATE INDEX "config_settings_category_index" ON "config_settings" ("category");
CREATE TABLE "download_client_configs" ("id" uuid, "name" varchar(255) NOT NULL, "type" varchar(255) NOT NULL, "enabled" boolean DEFAULT true, "priority" integer DEFAULT 1, "host" varchar(255) NOT NULL, "port" integer NOT NULL, "use_ssl" boolean DEFAULT false, "url_base" varchar(255), "username" varchar(255), "password" varchar(255), "api_key" varchar(255), "category" varchar(255), "download_directory" varchar(255), "connection_settings" text, "updated_by_id" uuid, CONSTRAINT "download_client_configs_updated_by_id_fkey" FOREIGN KEY ("updated_by_id") REFERENCES "users"("id") ON DELETE SET NULL, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "download_client_configs_name_index" ON "download_client_configs" ("name");
CREATE INDEX "download_client_configs_enabled_index" ON "download_client_configs" ("enabled");
CREATE INDEX "download_client_configs_priority_index" ON "download_client_configs" ("priority");
CREATE INDEX "download_client_configs_type_index" ON "download_client_configs" ("type");
CREATE TABLE "indexer_configs" ("id" uuid, "name" varchar(255) NOT NULL, "type" varchar(255) NOT NULL, "enabled" boolean DEFAULT true, "priority" integer DEFAULT 1, "base_url" varchar(255) NOT NULL, "api_key" varchar(255), "indexer_ids" text, "categories" text, "rate_limit" integer, "connection_settings" text, "updated_by_id" uuid, CONSTRAINT "indexer_configs_updated_by_id_fkey" FOREIGN KEY ("updated_by_id") REFERENCES "users"("id") ON DELETE SET NULL, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "indexer_configs_name_index" ON "indexer_configs" ("name");
CREATE INDEX "indexer_configs_enabled_index" ON "indexer_configs" ("enabled");
CREATE INDEX "indexer_configs_priority_index" ON "indexer_configs" ("priority");
CREATE INDEX "indexer_configs_type_index" ON "indexer_configs" ("type");
CREATE TABLE "library_paths" ("id" uuid, "path" varchar(255) NOT NULL, "type" varchar(255) NOT NULL, "monitored" boolean DEFAULT true, "scan_interval" integer DEFAULT 3600, "last_scan_at" timestamp(0), "last_scan_status" varchar(255), "last_scan_error" text, "quality_profile_id" uuid, CONSTRAINT "library_paths_quality_profile_id_fkey" FOREIGN KEY ("quality_profile_id") REFERENCES "quality_profiles"("id") ON DELETE SET NULL, "updated_by_id" uuid, CONSTRAINT "library_paths_updated_by_id_fkey" FOREIGN KEY ("updated_by_id") REFERENCES "users"("id") ON DELETE SET NULL, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "library_paths_path_index" ON "library_paths" ("path");
CREATE INDEX "library_paths_monitored_index" ON "library_paths" ("monitored");
CREATE INDEX "library_paths_type_index" ON "library_paths" ("type");
CREATE INDEX "library_paths_quality_profile_id_index" ON "library_paths" ("quality_profile_id");
-- step 20251104022339 add_oban_jobs_table sql
DO $$
BEGIN
IF NOT EXISTS (SELECT 1 FROM pg_type
               WHERE typname = 'oban_job_state'
                 AND typnamespace = 'public'::regnamespace::oid) THEN
    CREATE TYPE "public".oban_job_state AS ENUM (
      'available',
      'suspended',
      'scheduled',
      'executing',
      'retryable',
      'completed',
      'discarded',
      'cancelled'
    );
  END IF;
END$$;
CREATE TABLE IF NOT EXISTS "public"."oban_jobs" ("id" bigserial, "state" "public".oban_job_state DEFAULT 'available' NOT NULL, "queue" text DEFAULT 'default' NOT NULL, "worker" text NOT NULL, "args" jsonb NOT NULL, "errors" jsonb[] DEFAULT ARRAY[]::jsonb[] NOT NULL, "attempt" integer DEFAULT 0 NOT NULL, "max_attempts" integer DEFAULT 20 NOT NULL, "inserted_at" timestamp DEFAULT timezone('UTC', now()) NOT NULL, "scheduled_at" timestamp DEFAULT timezone('UTC', now()) NOT NULL, "attempted_at" timestamp, "completed_at" timestamp, PRIMARY KEY ("id"));
CREATE INDEX IF NOT EXISTS "oban_jobs_queue_index" ON "public"."oban_jobs" ("queue");
CREATE INDEX IF NOT EXISTS "oban_jobs_state_index" ON "public"."oban_jobs" ("state");
CREATE INDEX IF NOT EXISTS "oban_jobs_scheduled_at_index" ON "public"."oban_jobs" ("scheduled_at");
CREATE OR REPLACE FUNCTION "public".oban_jobs_notify() RETURNS trigger AS $$
DECLARE
  channel text;
  notice json;
BEGIN
  IF (TG_OP = 'INSERT') THEN
    channel = 'public.oban_insert';
    notice = json_build_object('queue', NEW.queue, 'state', NEW.state);

    -- No point triggering for a job that isn't scheduled to run now
    IF NEW.scheduled_at IS NOT NULL AND NEW.scheduled_at > now() AT TIME ZONE 'utc' THEN
      RETURN null;
    END IF;
  ELSE
    channel = 'public.oban_update';
    notice = json_build_object('queue', NEW.queue, 'new_state', NEW.state, 'old_state', OLD.state);
  END IF;

  PERFORM pg_notify(channel, notice::text);

  RETURN NULL;
END;
$$ LANGUAGE plpgsql;
DROP TRIGGER IF EXISTS oban_notify ON "public".oban_jobs;
CREATE TRIGGER oban_notify
AFTER INSERT OR UPDATE OF state ON "public".oban_jobs
FOR EACH ROW EXECUTE PROCEDURE "public".oban_jobs_notify();
DROP INDEX IF EXISTS "public"."oban_jobs_scheduled_at_index";
CREATE INDEX "oban_jobs_scheduled_at_index" ON "public"."oban_jobs" ("scheduled_at") WHERE state in ('available'::"public".oban_job_state, 'scheduled'::"public".oban_job_state);
ALTER TABLE "public"."oban_jobs" ADD CONSTRAINT "worker_length" CHECK (char_length(worker) > 0 AND char_length(worker) < 128);
ALTER TABLE "public"."oban_jobs" ADD CONSTRAINT "queue_length" CHECK (char_length(queue) > 0 AND char_length(queue) < 128);
CREATE OR REPLACE FUNCTION "public".oban_wrap_id(value bigint) RETURNS int AS $$
BEGIN
  RETURN (CASE WHEN value > 2147483647 THEN mod(value, 2147483647) ELSE value END)::int;
END;
$$ LANGUAGE plpgsql IMMUTABLE;
ALTER TABLE "public"."oban_jobs" ADD COLUMN IF NOT EXISTS "attempted_by" text[];
DROP FUNCTION IF EXISTS "public".oban_wrap_id(value bigint);
DROP INDEX IF EXISTS "public"."oban_jobs_scheduled_at_index";
DROP INDEX IF EXISTS "public"."oban_jobs_queue_index";
DROP INDEX IF EXISTS "public"."oban_jobs_state_index";
CREATE INDEX IF NOT EXISTS "oban_jobs_queue_state_scheduled_at_id_index" ON "public"."oban_jobs" ("queue", "state", "scheduled_at", "id");
CREATE INDEX IF NOT EXISTS "oban_jobs_attempted_at_id_index" ON "public"."oban_jobs" (attempted_at desc, "id") WHERE state in ('completed', 'discarded');
ALTER TABLE "public"."oban_jobs" ADD COLUMN IF NOT EXISTS "discarded_at" timestamp, ADD COLUMN IF NOT EXISTS "priority" integer, ADD COLUMN IF NOT EXISTS "tags" text[];
ALTER TABLE "public"."oban_jobs" ALTER COLUMN "priority" TYPE integer, ALTER COLUMN "priority" SET DEFAULT 0, ALTER COLUMN "tags" TYPE text[], ALTER COLUMN "tags" SET DEFAULT ARRAY[]::text[];
DROP INDEX IF EXISTS "public"."oban_jobs_queue_state_scheduled_at_id_index";
CREATE INDEX IF NOT EXISTS "oban_jobs_state_queue_priority_scheduled_at_id_index" ON "public"."oban_jobs" ("state", "queue", "priority", "scheduled_at", "id");
CREATE OR REPLACE FUNCTION "public".oban_jobs_notify() RETURNS trigger AS $$
DECLARE
  channel text;
  notice json;
BEGIN
  IF NEW.state = 'available' THEN
    channel = 'public.oban_insert';
    notice = json_build_object('queue', NEW.queue);

    PERFORM pg_notify(channel, notice::text);
  END IF;

  RETURN NULL;
END;
$$ LANGUAGE plpgsql;
DROP TRIGGER IF EXISTS oban_notify ON "public".oban_jobs;
CREATE TRIGGER oban_notify
AFTER INSERT ON "public".oban_jobs
FOR EACH ROW EXECUTE PROCEDURE "public".oban_jobs_notify();
ALTER TABLE "public"."oban_jobs" ADD COLUMN IF NOT EXISTS "meta" jsonb DEFAULT '{}', ADD COLUMN IF NOT EXISTS "cancelled_at" timestamp;
ALTER TYPE "public".oban_job_state ADD VALUE IF NOT EXISTS 'cancelled';
CREATE INDEX IF NOT EXISTS "oban_jobs_state_queue_priority_scheduled_at_id_index" ON "public"."oban_jobs" ("state", "queue", "priority", "scheduled_at", "id");
ALTER TABLE "public"."oban_jobs" ALTER COLUMN "args" TYPE jsonb, ALTER COLUMN "args" SET DEFAULT '{}', ALTER COLUMN "priority" TYPE integer, ALTER COLUMN "priority" SET NOT NULL;
ALTER TABLE "public"."oban_jobs" ADD CONSTRAINT "priority_range" CHECK (priority between 0 and 3);
ALTER TABLE "public"."oban_jobs" ADD CONSTRAINT "positive_max_attempts" CHECK (max_attempts > 0);
ALTER TABLE "public"."oban_jobs" ADD CONSTRAINT "attempt_range" CHECK (attempt between 0 and max_attempts);
DROP INDEX IF EXISTS "public"."oban_jobs_args_vector";
DROP INDEX IF EXISTS "public"."oban_jobs_worker_gist";
DROP INDEX IF EXISTS "public"."oban_jobs_attempted_at_id_index";
CREATE INDEX IF NOT EXISTS "oban_jobs_args_index" ON "public"."oban_jobs" USING gin ("args");
CREATE INDEX IF NOT EXISTS "oban_jobs_meta_index" ON "public"."oban_jobs" USING gin ("meta");
CREATE TABLE IF NOT EXISTS "public"."oban_peers" ("name" text NOT NULL, "node" text NOT NULL, "started_at" timestamp NOT NULL, "expires_at" timestamp NOT NULL, PRIMARY KEY ("name"));
ALTER TABLE "public".oban_peers SET UNLOGGED;
ALTER TABLE "public"."oban_jobs" DROP CONSTRAINT "priority_range";
ALTER TABLE "public"."oban_jobs" ADD CONSTRAINT "non_negative_priority" CHECK (priority >= 0) NOT VALID;
DROP TRIGGER IF EXISTS oban_notify ON "public".oban_jobs;
DROP FUNCTION IF EXISTS "public".oban_jobs_notify();
COMMENT ON TABLE "public".oban_jobs IS '12';
-- step 20251104023000 create_media_items sql
CREATE TABLE "media_items" ("id" uuid, "type" varchar(255) NOT NULL, "title" varchar(255) NOT NULL, "original_title" varchar(255), "year" integer, "tmdb_id" integer, "imdb_id" varchar(255), "metadata" text, "monitored" boolean DEFAULT true, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "media_items_tmdb_id_index" ON "media_items" ("tmdb_id");
CREATE INDEX "media_items_imdb_id_index" ON "media_items" ("imdb_id");
CREATE INDEX "media_items_title_index" ON "media_items" ("title");
CREATE INDEX "media_items_type_index" ON "media_items" ("type");
-- step 20251104023001 create_episodes sql
CREATE TABLE "episodes" ("id" uuid, "media_item_id" uuid NOT NULL, CONSTRAINT "episodes_media_item_id_fkey" FOREIGN KEY ("media_item_id") REFERENCES "media_items"("id") ON DELETE CASCADE, "season_number" integer NOT NULL, "episode_number" integer NOT NULL, "title" varchar(255), "air_date" date, "metadata" text, "monitored" boolean DEFAULT true, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "episodes_media_item_id_season_number_episode_number_index" ON "episodes" ("media_item_id", "season_number", "episode_number");
CREATE INDEX "episodes_media_item_id_index" ON "episodes" ("media_item_id");
CREATE INDEX "episodes_air_date_index" ON "episodes" ("air_date");
-- step 20251104023003 create_media_files sql
CREATE TABLE "media_files" ("id" uuid, "media_item_id" uuid, CONSTRAINT "media_files_media_item_id_fkey" FOREIGN KEY ("media_item_id") REFERENCES "media_items"("id") ON DELETE CASCADE, "episode_id" uuid, CONSTRAINT "media_files_episode_id_fkey" FOREIGN KEY ("episode_id") REFERENCES "episodes"("id") ON DELETE CASCADE, "path" varchar(255) NOT NULL, "size" bigint, "quality_profile_id" uuid, CONSTRAINT "media_files_quality_profile_id_fkey" FOREIGN KEY ("quality_profile_id") REFERENCES "quality_profiles"("id"), "resolution" varchar(255), "codec" varchar(255), "hdr_format" varchar(255), "audio_codec" varchar(255), "bitrate" integer, "verified_at" timestamp(0), "metadata" text, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "media_files_path_index" ON "media_files" ("path");
CREATE INDEX "media_files_media_item_id_index" ON "media_files" ("media_item_id");
CREATE INDEX "media_files_episode_id_index" ON "media_files" ("episode_id");
-- step 20251104023004 create_downloads sql
CREATE TABLE "downloads" ("id" uuid, "media_item_id" uuid, CONSTRAINT "downloads_media_item_id_fkey" FOREIGN KEY ("media_item_id") REFERENCES "media_items"("id") ON DELETE CASCADE, "episode_id" uuid, CONSTRAINT "downloads_episode_id_fkey" FOREIGN KEY ("episode_id") REFERENCES "episodes"("id") ON DELETE CASCADE, "status" varchar(255) NOT NULL, "indexer" varchar(255), "title" varchar(255) NOT NULL, "download_url" text, "download_client" varchar(255), "download_client_id" varchar(255), "progress" float, "estimated_completion" timestamp(0), "completed_at" timestamp(0), "error_message" text, "metadata" text, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE INDEX "downloads_status_index" ON "downloads" ("status");
CREATE INDEX "downloads_media_item_id_index" ON "downloads" ("media_item_id");
CREATE INDEX "downloads_episode_id_index" ON "downloads" ("episode_id");
CREATE INDEX "downloads_inserted_at_index" ON "downloads" ("inserted_at");
-- step 20251104023006 create_api_keys sql
CREATE TABLE "api_keys" ("id" uuid, "user_id" uuid NOT NULL, CONSTRAINT "api_keys_user_id_fkey" FOREIGN KEY ("user_id") REFERENCES "users"("id") ON DELETE CASCADE, "name" varchar(255) NOT NULL, "key_hash" varchar(255) NOT NULL, "last_used_at" timestamp(0), "expires_at" timestamp(0), "inserted_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "api_keys_key_hash_index" ON "api_keys" ("key_hash");
CREATE INDEX "api_keys_user_id_index" ON "api_keys" ("user_id");
-- step 20251104211435 add_quality_profile_to_media_items sql
ALTER TABLE "media_items" ADD COLUMN "quality_profile_id" uuid, ADD CONSTRAINT "media_items_quality_profile_id_fkey" FOREIGN KEY ("quality_profile_id") REFERENCES "quality_profiles"("id") ON DELETE SET NULL;
CREATE INDEX "media_items_quality_profile_id_index" ON "media_items" ("quality_profile_id");
-- step 20251105033610 refactor_downloads_remove_state_fields sql
DROP INDEX IF EXISTS "downloads_status_index";
ALTER TABLE "downloads" DROP COLUMN "status", DROP COLUMN "progress", DROP COLUMN "estimated_completion";
CREATE INDEX "downloads_download_client_id_index" ON "downloads" ("download_client_id");
-- step 20251105212851 relax_media_files_parent_constraint sql
-- step 20251106183710 add_unique_constraint_to_downloads sql
DELETE FROM "downloads" AS d0;
CREATE UNIQUE INDEX "downloads_download_client_download_client_id_index" ON "downloads" ("download_client", "download_client_id");
-- step 20251106191246 create_events sql
CREATE TABLE "events" ("id" uuid, "category" varchar(255) NOT NULL, "type" varchar(255) NOT NULL, "actor_type" varchar(255), "actor_id" uuid, "resource_type" varchar(255), "resource_id" uuid, "severity" varchar(255) DEFAULT 'info' NOT NULL, "metadata" text, "inserted_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE INDEX "events_type_index" ON "events" ("type");
CREATE INDEX "events_category_index" ON "events" ("category");
CREATE INDEX "events_actor_type_actor_id_index" ON "events" ("actor_type", "actor_id");
CREATE INDEX "events_resource_type_resource_id_index" ON "events" ("resource_type", "resource_id");
CREATE INDEX "events_inserted_at_index" ON "events" ("inserted_at");
CREATE INDEX "events_category_type_inserted_at_index" ON "events" ("category", "type", "inserted_at");
-- step 20251108213827 create_media_requests sql
CREATE TABLE "media_requests" ("id" uuid, "media_type" varchar(255) NOT NULL, "title" varchar(255) NOT NULL, "original_title" varchar(255), "year" integer, "tmdb_id" integer, "imdb_id" varchar(255), "status" varchar(255) DEFAULT 'pending' NOT NULL, "requester_notes" text, "admin_notes" text, "rejection_reason" text, "approved_at" timestamp(0), "rejected_at" timestamp(0), "requester_id" uuid NOT NULL, CONSTRAINT "media_requests_requester_id_fkey" FOREIGN KEY ("requester_id") REFERENCES "users"("id") ON DELETE RESTRICT, "approved_by_id" uuid, CONSTRAINT "media_requests_approved_by_id_fkey" FOREIGN KEY ("approved_by_id") REFERENCES "users"("id") ON DELETE SET NULL, "media_item_id" uuid, CONSTRAINT "media_requests_media_item_id_fkey" FOREIGN KEY ("media_item_id") REFERENCES "media_items"("id") ON DELETE SET NULL, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE INDEX "media_requests_requester_id_index" ON "media_requests" ("requester_id");
CREATE INDEX "media_requests_status_index" ON "media_requests" ("status");
CREATE INDEX "media_requests_tmdb_id_index" ON "media_requests" ("tmdb_id");
CREATE INDEX "media_requests_media_type_index" ON "media_requests" ("media_type");
CREATE INDEX "media_requests_approved_by_id_index" ON "media_requests" ("approved_by_id");
CREATE INDEX "media_requests_media_item_id_index" ON "media_requests" ("media_item_id");
CREATE INDEX "media_requests_tmdb_id_status_index" ON "media_requests" ("tmdb_id", "status");
CREATE INDEX "media_requests_imdb_id_status_index" ON "media_requests" ("imdb_id", "status");
-- step 20251108213906 add_guest_role_to_users sql
-- step 20251108220600 create_playback_progress sql
CREATE TABLE "playback_progress" ("id" uuid, "user_id" uuid NOT NULL, CONSTRAINT "playback_progress_user_id_fkey" FOREIGN KEY ("user_id") REFERENCES "users"("id") ON DELETE CASCADE, "media_item_id" uuid, CONSTRAINT "playback_progress_media_item_id_fkey" FOREIGN KEY ("media_item_id") REFERENCES "media_items"("id") ON DELETE CASCADE, "episode_id" uuid, CONSTRAINT "playback_progress_episode_id_fkey" FOREIGN KEY ("episode_id") REFERENCES "episodes"("id") ON DELETE CASCADE, "position_seconds" integer NOT NULL, "duration_seconds" integer NOT NULL, "completion_percentage" float NOT NULL, "watched" boolean DEFAULT false NOT NULL, "last_watched_at" timestamp(0) NOT NULL, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "playback_progress_user_media_item_unique" ON "playback_progress" ("user_id", "media_item_id") WHERE media_item_id IS NOT NULL;
CREATE UNIQUE INDEX "playback_progress_user_episode_unique" ON "playback_progress" ("user_id", "episode_id") WHERE episode_id IS NOT NULL;
CREATE INDEX "playback_progress_user_id_index" ON "playback_progress" ("user_id");
CREATE INDEX "playback_progress_media_item_id_index" ON "playback_progress" ("media_item_id");
CREATE INDEX "playback_progress_episode_id_index" ON "playback_progress" ("episode_id");
CREATE INDEX "playback_progress_last_watched_at_index" ON "playback_progress" ("last_watched_at");
-- step 20251109154026 update_download_client_type_constraint sql
-- step 20251112034834 populate_episode_air_dates_from_metadata rust
-- step 20251114212620 add_relative_path_columns_to_media_files sql
ALTER TABLE "media_files" ADD COLUMN "library_path_id" uuid, ADD CONSTRAINT "media_files_library_path_id_fkey" FOREIGN KEY ("library_path_id") REFERENCES "library_paths"("id") ON DELETE CASCADE;
CREATE INDEX "media_files_library_path_id_index" ON "media_files" ("library_path_id");
ALTER TABLE "media_files" ADD COLUMN "relative_path" varchar(255);
-- step 20251115185757 make_media_files_path_nullable sql
DROP INDEX IF EXISTS "media_files_path_index";
ALTER TABLE media_files ALTER COLUMN path DROP NOT NULL;
-- step 20251115195206 add_error_tracker sql
CREATE TABLE "public"."error_tracker_meta" ("key" varchar(255), "value" varchar(255) NOT NULL, PRIMARY KEY ("key"));
CREATE TABLE "public"."error_tracker_errors" ("id" bigserial, "kind" varchar(255) NOT NULL, "reason" text NOT NULL, "source_line" text NOT NULL, "source_function" text NOT NULL, "status" varchar(255) NOT NULL, "fingerprint" varchar(255) NOT NULL, "last_occurrence_at" timestamp NOT NULL, "inserted_at" timestamp NOT NULL, "updated_at" timestamp NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "error_tracker_errors_fingerprint_index" ON "public"."error_tracker_errors" ("fingerprint");
CREATE TABLE "public"."error_tracker_occurrences" ("id" bigserial, "context" jsonb NOT NULL, "reason" text NOT NULL, "stacktrace" jsonb NOT NULL, "error_id" bigint NOT NULL, CONSTRAINT "error_tracker_occurrences_error_id_fkey" FOREIGN KEY ("error_id") REFERENCES "public"."error_tracker_errors"("id") ON DELETE CASCADE, "inserted_at" timestamp NOT NULL, PRIMARY KEY ("id"));
CREATE INDEX "error_tracker_occurrences_error_id_index" ON "public"."error_tracker_occurrences" ("error_id");
CREATE TABLE IF NOT EXISTS "public"."error_tracker_meta" ("key" varchar(255), "value" varchar(255) NOT NULL, PRIMARY KEY ("key"));
COMMENT ON TABLE "public".error_tracker_errors IS '';
CREATE INDEX IF NOT EXISTS "error_tracker_errors_last_occurrence_at_index" ON "public"."error_tracker_errors" ("last_occurrence_at");
ALTER TABLE "public"."error_tracker_occurrences" ADD COLUMN "breadcrumbs" varchar(255)[] DEFAULT ARRAY[]::varchar[] NOT NULL;
ALTER TABLE "public"."error_tracker_errors" ADD COLUMN "muted" boolean DEFAULT false NOT NULL;
INSERT INTO public.error_tracker_meta (key, value)
VALUES ('migration_version', '5'), ('migration_timestamp', floor(extract(epoch FROM now()))::bigint::text)
ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value;
-- step 20251116022802 create_subtitle_tables sql
CREATE TABLE "subtitles" ("id" uuid, "media_file_id" uuid NOT NULL, CONSTRAINT "subtitles_media_file_id_fkey" FOREIGN KEY ("media_file_id") REFERENCES "media_files"("id") ON DELETE CASCADE, "language" varchar(255) NOT NULL, "provider" varchar(255) NOT NULL, "subtitle_hash" varchar(255) NOT NULL, "file_path" varchar(255) NOT NULL, "sync_offset" integer DEFAULT 0, "format" varchar(255) NOT NULL, "rating" float, "download_count" integer, "hearing_impaired" boolean DEFAULT false NOT NULL, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "subtitles_subtitle_hash_index" ON "subtitles" ("subtitle_hash");
CREATE INDEX "subtitles_media_file_id_index" ON "subtitles" ("media_file_id");
CREATE INDEX "subtitles_language_index" ON "subtitles" ("language");
CREATE TABLE "media_hashes" ("media_file_id" uuid, CONSTRAINT "media_hashes_media_file_id_fkey" FOREIGN KEY ("media_file_id") REFERENCES "media_files"("id") ON DELETE CASCADE, "opensubtitles_hash" varchar(255) NOT NULL, "file_size" bigint NOT NULL, "calculated_at" timestamp(0) NOT NULL, PRIMARY KEY ("media_file_id"));
CREATE INDEX "media_hashes_opensubtitles_hash_index" ON "media_hashes" ("opensubtitles_hash");
-- step 20251116051018 create_subtitle_providers sql
CREATE TABLE "subtitle_providers" ("id" uuid, "user_id" uuid NOT NULL, CONSTRAINT "subtitle_providers_user_id_fkey" FOREIGN KEY ("user_id") REFERENCES "users"("id"), "name" varchar(255) NOT NULL, "type" varchar(255) NOT NULL, "enabled" boolean DEFAULT true NOT NULL, "priority" integer DEFAULT 0 NOT NULL, "username" varchar(255), "password" varchar(255), "api_key" varchar(255), "quota_remaining" integer, "quota_total" integer, "quota_reset_at" timestamp(0), "vip_status" boolean DEFAULT false, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "subtitle_providers_user_id_name_index" ON "subtitle_providers" ("user_id", "name");
CREATE INDEX "subtitle_providers_user_id_enabled_priority_index" ON "subtitle_providers" ("user_id", "enabled", "priority");
-- step 20251116051145 create_cardigann_definitions sql
CREATE TABLE "cardigann_definitions" ("id" uuid, "indexer_id" varchar(255) NOT NULL, "name" varchar(255) NOT NULL, "description" text, "language" varchar(255), "type" varchar(255) NOT NULL, "encoding" varchar(255), "links" text NOT NULL, "capabilities" text NOT NULL, "definition" text NOT NULL, "schema_version" varchar(255) NOT NULL, "enabled" boolean DEFAULT false NOT NULL, "config" text, "last_synced_at" timestamp(0), "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "cardigann_definitions_indexer_id_index" ON "cardigann_definitions" ("indexer_id");
CREATE INDEX "cardigann_definitions_enabled_index" ON "cardigann_definitions" ("enabled");
CREATE INDEX "cardigann_definitions_type_index" ON "cardigann_definitions" ("type");
CREATE TABLE "cardigann_search_sessions" ("id" uuid, "cardigann_definition_id" uuid NOT NULL, CONSTRAINT "cardigann_search_sessions_cardigann_definition_id_fkey" FOREIGN KEY ("cardigann_definition_id") REFERENCES "cardigann_definitions"("id") ON DELETE CASCADE, "cookies" text NOT NULL, "expires_at" timestamp(0) NOT NULL, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE INDEX "cardigann_search_sessions_cardigann_definition_id_index" ON "cardigann_search_sessions" ("cardigann_definition_id");
CREATE INDEX "cardigann_search_sessions_expires_at_index" ON "cardigann_search_sessions" ("expires_at");
-- step 20251116052601 add_import_retry_fields_to_downloads sql
ALTER TABLE "downloads" ADD COLUMN "import_retry_count" integer DEFAULT 0, ADD COLUMN "import_last_error" text, ADD COLUMN "import_next_retry_at" timestamp(0), ADD COLUMN "import_failed_at" timestamp(0);
CREATE INDEX "downloads_import_next_retry_at_index" ON "downloads" ("import_next_retry_at");
CREATE INDEX "downloads_import_failed_at_index" ON "downloads" ("import_failed_at");
-- step 20251116152505 add_health_check_fields_to_cardigann_definitions sql
ALTER TABLE "cardigann_definitions" ADD COLUMN "health_status" varchar(255) DEFAULT 'unknown', ADD COLUMN "last_health_check_at" timestamp(0), ADD COLUMN "last_successful_query_at" timestamp(0), ADD COLUMN "consecutive_failures" integer DEFAULT 0;
CREATE INDEX "cardigann_definitions_health_status_index" ON "cardigann_definitions" ("health_status");
CREATE INDEX "cardigann_definitions_last_health_check_at_index" ON "cardigann_definitions" ("last_health_check_at");
-- step 20251118193530 add_crash_reporting_to_config_settings_category sql
-- step 20251120222936 create_import_sessions sql
CREATE TABLE "import_sessions" ("id" uuid, "user_id" uuid NOT NULL, CONSTRAINT "import_sessions_user_id_fkey" FOREIGN KEY ("user_id") REFERENCES "users"("id") ON DELETE CASCADE, "step" varchar(255) NOT NULL, "status" varchar(255) DEFAULT 'active' NOT NULL, "scan_path" varchar(255), "session_data" text, "scan_stats" text, "import_progress" text, "import_results" text, "completed_at" timestamp(0), "expires_at" timestamp(0), "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE INDEX "import_sessions_user_id_index" ON "import_sessions" ("user_id");
CREATE INDEX "import_sessions_status_index" ON "import_sessions" ("status");
CREATE INDEX "import_sessions_expires_at_index" ON "import_sessions" ("expires_at");
-- step 20251124004619 add_enhanced_fields_to_quality_profiles sql
ALTER TABLE "quality_profiles" ADD COLUMN "description" text, ADD COLUMN "is_system" boolean DEFAULT false, ADD COLUMN "version" integer DEFAULT 1, ADD COLUMN "source_url" varchar(255), ADD COLUMN "last_synced_at" timestamp(0), ADD COLUMN "quality_standards" text, ADD COLUMN "metadata_preferences" text, ADD COLUMN "customizations" text;
CREATE INDEX "quality_profiles_is_system_index" ON "quality_profiles" ("is_system");
CREATE INDEX "quality_profiles_version_index" ON "quality_profiles" ("version");
-- step 20251124184927 convert_quality_profile_rules_to_standards rust
-- step 20251124185243 remove_rules_field_from_quality_profiles sql
ALTER TABLE "quality_profiles" DROP COLUMN "rules";
-- step 20251125032719 change_event_actor_id_to_string sql
ALTER TABLE events ALTER COLUMN actor_id TYPE VARCHAR USING actor_id::text;
-- step 20251125194517 add_flaresolverr_fields_to_cardigann_definitions sql
ALTER TABLE "cardigann_definitions" ADD COLUMN "flaresolverr_required" boolean DEFAULT false, ADD COLUMN "flaresolverr_enabled" boolean DEFAULT false;
CREATE INDEX "cardigann_definitions_flaresolverr_required_index" ON "cardigann_definitions" ("flaresolverr_required");
CREATE INDEX "cardigann_definitions_flaresolverr_enabled_index" ON "cardigann_definitions" ("flaresolverr_enabled");
-- step 20251128014213 add_specialized_library_types rust
-- step 20251128025915 add_library_path_to_downloads sql
ALTER TABLE "downloads" ADD COLUMN "library_path_id" uuid, ADD CONSTRAINT "downloads_library_path_id_fkey" FOREIGN KEY ("library_path_id") REFERENCES "library_paths"("id") ON DELETE SET NULL;
CREATE INDEX "downloads_library_path_id_index" ON "downloads" ("library_path_id");
-- step 20251128234700 create_music_tables sql
CREATE TABLE "artists" ("id" uuid, "name" varchar(255) NOT NULL, "sort_name" varchar(255), "musicbrainz_id" varchar(255), "biography" text, "image_url" varchar(255), "genres" varchar(255)[] DEFAULT ARRAY[]::varchar[], "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "artists_musicbrainz_id_index" ON "artists" ("musicbrainz_id") WHERE musicbrainz_id IS NOT NULL;
CREATE INDEX "artists_name_index" ON "artists" ("name");
CREATE INDEX "artists_sort_name_index" ON "artists" ("sort_name");
CREATE TABLE "albums" ("id" uuid, "title" varchar(255) NOT NULL, "artist_id" uuid NOT NULL, CONSTRAINT "albums_artist_id_fkey" FOREIGN KEY ("artist_id") REFERENCES "artists"("id") ON DELETE CASCADE, "release_date" date, "album_type" varchar(255) DEFAULT 'album', "musicbrainz_id" varchar(255), "cover_url" varchar(255), "genres" varchar(255)[] DEFAULT ARRAY[]::varchar[], "total_tracks" integer, "total_duration" integer, "monitored" boolean DEFAULT true, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "albums_musicbrainz_id_index" ON "albums" ("musicbrainz_id") WHERE musicbrainz_id IS NOT NULL;
CREATE INDEX "albums_artist_id_index" ON "albums" ("artist_id");
CREATE INDEX "albums_title_index" ON "albums" ("title");
CREATE INDEX "albums_release_date_index" ON "albums" ("release_date");
CREATE TABLE "tracks" ("id" uuid, "title" varchar(255) NOT NULL, "album_id" uuid NOT NULL, CONSTRAINT "tracks_album_id_fkey" FOREIGN KEY ("album_id") REFERENCES "albums"("id") ON DELETE CASCADE, "artist_id" uuid, CONSTRAINT "tracks_artist_id_fkey" FOREIGN KEY ("artist_id") REFERENCES "artists"("id") ON DELETE SET NULL, "track_number" integer, "disc_number" integer DEFAULT 1, "duration" integer, "musicbrainz_id" varchar(255), "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "tracks_musicbrainz_id_index" ON "tracks" ("musicbrainz_id") WHERE musicbrainz_id IS NOT NULL;
CREATE INDEX "tracks_album_id_index" ON "tracks" ("album_id");
CREATE INDEX "tracks_artist_id_index" ON "tracks" ("artist_id");
CREATE UNIQUE INDEX "tracks_album_id_disc_number_track_number_index" ON "tracks" ("album_id", "disc_number", "track_number");
CREATE TABLE "music_files" ("id" uuid, "track_id" uuid, CONSTRAINT "music_files_track_id_fkey" FOREIGN KEY ("track_id") REFERENCES "tracks"("id") ON DELETE CASCADE, "library_path_id" uuid, CONSTRAINT "music_files_library_path_id_fkey" FOREIGN KEY ("library_path_id") REFERENCES "library_paths"("id") ON DELETE SET NULL, "path" varchar(255) NOT NULL, "relative_path" varchar(255), "size" bigint, "bitrate" integer, "sample_rate" integer, "codec" varchar(255), "channels" integer, "duration" integer, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "music_files_path_index" ON "music_files" ("path");
CREATE INDEX "music_files_track_id_index" ON "music_files" ("track_id");
CREATE INDEX "music_files_library_path_id_index" ON "music_files" ("library_path_id");
-- step 20251128234701 create_books_tables sql
CREATE TABLE "authors" ("id" uuid, "name" varchar(255) NOT NULL, "sort_name" varchar(255), "openlibrary_id" varchar(255), "goodreads_id" varchar(255), "biography" text, "image_url" varchar(255), "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "authors_openlibrary_id_index" ON "authors" ("openlibrary_id") WHERE openlibrary_id IS NOT NULL;
CREATE UNIQUE INDEX "authors_goodreads_id_index" ON "authors" ("goodreads_id") WHERE goodreads_id IS NOT NULL;
CREATE INDEX "authors_name_index" ON "authors" ("name");
CREATE INDEX "authors_sort_name_index" ON "authors" ("sort_name");
CREATE TABLE "books" ("id" uuid, "title" varchar(255) NOT NULL, "author_id" uuid NOT NULL, CONSTRAINT "books_author_id_fkey" FOREIGN KEY ("author_id") REFERENCES "authors"("id") ON DELETE CASCADE, "isbn" varchar(255), "isbn13" varchar(255), "openlibrary_id" varchar(255), "goodreads_id" varchar(255), "publish_date" date, "publisher" varchar(255), "pages" integer, "language" varchar(255), "description" text, "cover_url" varchar(255), "genres" varchar(255)[] DEFAULT ARRAY[]::varchar[], "series_name" varchar(255), "series_position" float, "monitored" boolean DEFAULT true, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "books_isbn_index" ON "books" ("isbn") WHERE isbn IS NOT NULL;
CREATE UNIQUE INDEX "books_isbn13_index" ON "books" ("isbn13") WHERE isbn13 IS NOT NULL;
CREATE UNIQUE INDEX "books_openlibrary_id_index" ON "books" ("openlibrary_id") WHERE openlibrary_id IS NOT NULL;
CREATE INDEX "books_author_id_index" ON "books" ("author_id");
CREATE INDEX "books_title_index" ON "books" ("title");
CREATE INDEX "books_series_name_series_position_index" ON "books" ("series_name", "series_position");
CREATE TABLE "book_files" ("id" uuid, "book_id" uuid, CONSTRAINT "book_files_book_id_fkey" FOREIGN KEY ("book_id") REFERENCES "books"("id") ON DELETE CASCADE, "library_path_id" uuid, CONSTRAINT "book_files_library_path_id_fkey" FOREIGN KEY ("library_path_id") REFERENCES "library_paths"("id") ON DELETE SET NULL, "path" varchar(255) NOT NULL, "relative_path" varchar(255), "size" bigint, "format" varchar(255), "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "book_files_path_index" ON "book_files" ("path");
CREATE INDEX "book_files_book_id_index" ON "book_files" ("book_id");
CREATE INDEX "book_files_library_path_id_index" ON "book_files" ("library_path_id");
CREATE INDEX "book_files_format_index" ON "book_files" ("format");
-- step 20251129040242 add_from_env_to_library_paths sql
ALTER TABLE "library_paths" ADD COLUMN "from_env" boolean DEFAULT false NOT NULL;
-- step 20251129040723 backfill_from_env_for_library_paths sql
UPDATE library_paths SET from_env = TRUE;
-- step 20251129041017 add_disabled_to_library_paths sql
ALTER TABLE "library_paths" ADD COLUMN "disabled" boolean DEFAULT false NOT NULL;
-- step 20251129041018 populate_media_file_relative_paths rust
-- step 20251129052609 make_download_client_host_port_nullable sql
ALTER TABLE download_client_configs ALTER COLUMN host DROP NOT NULL;
ALTER TABLE download_client_configs ALTER COLUMN port DROP NOT NULL;
-- step 20251129200111 add_remove_completed_to_download_clients sql
ALTER TABLE "download_client_configs" ADD COLUMN "remove_completed" boolean DEFAULT false;
-- step 20251129200227 add_imported_at_to_downloads sql
ALTER TABLE "downloads" ADD COLUMN "imported_at" timestamp(0);
CREATE INDEX "downloads_imported_at_index" ON "downloads" ("imported_at");
-- step 20251206040615 add_generated_media_fields_to_media_files sql
ALTER TABLE "media_files" ADD COLUMN "cover_blob" varchar(255), ADD COLUMN "sprite_blob" varchar(255), ADD COLUMN "vtt_blob" varchar(255), ADD COLUMN "preview_blob" varchar(255), ADD COLUMN "phash" varchar(255), ADD COLUMN "generated_at" timestamp(0);
CREATE INDEX "media_files_phash_index" ON "media_files" ("phash");
-- step 20251206224051 create_import_lists_tables sql
CREATE TABLE "import_lists" ("id" uuid, "name" varchar(255) NOT NULL, "type" varchar(255) NOT NULL, "media_type" varchar(255) NOT NULL, "enabled" boolean DEFAULT true NOT NULL, "sync_interval" integer DEFAULT 360 NOT NULL, "auto_add" boolean DEFAULT false NOT NULL, "monitored" boolean DEFAULT true NOT NULL, "config" jsonb DEFAULT '{}', "last_synced_at" timestamp(0), "sync_error" varchar(255), "quality_profile_id" uuid, CONSTRAINT "import_lists_quality_profile_id_fkey" FOREIGN KEY ("quality_profile_id") REFERENCES "quality_profiles"("id") ON DELETE SET NULL, "library_path_id" uuid, CONSTRAINT "import_lists_library_path_id_fkey" FOREIGN KEY ("library_path_id") REFERENCES "library_paths"("id") ON DELETE SET NULL, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE INDEX "import_lists_type_index" ON "import_lists" ("type");
CREATE INDEX "import_lists_media_type_index" ON "import_lists" ("media_type");
CREATE INDEX "import_lists_enabled_index" ON "import_lists" ("enabled");
CREATE UNIQUE INDEX "import_lists_type_media_type_unique" ON "import_lists" ("type", "media_type");
CREATE TABLE "import_list_items" ("id" uuid, "import_list_id" uuid NOT NULL, CONSTRAINT "import_list_items_import_list_id_fkey" FOREIGN KEY ("import_list_id") REFERENCES "import_lists"("id") ON DELETE CASCADE, "tmdb_id" integer NOT NULL, "title" varchar(255) NOT NULL, "year" integer, "poster_path" varchar(255), "status" varchar(255) DEFAULT 'pending' NOT NULL, "skip_reason" varchar(255), "discovered_at" timestamp(0) NOT NULL, "media_item_id" uuid, CONSTRAINT "import_list_items_media_item_id_fkey" FOREIGN KEY ("media_item_id") REFERENCES "media_items"("id") ON DELETE SET NULL, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE INDEX "import_list_items_import_list_id_index" ON "import_list_items" ("import_list_id");
CREATE INDEX "import_list_items_tmdb_id_index" ON "import_list_items" ("tmdb_id");
CREATE INDEX "import_list_items_status_index" ON "import_list_items" ("status");
CREATE INDEX "import_list_items_media_item_id_index" ON "import_list_items" ("media_item_id");
CREATE UNIQUE INDEX "import_list_items_list_tmdb_unique" ON "import_list_items" ("import_list_id", "tmdb_id");
-- step 20251207000000 add_cover_blob_to_albums sql
ALTER TABLE "albums" ADD COLUMN "cover_blob" varchar(255), ADD COLUMN "cover_source" varchar(255);
-- step 20251208025951 create_media_server_configs sql
CREATE TABLE "media_server_configs" ("id" uuid, "name" varchar(255) NOT NULL, "type" varchar(255) NOT NULL, "enabled" boolean DEFAULT true, "url" varchar(255) NOT NULL, "token" varchar(255), "connection_settings" text, "updated_by_id" uuid, CONSTRAINT "media_server_configs_updated_by_id_fkey" FOREIGN KEY ("updated_by_id") REFERENCES "users"("id") ON DELETE SET NULL, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "media_server_configs_name_index" ON "media_server_configs" ("name");
CREATE INDEX "media_server_configs_enabled_index" ON "media_server_configs" ("enabled");
CREATE INDEX "media_server_configs_type_index" ON "media_server_configs" ("type");
-- step 20251208030219 create_playlists_table sql
CREATE TABLE "playlists" ("id" uuid, "name" varchar(255) NOT NULL, "description" varchar(255), "cover_url" varchar(255), "public" boolean DEFAULT false NOT NULL, "track_count" integer DEFAULT 0, "total_duration" integer DEFAULT 0, "user_id" uuid NOT NULL, CONSTRAINT "playlists_user_id_fkey" FOREIGN KEY ("user_id") REFERENCES "users"("id") ON DELETE CASCADE, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE INDEX "playlists_user_id_index" ON "playlists" ("user_id");
CREATE TABLE "playlist_tracks" ("id" uuid, "position" integer NOT NULL, "added_at" timestamp(0) NOT NULL, "playlist_id" uuid NOT NULL, CONSTRAINT "playlist_tracks_playlist_id_fkey" FOREIGN KEY ("playlist_id") REFERENCES "playlists"("id") ON DELETE CASCADE, "track_id" uuid NOT NULL, CONSTRAINT "playlist_tracks_track_id_fkey" FOREIGN KEY ("track_id") REFERENCES "tracks"("id") ON DELETE CASCADE, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE INDEX "playlist_tracks_playlist_id_index" ON "playlist_tracks" ("playlist_id");
CREATE INDEX "playlist_tracks_track_id_index" ON "playlist_tracks" ("track_id");
-- step 20251209183656 add_category_to_media_items sql
ALTER TABLE "media_items" ADD COLUMN "category" varchar(255), ADD COLUMN "category_override" boolean DEFAULT false NOT NULL;
CREATE INDEX "media_items_category_index" ON "media_items" ("category");
-- step 20251209185148 add_category_paths_to_library_paths sql
ALTER TABLE "library_paths" ADD COLUMN "category_paths" jsonb DEFAULT '{}', ADD COLUMN "auto_organize" boolean DEFAULT false;
-- step 20251210013242 add_auto_import_to_library_paths sql
ALTER TABLE "library_paths" ADD COLUMN "auto_import" boolean DEFAULT false;
-- step 20251210013336 create_adult_tables sql
CREATE TABLE "studios" ("id" uuid, "name" varchar(255) NOT NULL, "sort_name" varchar(255), "description" text, "image_url" varchar(255), "website" varchar(255), "founded_year" integer, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "studios_name_index" ON "studios" ("name");
CREATE INDEX "studios_sort_name_index" ON "studios" ("sort_name");
CREATE TABLE "scenes" ("id" uuid, "title" varchar(255) NOT NULL, "studio_id" uuid, CONSTRAINT "scenes_studio_id_fkey" FOREIGN KEY ("studio_id") REFERENCES "studios"("id") ON DELETE SET NULL, "release_date" date, "description" text, "performers" varchar(255)[] DEFAULT ARRAY[]::varchar[], "tags" varchar(255)[] DEFAULT ARRAY[]::varchar[], "cover_url" varchar(255), "duration" integer, "monitored" boolean DEFAULT true, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE INDEX "scenes_studio_id_index" ON "scenes" ("studio_id");
CREATE INDEX "scenes_title_index" ON "scenes" ("title");
CREATE INDEX "scenes_release_date_index" ON "scenes" ("release_date");
CREATE TABLE "adult_files" ("id" uuid, "scene_id" uuid, CONSTRAINT "adult_files_scene_id_fkey" FOREIGN KEY ("scene_id") REFERENCES "scenes"("id") ON DELETE SET NULL, "library_path_id" uuid, CONSTRAINT "adult_files_library_path_id_fkey" FOREIGN KEY ("library_path_id") REFERENCES "library_paths"("id") ON DELETE SET NULL, "path" varchar(255) NOT NULL, "relative_path" varchar(255), "size" bigint, "resolution" varchar(255), "codec" varchar(255), "audio_codec" varchar(255), "bitrate" integer, "duration" integer, "hdr_format" varchar(255), "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "adult_files_path_index" ON "adult_files" ("path");
CREATE INDEX "adult_files_scene_id_index" ON "adult_files" ("scene_id");
CREATE INDEX "adult_files_library_path_id_index" ON "adult_files" ("library_path_id");
-- step 20251210154247 add_monitoring_preset_to_media_items sql
ALTER TABLE "media_items" ADD COLUMN "monitoring_preset" varchar(255) DEFAULT 'all';
-- step 20251213051135 add_seasons_refreshed_at_to_media_items sql
ALTER TABLE "media_items" ADD COLUMN "seasons_refreshed_at" timestamp(0);
-- step 20251225044807 create_user_favorites sql
CREATE TABLE "user_favorites" ("id" uuid, "user_id" uuid NOT NULL, CONSTRAINT "user_favorites_user_id_fkey" FOREIGN KEY ("user_id") REFERENCES "users"("id") ON DELETE CASCADE, "media_item_id" uuid NOT NULL, CONSTRAINT "user_favorites_media_item_id_fkey" FOREIGN KEY ("media_item_id") REFERENCES "media_items"("id") ON DELETE CASCADE, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "user_favorites_user_id_media_item_id_index" ON "user_favorites" ("user_id", "media_item_id");
CREATE INDEX "user_favorites_user_id_index" ON "user_favorites" ("user_id");
CREATE INDEX "user_favorites_media_item_id_index" ON "user_favorites" ("media_item_id");
-- step 20251225060000 create_remote_access_tables sql
CREATE TABLE "remote_access_config" ("id" uuid, "instance_id" varchar(255) NOT NULL, "static_public_key" bytea NOT NULL, "static_private_key_encrypted" bytea NOT NULL, "relay_url" varchar(255) NOT NULL, "enabled" boolean DEFAULT false NOT NULL, "direct_urls" text, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "remote_access_config_instance_id_index" ON "remote_access_config" ("instance_id");
CREATE TABLE "remote_devices" ("id" uuid, "device_name" varchar(255) NOT NULL, "platform" varchar(255) NOT NULL, "device_static_public_key" bytea NOT NULL, "token_hash" varchar(255) NOT NULL, "last_seen_at" timestamp(0), "revoked_at" timestamp(0), "user_id" uuid NOT NULL, CONSTRAINT "remote_devices_user_id_fkey" FOREIGN KEY ("user_id") REFERENCES "users"("id") ON DELETE CASCADE, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "remote_devices_token_hash_index" ON "remote_devices" ("token_hash");
CREATE INDEX "remote_devices_user_id_index" ON "remote_devices" ("user_id");
CREATE INDEX "remote_devices_device_static_public_key_index" ON "remote_devices" ("device_static_public_key");
-- step 20251225132113 create_pairing_claims sql
CREATE TABLE "pairing_claims" ("id" uuid, "code" varchar(255) NOT NULL, "user_id" uuid NOT NULL, CONSTRAINT "pairing_claims_user_id_fkey" FOREIGN KEY ("user_id") REFERENCES "users"("id") ON DELETE CASCADE, "expires_at" timestamp(0) NOT NULL, "used_at" timestamp(0), "device_id" uuid, CONSTRAINT "pairing_claims_device_id_fkey" FOREIGN KEY ("device_id") REFERENCES "remote_devices"("id") ON DELETE SET NULL, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "pairing_claims_code_index" ON "pairing_claims" ("code");
CREATE INDEX "pairing_claims_user_id_index" ON "pairing_claims" ("user_id");
CREATE INDEX "pairing_claims_expires_at_index" ON "pairing_claims" ("expires_at");
CREATE INDEX "pairing_claims_device_id_index" ON "pairing_claims" ("device_id");
-- step 20251226020220 add_api_key_fields sql
ALTER TABLE "api_keys" ADD COLUMN "key_prefix" varchar(255), ADD COLUMN "permissions" text, ADD COLUMN "revoked_at" timestamp(0);
CREATE INDEX "api_keys_key_prefix_index" ON "api_keys" ("key_prefix");
-- step 20251226051714 remove_relay_url_from_remote_access_config sql
ALTER TABLE "remote_access_config" DROP COLUMN "relay_url";
-- step 20251226052500 add_cert_fingerprint_to_remote_access_config sql
ALTER TABLE "remote_access_config" ADD COLUMN "cert_fingerprint" varchar(255);
-- step 20251226204340 create_transcode_jobs sql
CREATE TABLE "transcode_jobs" ("id" uuid, "media_file_id" uuid NOT NULL, CONSTRAINT "transcode_jobs_media_file_id_fkey" FOREIGN KEY ("media_file_id") REFERENCES "media_files"("id") ON DELETE CASCADE, "resolution" varchar(255) NOT NULL, "status" varchar(255) NOT NULL, "progress" float, "output_path" varchar(255), "file_size" integer, "error" text, "started_at" timestamp(0), "completed_at" timestamp(0), "last_accessed_at" timestamp(0), "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "transcode_jobs_media_file_id_resolution_index" ON "transcode_jobs" ("media_file_id", "resolution");
CREATE INDEX "transcode_jobs_status_index" ON "transcode_jobs" ("status");
CREATE INDEX "transcode_jobs_media_file_id_index" ON "transcode_jobs" ("media_file_id");
-- step 20251228214554 add_public_port_to_remote_access_config sql
ALTER TABLE "remote_access_config" ADD COLUMN "public_port" integer;
-- step 20251228233655 create_collections sql
CREATE TABLE "collections" ("id" uuid, "name" varchar(255) NOT NULL, "description" text, "type" varchar(255) DEFAULT 'manual' NOT NULL, "poster_path" varchar(255), "sort_order" varchar(255) DEFAULT 'position' NOT NULL, "smart_rules" text, "visibility" varchar(255) DEFAULT 'private' NOT NULL, "is_system" boolean DEFAULT false NOT NULL, "position" integer DEFAULT 0 NOT NULL, "user_id" uuid NOT NULL, CONSTRAINT "collections_user_id_fkey" FOREIGN KEY ("user_id") REFERENCES "users"("id") ON DELETE CASCADE, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE INDEX "collections_user_id_index" ON "collections" ("user_id");
CREATE INDEX "collections_visibility_index" ON "collections" ("visibility");
CREATE INDEX "collections_type_index" ON "collections" ("type");
CREATE INDEX "collections_is_system_index" ON "collections" ("is_system");
CREATE TABLE "collection_items" ("id" uuid, "collection_id" uuid NOT NULL, CONSTRAINT "collection_items_collection_id_fkey" FOREIGN KEY ("collection_id") REFERENCES "collections"("id") ON DELETE CASCADE, "media_item_id" uuid NOT NULL, CONSTRAINT "collection_items_media_item_id_fkey" FOREIGN KEY ("media_item_id") REFERENCES "media_items"("id") ON DELETE CASCADE, "position" integer DEFAULT 0 NOT NULL, "inserted_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "collection_items_collection_id_media_item_id_index" ON "collection_items" ("collection_id", "media_item_id");
CREATE INDEX "collection_items_collection_id_index" ON "collection_items" ("collection_id");
CREATE INDEX "collection_items_media_item_id_index" ON "collection_items" ("media_item_id");
-- step 20251228233656 migrate_favorites_to_collections sql
INSERT INTO collections (id, name, type, visibility, is_system, position, user_id, inserted_at, updated_at)
SELECT
  gen_random_uuid() as id,
  'Favorites' as name,
  'manual' as type,
  'private' as visibility,
  true as is_system,
  0 as position,
  user_id,
  NOW() as inserted_at,
  NOW() as updated_at
FROM (SELECT DISTINCT user_id FROM user_favorites) sub;
INSERT INTO collection_items (id, collection_id, media_item_id, position, inserted_at)
SELECT
  gen_random_uuid() as id,
  c.id as collection_id,
  uf.media_item_id,
  ROW_NUMBER() OVER (PARTITION BY uf.user_id ORDER BY uf.inserted_at) - 1 as position,
  uf.inserted_at
FROM user_favorites uf
INNER JOIN collections c ON c.user_id = uf.user_id AND c.is_system = true AND c.name = 'Favorites';
-- step 20251229080825 add_target_collection_to_import_lists sql
ALTER TABLE "import_lists" ADD COLUMN "target_collection_id" uuid, ADD CONSTRAINT "import_lists_target_collection_id_fkey" FOREIGN KEY ("target_collection_id") REFERENCES "collections"("id") ON DELETE SET NULL;
CREATE INDEX "import_lists_target_collection_id_index" ON "import_lists" ("target_collection_id");
-- step 20260110133111 add_type_and_user_to_transcode_jobs sql
ALTER TABLE "transcode_jobs" ADD COLUMN "type" varchar(255) DEFAULT 'download' NOT NULL, ADD COLUMN "user_id" uuid, ADD CONSTRAINT "transcode_jobs_user_id_fkey" FOREIGN KEY ("user_id") REFERENCES "users"("id") ON DELETE SET NULL;
DROP INDEX IF EXISTS "transcode_jobs_media_file_id_resolution_index";
CREATE UNIQUE INDEX "transcode_jobs_media_file_id_resolution_index" ON "transcode_jobs" ("media_file_id", "resolution") WHERE type = 'download';
CREATE INDEX "transcode_jobs_type_index" ON "transcode_jobs" ("type");
-- step 20260111001128 add_public_https_port_to_remote_access_config sql
ALTER TABLE "remote_access_config" ADD COLUMN "public_https_port" integer;
-- step 20260113121442 add_relay_token_to_config sql
ALTER TABLE "remote_access_config" ADD COLUMN "relay_token" text;
-- step 20260119193326 add_env_name_to_indexer_configs sql
ALTER TABLE "indexer_configs" ADD COLUMN "env_name" varchar(255);
-- step 20260119194743 make_base_url_nullable_in_indexer_configs sql
ALTER TABLE indexer_configs ALTER COLUMN base_url DROP NOT NULL;
-- step 20260119223125 create_search_backoffs sql
CREATE TABLE "search_backoffs" ("id" uuid, "resource_type" varchar(255) NOT NULL, "resource_id" uuid NOT NULL, "season_number" integer, "failure_count" integer DEFAULT 0 NOT NULL, "last_failure_reason" varchar(255), "next_eligible_at" timestamp(0), "first_failed_at" timestamp(0), "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX search_backoffs_resource_unique
ON search_backoffs (resource_type, resource_id, COALESCE(season_number, -1));
CREATE INDEX "search_backoffs_resource_type_next_eligible_at_index" ON "search_backoffs" ("resource_type", "next_eligible_at");
-- step 20260120150000 create_user_preferences sql
CREATE TABLE "user_preferences" ("id" uuid, "user_id" uuid NOT NULL, CONSTRAINT "user_preferences_user_id_fkey" FOREIGN KEY ("user_id") REFERENCES "users"("id") ON DELETE CASCADE, "preferences" jsonb DEFAULT '{}', "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "user_preferences_user_id_index" ON "user_preferences" ("user_id");
-- step 20260120200000 remove_public_ports_from_remote_access_config sql
ALTER TABLE "remote_access_config" DROP COLUMN "public_port", DROP COLUMN "public_https_port";
-- step 20260222000000 create_user_integrations sql
CREATE TABLE "user_integrations" ("id" uuid, "user_id" uuid NOT NULL, CONSTRAINT "user_integrations_user_id_fkey" FOREIGN KEY ("user_id") REFERENCES "users"("id") ON DELETE CASCADE, "provider" varchar(255) NOT NULL, "access_token" varchar(255) NOT NULL, "refresh_token" varchar(255), "token_expires_at" timestamp(0), "external_user_id" varchar(255), "external_username" varchar(255), "scopes" varchar(255), "enabled" boolean DEFAULT true NOT NULL, "last_synced_at" timestamp(0), "settings" jsonb DEFAULT '{}', "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "user_integrations_user_id_provider_index" ON "user_integrations" ("user_id", "provider");
CREATE INDEX "user_integrations_provider_index" ON "user_integrations" ("provider");
-- step 20260223000000 add_tvdb_id sql
ALTER TABLE "media_items" ADD COLUMN "tvdb_id" integer;
CREATE UNIQUE INDEX "media_items_tvdb_id_index" ON "media_items" ("tvdb_id") WHERE tvdb_id IS NOT NULL;
ALTER TABLE "media_requests" ADD COLUMN "tvdb_id" integer;
CREATE INDEX "media_requests_tvdb_id_index" ON "media_requests" ("tvdb_id");
-- step 20260223100000 fix_array_columns_for_postgres sql
ALTER TABLE api_keys ADD COLUMN permissions_new text[];
UPDATE api_keys
SET permissions_new = (
  SELECT array_agg(elem)
  FROM jsonb_array_elements_text(permissions::jsonb) AS elem
)
WHERE permissions IS NOT NULL AND permissions != '';
ALTER TABLE api_keys DROP COLUMN permissions;
ALTER TABLE api_keys RENAME COLUMN permissions_new TO permissions;
ALTER TABLE indexer_configs ADD COLUMN indexer_ids_new text[];
UPDATE indexer_configs
SET indexer_ids_new = (
  SELECT array_agg(elem)
  FROM jsonb_array_elements_text(indexer_ids::jsonb) AS elem
)
WHERE indexer_ids IS NOT NULL AND indexer_ids != '';
ALTER TABLE indexer_configs DROP COLUMN indexer_ids;
ALTER TABLE indexer_configs RENAME COLUMN indexer_ids_new TO indexer_ids;
ALTER TABLE indexer_configs ADD COLUMN categories_new text[];
UPDATE indexer_configs
SET categories_new = (
  SELECT array_agg(elem)
  FROM jsonb_array_elements_text(categories::jsonb) AS elem
)
WHERE categories IS NOT NULL AND categories != '';
ALTER TABLE indexer_configs DROP COLUMN categories;
ALTER TABLE indexer_configs RENAME COLUMN categories_new TO categories;
ALTER TABLE remote_access_config ADD COLUMN direct_urls_new text[];
UPDATE remote_access_config
SET direct_urls_new = (
  SELECT array_agg(elem)
  FROM jsonb_array_elements_text(direct_urls::jsonb) AS elem
)
WHERE direct_urls IS NOT NULL AND direct_urls != '';
ALTER TABLE remote_access_config DROP COLUMN direct_urls;
ALTER TABLE remote_access_config RENAME COLUMN direct_urls_new TO direct_urls;
-- step 20260224023323 rename_import_lists_unique_index sql
ALTER INDEX IF EXISTS import_lists_type_media_type_unique RENAME TO import_lists_type_media_type_index;
-- step 20260225023400 add_trashed_at_to_media_files sql
ALTER TABLE "media_files" ADD COLUMN "trashed_at" timestamp(0);
CREATE INDEX "media_files_trashed_at_index" ON "media_files" ("trashed_at");
-- step 20260322000000 fix_episode_cascade_deletes rust
-- step 20260326000000 add_match_status_to_downloads sql
ALTER TABLE "downloads" ADD COLUMN "match_status" varchar(255);
CREATE INDEX "downloads_match_status_index" ON "downloads" ("match_status");
-- step 20260326025526 add_auto_rename_to_library_paths sql
ALTER TABLE "library_paths" ADD COLUMN "auto_rename" boolean DEFAULT true;
UPDATE library_paths SET auto_rename = false;
-- step 20260329231421 add_write_nfo_to_library_paths sql
ALTER TABLE "library_paths" ADD COLUMN "write_nfo" boolean DEFAULT false NOT NULL;
-- step 20260514073704 add_min_post_age_to_indexer_configs sql
ALTER TABLE "indexer_configs" ADD COLUMN "min_post_age_minutes" integer;
-- step 20260514113509 add_usenet_improvement_columns sql
ALTER TABLE "download_client_configs" ADD COLUMN "categories" jsonb DEFAULT '{}', ADD COLUMN "priority_profile" jsonb DEFAULT '{}', ADD COLUMN "incomplete_grace_minutes" integer DEFAULT 60;
ALTER TABLE "downloads" ADD COLUMN "last_progress_at" timestamp, ADD COLUMN "last_known_bytes" integer DEFAULT 0;
-- step 20260514131906 create_release_blacklist sql
CREATE TABLE "release_blacklist" ("id" uuid, "indexer" varchar(255) NOT NULL, "guid" varchar(255) NOT NULL, "title" varchar(255) NOT NULL, "failure_reason" varchar(255) NOT NULL, "expires_at" timestamp, "inserted_at" timestamp NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "release_blacklist_indexer_guid_unique" ON "release_blacklist" ("indexer", "guid");
CREATE INDEX "release_blacklist_expires_at_index" ON "release_blacklist" ("expires_at");
-- step 20260515135634 add_bytes_pulled_to_downloads sql
ALTER TABLE "downloads" ADD COLUMN "bytes_pulled" bigint;
-- step 20260516152731 add_analysis_state_to_media_files sql
ALTER TABLE "media_files" ADD COLUMN "analyzed_at" timestamp(0), ADD COLUMN "analysis_attempts" integer DEFAULT 0 NOT NULL, ADD COLUMN "last_analysis_error" text;
CREATE INDEX "media_files_unanalyzed_idx" ON "media_files" ("analysis_attempts", "inserted_at", "id") WHERE analyzed_at IS NULL;
UPDATE media_files SET analyzed_at = updated_at WHERE codec IS NOT NULL;
-- step 20260604120000 add_tv_metadata_source_to_library_paths sql
ALTER TABLE "library_paths" ADD COLUMN "tv_metadata_source" varchar(255) DEFAULT 'tvdb' NOT NULL;
-- step 20260604120100 add_metadata_source_to_media_items rust
-- step 20260608020000 create_plugin_configs sql
CREATE TABLE "plugin_configs" ("id" uuid, "slug" varchar(255) NOT NULL, "name" varchar(255) NOT NULL, "version" varchar(255), "enabled" boolean DEFAULT false, "priority" integer DEFAULT 1, "settings" text, "granted_capabilities" text, "source_url" varchar(255), "integrity_hash" varchar(255), "updated_by_id" uuid, CONSTRAINT "plugin_configs_updated_by_id_fkey" FOREIGN KEY ("updated_by_id") REFERENCES "users"("id") ON DELETE SET NULL, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "plugin_configs_slug_index" ON "plugin_configs" ("slug");
CREATE INDEX "plugin_configs_enabled_index" ON "plugin_configs" ("enabled");
-- step 20260608030000 add_artifact_to_plugin_configs sql
ALTER TABLE "plugin_configs" ADD COLUMN "wasm_module" bytea, ADD COLUMN "manifest" text;
-- step 20260608120000 create_path_mapping_configs sql
CREATE TABLE "path_mapping_configs" ("id" uuid, "remote_prefix" text NOT NULL, "local_prefix" text NOT NULL, "updated_by_id" uuid, CONSTRAINT "path_mapping_configs_updated_by_id_fkey" FOREIGN KEY ("updated_by_id") REFERENCES "users"("id") ON DELETE SET NULL, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "path_mapping_configs_remote_prefix_index" ON "path_mapping_configs" ("remote_prefix");
-- step 20260608120100 add_import_failure_fields_to_downloads sql
ALTER TABLE "downloads" ADD COLUMN "import_failure_reason" varchar(255), ADD COLUMN "import_reported_path" text;
-- step 20260609000001 create_plugin_logs sql
CREATE TABLE "plugin_logs" ("id" uuid, "plugin_config_id" uuid, CONSTRAINT "plugin_logs_plugin_config_id_fkey" FOREIGN KEY ("plugin_config_id") REFERENCES "plugin_configs"("id") ON DELETE CASCADE, "slug" varchar(255) NOT NULL, "invocation_id" varchar(255) NOT NULL, "source" varchar(255) NOT NULL, "level" varchar(255) NOT NULL, "message" text, "metadata" text, "test_run" boolean DEFAULT false NOT NULL, "inserted_at" timestamp NOT NULL, PRIMARY KEY ("id"));
CREATE INDEX "plugin_logs_slug_inserted_at_index" ON "plugin_logs" ("slug", "inserted_at");
CREATE INDEX "plugin_logs_invocation_id_index" ON "plugin_logs" ("invocation_id");
-- step 20260609000002 create_plugin_kv sql
CREATE TABLE "plugin_kv" ("id" uuid, "plugin_config_id" uuid NOT NULL, CONSTRAINT "plugin_kv_plugin_config_id_fkey" FOREIGN KEY ("plugin_config_id") REFERENCES "plugin_configs"("id") ON DELETE CASCADE, "plugin_slug" varchar(255) NOT NULL, "key" varchar(255) NOT NULL, "value" text, "inserted_at" timestamp NOT NULL, "updated_at" timestamp NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "plugin_kv_plugin_slug_key_index" ON "plugin_kv" ("plugin_slug", "key");
CREATE INDEX "plugin_kv_plugin_slug_index" ON "plugin_kv" ("plugin_slug");
-- step 20260609000003 create_plugin_user_connections sql
CREATE TABLE "plugin_user_connections" ("id" uuid, "plugin_config_id" uuid NOT NULL, CONSTRAINT "plugin_user_connections_plugin_config_id_fkey" FOREIGN KEY ("plugin_config_id") REFERENCES "plugin_configs"("id") ON DELETE CASCADE, "plugin_slug" varchar(255) NOT NULL, "user_id" uuid NOT NULL, CONSTRAINT "plugin_user_connections_user_id_fkey" FOREIGN KEY ("user_id") REFERENCES "users"("id") ON DELETE CASCADE, "status" varchar(255) DEFAULT 'connected' NOT NULL, "access_token" varchar(255), "external_user_id" varchar(255), "external_username" varchar(255), "meta" text, "inserted_at" timestamp NOT NULL, "updated_at" timestamp NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "plugin_user_connections_plugin_slug_user_id_index" ON "plugin_user_connections" ("plugin_slug", "user_id");
CREATE INDEX "plugin_user_connections_plugin_slug_index" ON "plugin_user_connections" ("plugin_slug");
CREATE INDEX "plugin_user_connections_user_id_index" ON "plugin_user_connections" ("user_id");
-- step 20260609000004 add_schedule_fields_to_plugin_configs sql
ALTER TABLE "plugin_configs" ADD COLUMN "last_scheduled_at" timestamp, ADD COLUMN "consecutive_schedule_failures" integer DEFAULT 0 NOT NULL;
-- step 20260616040800 add_stall_observation_fields_to_downloads sql
ALTER TABLE "downloads" ADD COLUMN "last_observed_at" timestamp, ADD COLUMN "stalled_since" timestamp;
-- step 20260616120000 widen_metadata_text_columns sql
ALTER TABLE media_items ALTER COLUMN title TYPE TEXT;
ALTER TABLE media_items ALTER COLUMN original_title TYPE TEXT;
ALTER TABLE episodes ALTER COLUMN title TYPE TEXT;
ALTER TABLE media_files ALTER COLUMN path TYPE TEXT;
ALTER TABLE media_files ALTER COLUMN relative_path TYPE TEXT;
ALTER TABLE media_files ALTER COLUMN last_analysis_error TYPE TEXT;
-- step 20260628000000 unify_quality_profiles rust
-- step 20260730000000 upgrade_oban_jobs_to_v14 sql
CREATE INDEX IF NOT EXISTS "oban_jobs_state_cancelled_at_index" ON "public"."oban_jobs" ("state", "cancelled_at");
CREATE INDEX IF NOT EXISTS "oban_jobs_state_discarded_at_index" ON "public"."oban_jobs" ("state", "discarded_at");
ALTER TYPE "public".oban_job_state ADD VALUE IF NOT EXISTS 'suspended' BEFORE 'scheduled';
COMMENT ON TABLE "public".oban_jobs IS '14';
-- step 20260730153426 make_scan_interval_opt_in sql
UPDATE library_paths SET scan_interval = NULL;
ALTER TABLE library_paths ALTER COLUMN scan_interval DROP DEFAULT;
-- step 20260730160558 drop_scan_interval_sqlite_default sql
-- step 20260730170000 add_quality_upgrade_fields sql
ALTER TABLE "quality_profiles" ADD COLUMN "upgrade_until_score" integer DEFAULT 85, ADD COLUMN "min_upgrade_margin" integer DEFAULT 5;
ALTER TABLE "media_items" ADD COLUMN "last_upgrade_check_at" timestamp(0);
ALTER TABLE "episodes" ADD COLUMN "last_upgrade_check_at" timestamp(0);
ALTER TABLE "media_files" ADD COLUMN "supersedes_media_file_id" uuid, ADD CONSTRAINT "media_files_supersedes_media_file_id_fkey" FOREIGN KEY ("supersedes_media_file_id") REFERENCES "media_files"("id") ON DELETE SET NULL;
CREATE INDEX "media_items_last_upgrade_check_at_index" ON "media_items" ("last_upgrade_check_at");
CREATE INDEX "episodes_last_upgrade_check_at_index" ON "episodes" ("last_upgrade_check_at");
CREATE INDEX "media_files_supersedes_media_file_id_index" ON "media_files" ("supersedes_media_file_id");
UPDATE quality_profiles
SET upgrade_until_score = CASE upgrade_until_quality
  WHEN '480p' THEN 40
  WHEN '576p' THEN 45
  WHEN '720p' THEN 60
  WHEN '1080p' THEN 85
  WHEN '2160p' THEN 95
  ELSE 85
END;
ALTER TABLE quality_profiles DROP COLUMN IF EXISTS upgrade_until_quality;
-- step 20260731000000 drop_unmatched_download_rows sql
DELETE FROM downloads WHERE match_status = 'unmatched';
-- step 20260731120000 mark_existing_trashed_files_as_missing rust
-- step 20260731130000 create_media_segments sql
CREATE TABLE "media_segments" ("id" uuid, "media_file_id" uuid NOT NULL, CONSTRAINT "media_segments_media_file_id_fkey" FOREIGN KEY ("media_file_id") REFERENCES "media_files"("id") ON DELETE CASCADE, "type" varchar(255) NOT NULL, "start_ms" integer NOT NULL, "end_ms" integer NOT NULL, "source" varchar(255) NOT NULL, "confidence" float NOT NULL, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE INDEX "media_segments_media_file_id_index" ON "media_segments" ("media_file_id");
CREATE UNIQUE INDEX "media_segments_media_file_id_type_index" ON "media_segments" ("media_file_id", "type");
-- step 20260731130100 add_segment_analysis_to_media_files sql
ALTER TABLE "media_files" ADD COLUMN "segment_analysis_state" varchar(255) DEFAULT 'pending' NOT NULL, ADD COLUMN "segments_analyzed_at" timestamp(0), ADD COLUMN "segment_analysis_attempts" integer DEFAULT 0 NOT NULL, ADD COLUMN "last_segment_analysis_error" text, ADD COLUMN "fingerprint_blob" varchar(255);
CREATE INDEX "media_files_segment_analysis_state_index" ON "media_files" ("segment_analysis_state");
-- step 20260804120000 clear_inflated_chapter_intro_segments sql
UPDATE media_files
SET segment_analysis_state = 'pending',
    segment_analysis_attempts = 0,
    last_segment_analysis_error = NULL,
    segments_analyzed_at = NULL
WHERE id IN (SELECT media_file_id FROM media_segments WHERE source = 'chapters' AND type = 'intro' AND (end_ms - start_ms) > 180000);
DELETE FROM media_segments WHERE source = 'chapters' AND type = 'intro' AND (end_ms - start_ms) > 180000;
-- step 20260804182323 backfill_excluded_sources rust
-- step 20260809202500 create_custom_formats sql
CREATE TABLE "custom_formats" ("id" uuid, "slug" varchar(255) NOT NULL, "name" varchar(255) NOT NULL, "description" varchar(255), "patterns" varchar(255)[] DEFAULT ARRAY[]::varchar[] NOT NULL, "overrides_builtin" boolean DEFAULT false NOT NULL, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "custom_formats_slug_index" ON "custom_formats" ("slug");
CREATE TABLE "quality_profile_custom_formats" ("id" uuid, "quality_profile_id" uuid NOT NULL, CONSTRAINT "quality_profile_custom_formats_quality_profile_id_fkey" FOREIGN KEY ("quality_profile_id") REFERENCES "quality_profiles"("id") ON DELETE CASCADE, "format_slug" varchar(255) NOT NULL, "score" integer DEFAULT 0 NOT NULL, "reject" boolean DEFAULT false NOT NULL, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "quality_profile_custom_formats_quality_profile_id_format_slug_index" ON "quality_profile_custom_formats" ("quality_profile_id", "format_slug");
CREATE INDEX "quality_profile_custom_formats_format_slug_index" ON "quality_profile_custom_formats" ("format_slug");
-- step 20260811100000 add_plex_connection_resilience sql
ALTER TABLE "media_server_configs" ADD COLUMN "machine_identifier" varchar(255), ADD COLUMN "connections" text, ADD COLUMN "server_access_token" varchar(255), ADD COLUMN "last_auth_error" varchar(255), ADD COLUMN "last_auth_error_at" timestamp(0);
CREATE INDEX "media_server_configs_machine_identifier_index" ON "media_server_configs" ("machine_identifier");
-- step 20260811105000 make_media_server_url_nullable rust
-- step 20260811110000 create_sync_runs sql
CREATE TABLE "sync_runs" ("id" uuid, "provider" varchar(255) NOT NULL, "provider_instance_id" varchar(255) NOT NULL, "user_id" uuid, CONSTRAINT "sync_runs_user_id_fkey" FOREIGN KEY ("user_id") REFERENCES "users"("id") ON DELETE CASCADE, "direction" varchar(255), "status" varchar(255) NOT NULL, "skip_reason" varchar(255), "started_at" timestamp(0), "finished_at" timestamp(0), "counts" text, "error" text, "inserted_at" timestamp NOT NULL, "updated_at" timestamp NOT NULL, PRIMARY KEY ("id"));
CREATE INDEX "sync_runs_provider_provider_instance_id_inserted_at_index" ON "sync_runs" ("provider", "provider_instance_id", "inserted_at");
CREATE INDEX "sync_runs_inserted_at_index" ON "sync_runs" ("inserted_at");
-- step 20260811120000 add_content_checked_at_to_downloads sql
ALTER TABLE "downloads" ADD COLUMN "content_checked_at" timestamp(0);
-- step 20260811120100 purge_false_auto_reject_blacklist sql
DELETE FROM release_blacklist
WHERE failure_reason = 'rejected_by_user'
  AND inserted_at >= '2026-08-07 00:00:00.000000';
-- step 20260811130000 remove_trakt_oban_jobs sql
DELETE FROM oban_jobs
WHERE worker LIKE 'Mydia.Jobs.Trakt%'
  AND state IN ('available', 'scheduled', 'retryable', 'executing');
-- step 20260811130001 create_watch_sync_tables sql
CREATE TABLE "remote_item_mappings" ("id" uuid, "provider" varchar(255) NOT NULL, "provider_instance_id" varchar(255) NOT NULL, "media_item_id" uuid, CONSTRAINT "remote_item_mappings_media_item_id_fkey" FOREIGN KEY ("media_item_id") REFERENCES "media_items"("id") ON DELETE CASCADE, "episode_id" uuid, CONSTRAINT "remote_item_mappings_episode_id_fkey" FOREIGN KEY ("episode_id") REFERENCES "episodes"("id") ON DELETE CASCADE, "remote_id" varchar(255) NOT NULL, "last_seen_at" timestamp(0), "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "remote_item_mappings_movie_index" ON "remote_item_mappings" ("provider", "provider_instance_id", "media_item_id");
CREATE UNIQUE INDEX "remote_item_mappings_episode_index" ON "remote_item_mappings" ("provider", "provider_instance_id", "episode_id");
CREATE INDEX "remote_item_mappings_provider_provider_instance_id_remote_id_index" ON "remote_item_mappings" ("provider", "provider_instance_id", "remote_id");
CREATE TABLE "watch_sync_states" ("id" uuid, "user_id" uuid NOT NULL, CONSTRAINT "watch_sync_states_user_id_fkey" FOREIGN KEY ("user_id") REFERENCES "users"("id") ON DELETE CASCADE, "provider" varchar(255) NOT NULL, "provider_instance_id" varchar(255) NOT NULL, "media_item_id" uuid, CONSTRAINT "watch_sync_states_media_item_id_fkey" FOREIGN KEY ("media_item_id") REFERENCES "media_items"("id") ON DELETE CASCADE, "episode_id" uuid, CONSTRAINT "watch_sync_states_episode_id_fkey" FOREIGN KEY ("episode_id") REFERENCES "episodes"("id") ON DELETE CASCADE, "synced_watched" boolean DEFAULT false NOT NULL, "synced_position_seconds" integer, "synced_at" timestamp(0), "remote_last_watched_at" timestamp(0), "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "watch_sync_states_movie_index" ON "watch_sync_states" ("user_id", "provider", "provider_instance_id", "media_item_id");
CREATE UNIQUE INDEX "watch_sync_states_episode_index" ON "watch_sync_states" ("user_id", "provider", "provider_instance_id", "episode_id");
-- step 20260811172639 add_library_path_to_media_items sql
ALTER TABLE "media_items" ADD COLUMN "library_path_id" uuid, ADD CONSTRAINT "media_items_library_path_id_fkey" FOREIGN KEY ("library_path_id") REFERENCES "library_paths"("id") ON DELETE SET NULL;
CREATE INDEX "media_items_library_path_id_index" ON "media_items" ("library_path_id");
-- step 20260811172941 add_default_flags_to_library_paths sql
ALTER TABLE "library_paths" ADD COLUMN "default_for_movies" boolean DEFAULT false NOT NULL, ADD COLUMN "default_for_series" boolean DEFAULT false NOT NULL;
CREATE UNIQUE INDEX "library_paths_single_default_for_movies" ON "library_paths" ("default_for_movies") WHERE default_for_movies = true;
CREATE UNIQUE INDEX "library_paths_single_default_for_series" ON "library_paths" ("default_for_series") WHERE default_for_series = true;
-- step 20260811173217 backfill_default_library_flags rust
-- step 20260811180000 create_media_server_user_links sql
CREATE TABLE "media_server_user_links" ("id" uuid, "media_server_config_id" uuid NOT NULL, CONSTRAINT "media_server_user_links_media_server_config_id_fkey" FOREIGN KEY ("media_server_config_id") REFERENCES "media_server_configs"("id") ON DELETE CASCADE, "user_id" uuid NOT NULL, CONSTRAINT "media_server_user_links_user_id_fkey" FOREIGN KEY ("user_id") REFERENCES "users"("id") ON DELETE CASCADE, "plex_account_id" varchar(255), "plex_username" varchar(255), "access_token" varchar(255), "enabled" boolean DEFAULT true NOT NULL, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "media_server_user_links_media_server_config_id_user_id_index" ON "media_server_user_links" ("media_server_config_id", "user_id");
CREATE INDEX "media_server_user_links_user_id_index" ON "media_server_user_links" ("user_id");
-- step 20260811190000 add_connections_refreshed_at sql
ALTER TABLE "media_server_configs" ADD COLUMN "connections_refreshed_at" timestamp(0);
-- step 20260812000000 add_active_link_to_cardigann_definitions sql
ALTER TABLE "cardigann_definitions" ADD COLUMN "active_link" varchar(255), ADD COLUMN "link_status" text;
-- step 20260812120000 generalize_media_server_user_links sql
ALTER TABLE "media_server_user_links" RENAME "plex_account_id" TO "remote_user_id";
ALTER TABLE "media_server_user_links" RENAME "plex_username" TO "remote_username";
-- step 20260812150000 unique_remote_account_per_media_server sql
DELETE FROM media_server_user_links
WHERE remote_user_id IS NOT NULL
  AND EXISTS (
    SELECT 1
    FROM media_server_user_links older
    WHERE older.media_server_config_id = media_server_user_links.media_server_config_id
      AND older.remote_user_id = media_server_user_links.remote_user_id
      AND (older.inserted_at < media_server_user_links.inserted_at
           OR (older.inserted_at = media_server_user_links.inserted_at
               AND older.user_id < media_server_user_links.user_id))
  );
CREATE UNIQUE INDEX "media_server_user_links_config_remote_user_index" ON "media_server_user_links" ("media_server_config_id", "remote_user_id") WHERE remote_user_id IS NOT NULL;
-- step 20260812170000 backfill_plex_links_seeded_at rust
-- step 20260812180000 replace_subtitle_providers_with_configs sql
DROP TABLE IF EXISTS "subtitle_providers";
CREATE TABLE "subtitle_provider_configs" ("id" uuid, "name" varchar(255) NOT NULL, "type" varchar(255) NOT NULL, "enabled" boolean DEFAULT true NOT NULL, "priority" integer DEFAULT 0 NOT NULL, "username" varchar(255), "password" varchar(255), "api_key" varchar(255), "env_name" varchar(255), "connection_settings" text, "quota_remaining" integer, "quota_total" integer, "quota_reset_at" timestamp(0), "vip_status" boolean DEFAULT false NOT NULL, "updated_by_id" uuid, CONSTRAINT "subtitle_provider_configs_updated_by_id_fkey" FOREIGN KEY ("updated_by_id") REFERENCES "users"("id") ON DELETE SET NULL, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "subtitle_provider_configs_name_index" ON "subtitle_provider_configs" ("name");
CREATE INDEX "subtitle_provider_configs_enabled_priority_index" ON "subtitle_provider_configs" ("enabled", "priority");
-- step 20260812190000 scope_subtitle_hash_uniqueness_to_media_file sql
DROP INDEX IF EXISTS "subtitles_subtitle_hash_index";
CREATE UNIQUE INDEX "subtitles_media_file_id_subtitle_hash_index" ON "subtitles" ("media_file_id", "subtitle_hash");
-- step 20260813120000 add_monitor_new_seasons_to_media_items sql
ALTER TABLE "media_items" ADD COLUMN "monitor_new_seasons" varchar(255) DEFAULT 'all';
UPDATE media_items SET monitor_new_seasons = 'all';
UPDATE media_items SET monitor_new_seasons = 'none' WHERE monitoring_preset = 'none';
-- step 20260813130000 drop_monitoring_preset_from_media_items sql
ALTER TABLE "media_items" DROP COLUMN "monitoring_preset";
-- step 20260813140000 widen_byte_size_columns_to_bigint sql
ALTER TABLE transcode_jobs ALTER COLUMN file_size TYPE bigint;
ALTER TABLE downloads ALTER COLUMN last_known_bytes TYPE bigint;
-- step 20260813160000 create_audio_language_preferences sql
CREATE TABLE "audio_language_preferences" ("id" uuid, "user_id" uuid NOT NULL, CONSTRAINT "audio_language_preferences_user_id_fkey" FOREIGN KEY ("user_id") REFERENCES "users"("id") ON DELETE CASCADE, "media_item_id" uuid NOT NULL, CONSTRAINT "audio_language_preferences_media_item_id_fkey" FOREIGN KEY ("media_item_id") REFERENCES "media_items"("id") ON DELETE CASCADE, "language" text NOT NULL, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "audio_language_preferences_user_id_media_item_id_index" ON "audio_language_preferences" ("user_id", "media_item_id");
-- step 20260813215500 widen_all_varchar_columns_to_text rust
-- step 20260815094137 create_media_file_match_candidates sql
CREATE TABLE "media_file_match_candidates" ("id" uuid, "media_file_id" uuid NOT NULL, CONSTRAINT "media_file_match_candidates_media_file_id_fkey" FOREIGN KEY ("media_file_id") REFERENCES "media_files"("id") ON DELETE CASCADE, "rank" integer DEFAULT 0 NOT NULL, "provider_type" text, "provider_id" text, "title" text, "year" integer, "media_type" text, "confidence" float, "parsed_info" text, "attempts" integer DEFAULT 0 NOT NULL, "last_error" text, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE INDEX "media_file_match_candidates_media_file_id_index" ON "media_file_match_candidates" ("media_file_id");
CREATE UNIQUE INDEX "media_file_match_candidates_media_file_id_rank_index" ON "media_file_match_candidates" ("media_file_id", "rank");
-- step 20260815094512 create_import_runs sql
CREATE TABLE "import_runs" ("id" uuid, "library_path_id" uuid NOT NULL, CONSTRAINT "import_runs_library_path_id_fkey" FOREIGN KEY ("library_path_id") REFERENCES "library_paths"("id") ON DELETE CASCADE, "user_id" uuid, CONSTRAINT "import_runs_user_id_fkey" FOREIGN KEY ("user_id") REFERENCES "users"("id") ON DELETE SET NULL, "mode" text DEFAULT 'review' NOT NULL, "status" text DEFAULT 'running' NOT NULL, "phase" text DEFAULT 'scanning' NOT NULL, "files_discovered" integer DEFAULT 0 NOT NULL, "files_matched" integer DEFAULT 0 NOT NULL, "files_linked" integer DEFAULT 0 NOT NULL, "current_file" text, "error" text, "started_at" timestamp(0), "finished_at" timestamp(0), "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE INDEX "import_runs_library_path_id_index" ON "import_runs" ("library_path_id");
CREATE UNIQUE INDEX "import_runs_one_active_per_library_path" ON "import_runs" ("library_path_id") WHERE status IN ('running', 'stopping');
-- step 20260815143726 drop_import_sessions sql
DROP TABLE "import_sessions";
-- step 20260815221245 archive_and_drop_mba_tables rust
-- step 20260815234517 remove_music_oban_jobs sql
DELETE FROM oban_jobs
WHERE worker = 'Mydia.Jobs.FetchAlbumCover'
  AND state IN ('available', 'scheduled', 'retryable', 'executing');
-- step 20260817143012 create_import_groups sql
CREATE TABLE "import_groups" ("id" uuid, "library_path_id" uuid NOT NULL, CONSTRAINT "import_groups_library_path_id_fkey" FOREIGN KEY ("library_path_id") REFERENCES "library_paths"("id") ON DELETE CASCADE, "import_run_id" uuid, CONSTRAINT "import_groups_import_run_id_fkey" FOREIGN KEY ("import_run_id") REFERENCES "import_runs"("id") ON DELETE SET NULL, "anchor_path" text NOT NULL, "cluster_key" text NOT NULL, "display_title" text, "file_count" integer DEFAULT 0 NOT NULL, "unresolved_count" integer DEFAULT 0 NOT NULL, "numbered_count" integer DEFAULT 0 NOT NULL, "media_type" text, "provider_type" text, "provider_id" text, "suggested_title" text, "suggested_year" integer, "min_confidence" float, "evidence" text, "season_span" text, "status" text DEFAULT 'pending' NOT NULL, "decided_at" timestamp(0), "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "import_groups_library_path_id_cluster_key_index" ON "import_groups" ("library_path_id", "cluster_key");
CREATE INDEX "import_groups_library_path_id_status_file_count_index" ON "import_groups" ("library_path_id", "status", "file_count");
CREATE INDEX "import_groups_library_path_id_status_min_confidence_index" ON "import_groups" ("library_path_id", "status", "min_confidence");
-- step 20260817143147 add_import_group_id_to_media_files sql
ALTER TABLE "media_files" ADD COLUMN "import_group_id" uuid, ADD CONSTRAINT "media_files_import_group_id_fkey" FOREIGN KEY ("import_group_id") REFERENCES "import_groups"("id") ON DELETE SET NULL;
CREATE INDEX "media_files_import_group_id_index" ON "media_files" ("import_group_id");
-- step 20260817143311 add_next_retry_at_to_match_candidates sql
ALTER TABLE "media_file_match_candidates" ADD COLUMN "next_retry_at" timestamp(0);
CREATE INDEX "media_file_match_candidates_next_retry_at_index" ON "media_file_match_candidates" ("next_retry_at");
-- step 20260817143452 add_import_scale_indexes sql
CREATE INDEX "media_files_library_path_id_relative_path_index" ON "media_files" ("library_path_id", "relative_path");
CREATE INDEX "media_files_unresolved_idx" ON "media_files" ("library_path_id") WHERE media_item_id IS NULL AND episode_id IS NULL AND trashed_at IS NULL;
CREATE INDEX "media_file_match_candidates_provider_id_index" ON "media_file_match_candidates" ("provider_id");
CREATE INDEX "media_file_match_candidates_media_file_id_rank_confidence_index" ON "media_file_match_candidates" ("media_file_id", "rank", "confidence");
CREATE INDEX "import_groups_library_path_id_status_file_count_id_index" ON "import_groups" ("library_path_id", "status", "file_count", "id");
CREATE INDEX "import_groups_library_path_id_status_provider_id_index" ON "import_groups" ("library_path_id", "status", "provider_id");
-- step 20260817143638 backfill_import_groups rust
-- step 20260817161500 add_absolute_numbers_to_episodes sql
ALTER TABLE "episodes" ADD COLUMN "absolute_number" integer, ADD COLUMN "provider_episode_id" text;
CREATE INDEX "episodes_media_item_id_absolute_number_index" ON "episodes" ("media_item_id", "absolute_number");
CREATE UNIQUE INDEX "episodes_media_item_id_provider_episode_id_index" ON "episodes" ("media_item_id", "provider_episode_id") WHERE provider_episode_id IS NOT NULL;
-- step 20260817163000 add_season_order_to_media_items sql
ALTER TABLE "media_items" ADD COLUMN "season_order" text;
-- step 20260819142737 drop_unused_absolute_number_index sql
DROP INDEX "episodes_media_item_id_absolute_number_index";
-- step 20260819154217 create_continue_watching_dismissals sql
CREATE TABLE "continue_watching_dismissals" ("id" uuid, "user_id" uuid NOT NULL, CONSTRAINT "continue_watching_dismissals_user_id_fkey" FOREIGN KEY ("user_id") REFERENCES "users"("id") ON DELETE CASCADE, "media_item_id" uuid NOT NULL, CONSTRAINT "continue_watching_dismissals_media_item_id_fkey" FOREIGN KEY ("media_item_id") REFERENCES "media_items"("id") ON DELETE CASCADE, "dismissed_at" timestamp(0) NOT NULL, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "continue_watching_dismissals_user_id_media_item_id_index" ON "continue_watching_dismissals" ("user_id", "media_item_id");
-- step 20260819171204 remove_noise_keypair_columns sql
DROP INDEX IF EXISTS "remote_devices_device_static_public_key_index";
ALTER TABLE "remote_devices" DROP COLUMN "device_static_public_key";
ALTER TABLE "remote_access_config" DROP COLUMN "static_public_key", DROP COLUMN "static_private_key_encrypted", DROP COLUMN "relay_token";
-- step 20260819171533 enable_remote_access_for_existing_installs sql
UPDATE remote_access_config SET enabled = TRUE;
-- step 20260819183042 add_lookup_key_to_pairing_claims sql
ALTER TABLE "pairing_claims" ADD COLUMN "lookup_key" text;
CREATE INDEX "pairing_claims_lookup_key_index" ON "pairing_claims" ("lookup_key");
-- step 20260820143712 add_node_id_to_remote_devices sql
ALTER TABLE "remote_devices" ADD COLUMN "node_id" text;
CREATE INDEX "remote_devices_node_id_index" ON "remote_devices" ("node_id");
-- step 20260822151843 add_external_torrents_to_download_client_configs sql
ALTER TABLE "download_client_configs" ADD COLUMN "external_torrents" text DEFAULT 'auto' NOT NULL;
-- step 20260823032730 canonicalize_hdr_format sql
ALTER TABLE "media_files" ADD COLUMN "dolby_vision_profile" integer, ADD COLUMN "dolby_vision_bl_compat_id" integer, ADD COLUMN "hdr_backfilled_at" timestamp(0);
UPDATE media_files SET hdr_format = 'hdr10_plus' WHERE hdr_format = 'HDR10+';
UPDATE media_files SET hdr_format = 'hlg' WHERE hdr_format = 'HLG';
UPDATE media_files SET hdr_format = 'hdr10'
WHERE hdr_format IN ('HDR10', 'HDR', 'Dolby Vision');
UPDATE media_files SET hdr_format = NULL
WHERE hdr_format IS NOT NULL
  AND hdr_format NOT IN ('hdr10', 'hdr10_plus', 'hlg');
-- step 20260824141207 add_content_rating_age_to_media_items sql
ALTER TABLE "media_items" ADD COLUMN "content_rating_age" integer;
CREATE INDEX "media_items_content_rating_age_index" ON "media_items" ("content_rating_age");
-- step 20260824142931 create_user_access_restrictions sql
CREATE TABLE "user_access_restrictions" ("id" uuid, "user_id" uuid NOT NULL, CONSTRAINT "user_access_restrictions_user_id_fkey" FOREIGN KEY ("user_id") REFERENCES "users"("id") ON DELETE CASCADE, "allowed_categories" text[], "max_content_age" integer, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "user_access_restrictions_user_id_index" ON "user_access_restrictions" ("user_id");
-- step 20260825001815 add_poster_path_to_media_requests sql
ALTER TABLE "media_requests" ADD COLUMN "poster_path" text;
-- step 20260826201450 create_subtitle_track_settings sql
CREATE TABLE "subtitle_track_settings" ("id" uuid, "media_file_id" uuid NOT NULL, CONSTRAINT "subtitle_track_settings_media_file_id_fkey" FOREIGN KEY ("media_file_id") REFERENCES "media_files"("id") ON DELETE CASCADE, "track_ref" text NOT NULL, "offset_ms" integer DEFAULT 0 NOT NULL, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "subtitle_track_settings_media_file_id_track_ref_index" ON "subtitle_track_settings" ("media_file_id", "track_ref");
CREATE INDEX "subtitle_track_settings_media_file_id_index" ON "subtitle_track_settings" ("media_file_id");
ALTER TABLE "subtitles" ADD COLUMN "origin" text DEFAULT 'provider' NOT NULL, ADD COLUMN "forced" boolean DEFAULT false NOT NULL;
INSERT INTO subtitle_track_settings (id, media_file_id, track_ref, offset_ms, inserted_at, updated_at)
SELECT gen_random_uuid(), media_file_id, id, sync_offset, NOW() AT TIME ZONE 'utc', NOW() AT TIME ZONE 'utc'
FROM subtitles
WHERE sync_offset IS NOT NULL AND sync_offset <> 0;
ALTER TABLE "subtitles" DROP COLUMN "sync_offset";
-- step 20260827151000 add_resync_state_to_subtitle_track_settings sql
ALTER TABLE "subtitle_track_settings" ADD COLUMN "resync_state" text, ADD COLUMN "resync_score" float, ADD COLUMN "resync_at" timestamp(0);
-- step 20260828174312 add_extra_classification_to_media_files sql
ALTER TABLE "media_files" ADD COLUMN "extra_kind" text, ADD COLUMN "extra_source" text, ADD COLUMN "extra_checked_at" timestamp(0);
-- step 20260830143721 split_import_candidates_from_media_files rust
-- step 20260901120000 add_sidebar_sections_to_collections sql
ALTER TABLE "collections" ADD COLUMN "pinned_position" integer, ADD COLUMN "sidebar_icon" text, ADD COLUMN "exclusive" boolean DEFAULT false NOT NULL;
CREATE INDEX "collections_user_id_pinned_position_index" ON "collections" ("user_id", "pinned_position");
-- step 20260901145004 add_queue_markers_to_import_candidates sql
ALTER TABLE "import_candidates" ADD COLUMN "queued_op" text, ADD COLUMN "queued_at" timestamp(0), ADD COLUMN "queue_error" text;
CREATE INDEX "import_candidates_queued_op_index" ON "import_candidates" ("library_path_id", "queued_op") WHERE queued_op IS NOT NULL;
-- step 20260901173000 add_client_device_id_to_remote_devices sql
ALTER TABLE "remote_devices" ADD COLUMN "client_device_id" text;
CREATE UNIQUE INDEX "remote_devices_user_id_client_device_id_index" ON "remote_devices" ("user_id", "client_device_id");
-- step 20260901234336 fold_duplicate_media_files_and_enforce_path_uniqueness rust
-- step 20260902104517 add_trashed_reason_to_media_files sql
ALTER TABLE "media_files" ADD COLUMN "trashed_reason" text;
-- step 20260902200319 create_media_file_episodes sql
CREATE TABLE "media_file_episodes" ("id" uuid, "media_file_id" uuid NOT NULL, CONSTRAINT "media_file_episodes_media_file_id_fkey" FOREIGN KEY ("media_file_id") REFERENCES "media_files"("id") ON DELETE CASCADE, "episode_id" uuid NOT NULL, CONSTRAINT "media_file_episodes_episode_id_fkey" FOREIGN KEY ("episode_id") REFERENCES "episodes"("id") ON DELETE CASCADE, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "media_file_episodes_media_file_id_episode_id_index" ON "media_file_episodes" ("media_file_id", "episode_id");
CREATE INDEX "media_file_episodes_episode_id_index" ON "media_file_episodes" ("episode_id");
INSERT INTO media_file_episodes (id, media_file_id, episode_id, inserted_at, updated_at)
SELECT
  gen_random_uuid(),
  mf.id,
  mf.episode_id,
  NOW(),
  NOW()
FROM media_files mf
WHERE mf.episode_id IS NOT NULL;
-- step 20260902200320 relink_existing_multi_episode_files rust
-- step 20260905143000 add_username_source_to_users sql
ALTER TABLE "users" ADD COLUMN "username_source" text;
-- step 20260905143001 backfill_usernames rust
-- step 20260905143012 scope_provider_id_uniqueness_by_type sql
DROP INDEX IF EXISTS "media_items_tmdb_id_index";
DROP INDEX IF EXISTS "media_items_tvdb_id_index";
CREATE UNIQUE INDEX "media_items_type_tmdb_id_index" ON "media_items" ("type", "tmdb_id") WHERE tmdb_id IS NOT NULL;
CREATE UNIQUE INDEX "media_items_type_tvdb_id_index" ON "media_items" ("type", "tvdb_id") WHERE tvdb_id IS NOT NULL;
-- step 20260905173317 index_media_requests_by_type_and_provider_id sql
CREATE INDEX "media_requests_type_tmdb_id_status_index" ON "media_requests" ("media_type", "tmdb_id", "status");
CREATE INDEX "media_requests_type_tvdb_id_status_index" ON "media_requests" ("media_type", "tvdb_id", "status");
-- step 20260906003007 drop_legacy_media_items_tmdb_inline_unique rust
-- step 20260910183841 add_returned_at_to_import_candidates sql
ALTER TABLE "import_candidates" ADD COLUMN "returned_at" timestamp(0);
-- step 20260911131949 move_remote_access_enabled_to_config_settings rust
-- step 20260912203657 create_media_item_revisions sql
CREATE TABLE media_item_revisions (
  revision BIGINT GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY,
  media_item_id UUID NOT NULL UNIQUE,
  deleted BOOLEAN NOT NULL DEFAULT FALSE,
  changed_at TIMESTAMP(6) WITHOUT TIME ZONE NOT NULL DEFAULT timezone('UTC', clock_timestamp())
);
CREATE TABLE library_revision_clock (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  last_processed_date DATE NOT NULL
);
CREATE FUNCTION mydia_mark_media_item_changed(
  p_media_item_id uuid, p_deleted boolean DEFAULT false
) RETURNS void
LANGUAGE plpgsql AS $$
BEGIN
  IF p_media_item_id IS NULL THEN
    RETURN;
  END IF;

  PERFORM mydia_library_revision_apply(
    p_media_item_id,
    nextval(pg_get_serial_sequence('media_item_revisions', 'revision')::regclass),
    p_deleted
  );
END
$$;
CREATE FUNCTION mydia_library_revision_apply(
  p_media_item_id uuid, p_revision bigint, p_deleted boolean
) RETURNS void
LANGUAGE sql AS $$
INSERT INTO media_item_revisions (revision, media_item_id, deleted, changed_at)
VALUES (p_revision, p_media_item_id, p_deleted, timezone('UTC', clock_timestamp()))
ON CONFLICT (media_item_id) DO UPDATE
SET revision = EXCLUDED.revision,
    deleted = EXCLUDED.deleted,
    changed_at = EXCLUDED.changed_at
WHERE media_item_revisions.revision < EXCLUDED.revision
$$;
CREATE FUNCTION mydia_library_revision_mark_live(p_media_item_id uuid)
RETURNS void
LANGUAGE plpgsql AS $$
BEGIN
  IF p_media_item_id IS NOT NULL
     AND EXISTS (SELECT 1 FROM media_items WHERE id = p_media_item_id) THEN
    PERFORM mydia_mark_media_item_changed(p_media_item_id, false);
  END IF;
END
$$;
CREATE FUNCTION mydia_library_revision_mark_episode_owner(p_episode_id uuid)
RETURNS void
LANGUAGE plpgsql AS $$
BEGIN
  IF p_episode_id IS NOT NULL THEN
    PERFORM mydia_library_revision_mark_live(
      (SELECT e.media_item_id FROM episodes e WHERE e.id = p_episode_id)
    );
  END IF;
END
$$;
CREATE FUNCTION mydia_library_revision_mark_download(
  p_media_item_id uuid, p_episode_id uuid
) RETURNS void
LANGUAGE plpgsql AS $$
BEGIN
  PERFORM mydia_library_revision_mark_live(p_media_item_id);
  PERFORM mydia_library_revision_mark_episode_owner(p_episode_id);
END
$$;
CREATE FUNCTION mydia_library_revision_mark_file(
  p_media_file_id uuid, p_media_item_id uuid, p_episode_id uuid
) RETURNS void
LANGUAGE plpgsql AS $$
DECLARE
  v_owner uuid;
BEGIN
  FOR v_owner IN
    SELECT m.id FROM media_items m WHERE m.id = p_media_item_id
    UNION
    SELECT e.media_item_id
    FROM episodes e JOIN media_items m ON m.id = e.media_item_id
    WHERE e.id = p_episode_id
    UNION
    SELECT e.media_item_id
    FROM media_file_episodes mfe
    JOIN episodes e ON e.id = mfe.episode_id
    JOIN media_items m ON m.id = e.media_item_id
    WHERE mfe.media_file_id = p_media_file_id
  LOOP
    PERFORM mydia_mark_media_item_changed(v_owner, false);
  END LOOP;
END
$$;
CREATE FUNCTION mydia_library_revision_mark_profile_items(p_profile_id uuid)
RETURNS void
LANGUAGE plpgsql AS $$
DECLARE
  v_item uuid;
BEGIN
  IF p_profile_id IS NULL THEN
    RETURN;
  END IF;

  FOR v_item IN SELECT id FROM media_items WHERE quality_profile_id = p_profile_id LOOP
    PERFORM mydia_mark_media_item_changed(v_item, false);
  END LOOP;
END
$$;
CREATE FUNCTION mydia_library_revision_media_items_insert() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
PERFORM mydia_mark_media_item_changed(NEW.id, false);
  RETURN NULL;
END
$$;
CREATE TRIGGER mydia_library_revision_media_items_insert
AFTER INSERT ON media_items FOR EACH ROW EXECUTE FUNCTION mydia_library_revision_media_items_insert();
CREATE FUNCTION mydia_library_revision_media_items_update() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
PERFORM mydia_mark_media_item_changed(NEW.id, false);
  RETURN NULL;
END
$$;
CREATE TRIGGER mydia_library_revision_media_items_update
AFTER UPDATE ON media_items FOR EACH ROW EXECUTE FUNCTION mydia_library_revision_media_items_update();
CREATE FUNCTION mydia_library_revision_media_items_delete() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
PERFORM mydia_mark_media_item_changed(OLD.id, true);
  RETURN NULL;
END
$$;
CREATE TRIGGER mydia_library_revision_media_items_delete
AFTER DELETE ON media_items FOR EACH ROW EXECUTE FUNCTION mydia_library_revision_media_items_delete();
CREATE FUNCTION mydia_library_revision_episodes_insert() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
PERFORM mydia_library_revision_mark_live(NEW.media_item_id);
  RETURN NULL;
END
$$;
CREATE TRIGGER mydia_library_revision_episodes_insert
AFTER INSERT ON episodes FOR EACH ROW EXECUTE FUNCTION mydia_library_revision_episodes_insert();
CREATE FUNCTION mydia_library_revision_episodes_update() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
  PERFORM mydia_library_revision_mark_live(NEW.media_item_id);

  IF NEW.media_item_id IS DISTINCT FROM OLD.media_item_id THEN
    PERFORM mydia_library_revision_mark_live(OLD.media_item_id);
  END IF;

  RETURN NULL;
END
$$;
CREATE TRIGGER mydia_library_revision_episodes_update
AFTER UPDATE OF media_item_id, season_number, episode_number, title, air_date, monitored, provider_episode_id, metadata ON episodes FOR EACH ROW WHEN (OLD.media_item_id IS DISTINCT FROM NEW.media_item_id OR OLD.season_number IS DISTINCT FROM NEW.season_number OR OLD.episode_number IS DISTINCT FROM NEW.episode_number OR OLD.title IS DISTINCT FROM NEW.title OR OLD.air_date IS DISTINCT FROM NEW.air_date OR OLD.monitored IS DISTINCT FROM NEW.monitored OR OLD.provider_episode_id IS DISTINCT FROM NEW.provider_episode_id OR OLD.metadata IS DISTINCT FROM NEW.metadata)EXECUTE FUNCTION mydia_library_revision_episodes_update();
CREATE FUNCTION mydia_library_revision_episodes_delete() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
PERFORM mydia_library_revision_mark_live(OLD.media_item_id);
  RETURN NULL;
END
$$;
CREATE TRIGGER mydia_library_revision_episodes_delete
AFTER DELETE ON episodes FOR EACH ROW EXECUTE FUNCTION mydia_library_revision_episodes_delete();
CREATE FUNCTION mydia_library_revision_media_files_insert() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
PERFORM mydia_library_revision_mark_file(NEW.id, NEW.media_item_id, NEW.episode_id);
  RETURN NULL;
END
$$;
CREATE TRIGGER mydia_library_revision_media_files_insert
AFTER INSERT ON media_files FOR EACH ROW EXECUTE FUNCTION mydia_library_revision_media_files_insert();
CREATE FUNCTION mydia_library_revision_media_files_update() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
  PERFORM mydia_library_revision_mark_file(NEW.id, NEW.media_item_id, NEW.episode_id);

  IF NEW.media_item_id IS DISTINCT FROM OLD.media_item_id
     OR NEW.episode_id IS DISTINCT FROM OLD.episode_id THEN
    PERFORM mydia_library_revision_mark_file(OLD.id, OLD.media_item_id, OLD.episode_id);
  END IF;

  RETURN NULL;
END
$$;
CREATE TRIGGER mydia_library_revision_media_files_update
AFTER UPDATE OF media_item_id, episode_id, trashed_at, extra_kind ON media_files FOR EACH ROW WHEN (OLD.media_item_id IS DISTINCT FROM NEW.media_item_id OR OLD.episode_id IS DISTINCT FROM NEW.episode_id OR OLD.trashed_at IS DISTINCT FROM NEW.trashed_at OR OLD.extra_kind IS DISTINCT FROM NEW.extra_kind)EXECUTE FUNCTION mydia_library_revision_media_files_update();
CREATE FUNCTION mydia_library_revision_media_files_delete() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
PERFORM mydia_library_revision_mark_file(OLD.id, OLD.media_item_id, OLD.episode_id);
  RETURN NULL;
END
$$;
CREATE TRIGGER mydia_library_revision_media_files_delete
AFTER DELETE ON media_files FOR EACH ROW EXECUTE FUNCTION mydia_library_revision_media_files_delete();
CREATE FUNCTION mydia_library_revision_media_file_episodes_insert() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
  PERFORM mydia_library_revision_mark_file(
    NEW.media_file_id,
    (SELECT mf.media_item_id FROM media_files mf WHERE mf.id = NEW.media_file_id),
    (SELECT mf.episode_id FROM media_files mf WHERE mf.id = NEW.media_file_id)
  );

  PERFORM mydia_library_revision_mark_episode_owner(NEW.episode_id);

  RETURN NULL;
END
$$;
CREATE TRIGGER mydia_library_revision_media_file_episodes_insert
AFTER INSERT ON media_file_episodes FOR EACH ROW EXECUTE FUNCTION mydia_library_revision_media_file_episodes_insert();
CREATE FUNCTION mydia_library_revision_media_file_episodes_delete() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
  PERFORM mydia_library_revision_mark_file(
    OLD.media_file_id,
    (SELECT mf.media_item_id FROM media_files mf WHERE mf.id = OLD.media_file_id),
    (SELECT mf.episode_id FROM media_files mf WHERE mf.id = OLD.media_file_id)
  );

  PERFORM mydia_library_revision_mark_episode_owner(OLD.episode_id);

  RETURN NULL;
END
$$;
CREATE TRIGGER mydia_library_revision_media_file_episodes_delete
AFTER DELETE ON media_file_episodes FOR EACH ROW EXECUTE FUNCTION mydia_library_revision_media_file_episodes_delete();
CREATE FUNCTION mydia_library_revision_downloads_insert() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
PERFORM mydia_library_revision_mark_download(NEW.media_item_id, NEW.episode_id);
  RETURN NULL;
END
$$;
CREATE TRIGGER mydia_library_revision_downloads_insert
AFTER INSERT ON downloads FOR EACH ROW EXECUTE FUNCTION mydia_library_revision_downloads_insert();
CREATE FUNCTION mydia_library_revision_downloads_update() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
  PERFORM mydia_library_revision_mark_download(NEW.media_item_id, NEW.episode_id);
  PERFORM mydia_library_revision_mark_download(OLD.media_item_id, OLD.episode_id);

  RETURN NULL;
END
$$;
CREATE TRIGGER mydia_library_revision_downloads_update
AFTER UPDATE OF media_item_id, episode_id, completed_at, error_message ON downloads FOR EACH ROW WHEN (OLD.media_item_id IS DISTINCT FROM NEW.media_item_id OR OLD.episode_id IS DISTINCT FROM NEW.episode_id OR OLD.completed_at IS DISTINCT FROM NEW.completed_at OR OLD.error_message IS DISTINCT FROM NEW.error_message)EXECUTE FUNCTION mydia_library_revision_downloads_update();
CREATE FUNCTION mydia_library_revision_downloads_delete() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
PERFORM mydia_library_revision_mark_download(OLD.media_item_id, OLD.episode_id);
  RETURN NULL;
END
$$;
CREATE TRIGGER mydia_library_revision_downloads_delete
AFTER DELETE ON downloads FOR EACH ROW EXECUTE FUNCTION mydia_library_revision_downloads_delete();
CREATE FUNCTION mydia_library_revision_quality_profiles_update() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
PERFORM mydia_library_revision_mark_profile_items(NEW.id);
  RETURN NULL;
END
$$;
CREATE TRIGGER mydia_library_revision_quality_profiles_update
AFTER UPDATE OF name ON quality_profiles FOR EACH ROW WHEN (OLD.name IS DISTINCT FROM NEW.name)EXECUTE FUNCTION mydia_library_revision_quality_profiles_update();
CREATE FUNCTION mydia_library_revision_quality_profiles_delete() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
PERFORM mydia_library_revision_mark_profile_items(OLD.id);
  RETURN OLD;
END
$$;
CREATE TRIGGER mydia_library_revision_quality_profiles_delete
BEFORE DELETE ON quality_profiles FOR EACH ROW EXECUTE FUNCTION mydia_library_revision_quality_profiles_delete();
INSERT INTO media_item_revisions (media_item_id, deleted, changed_at)
SELECT id, FALSE, timezone('UTC', now()) FROM media_items;
INSERT INTO library_revision_clock (id, last_processed_date) VALUES (1, (now() AT TIME ZONE 'UTC')::date);
-- step 20260912205942 rename_nzbhydra2_indexer_type_to_newznab sql
UPDATE indexer_configs SET type = 'newznab' WHERE type = 'nzbhydra2';
-- step 20260912232615 add_client_removed_at_to_downloads sql
ALTER TABLE "downloads" ADD COLUMN "client_removed_at" timestamp(0);
-- step 20260914202511 make_media_files_trashed_at_index_partial sql
DROP INDEX IF EXISTS "media_files_trashed_at_index";
CREATE INDEX "media_files_trashed_at_index" ON "media_files" ("trashed_at") WHERE NOT (trashed_at IS NULL);
-- step 20260915010335 add_audio_languages_to_media_items sql
ALTER TABLE "media_items" ADD COLUMN "audio_languages" text[];
-- step 20260915013905 create_perf_rollups sql
CREATE TABLE "perf_rollups" ("id" uuid, "hour" timestamp(0) NOT NULL, "boot_id" text NOT NULL, "metric" text NOT NULL, "tags" text NOT NULL, "count" integer NOT NULL, "sum_us" bigint NOT NULL, "buckets" text NOT NULL, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "perf_rollups_hour_boot_id_metric_tags_index" ON "perf_rollups" ("hour", "boot_id", "metric", "tags");
-- step 20260915030611 add_last_language_check_at sql
ALTER TABLE "media_items" ADD COLUMN "last_language_check_at" timestamp(0);
ALTER TABLE "episodes" ADD COLUMN "last_language_check_at" timestamp(0);
CREATE INDEX "media_items_last_language_check_at_index" ON "media_items" ("last_language_check_at");
CREATE INDEX "episodes_last_language_check_at_index" ON "episodes" ("last_language_check_at");
-- step 20260915040110 replace_audio_languages_with_download_audio_language sql
ALTER TABLE "media_items" ADD COLUMN "download_audio_language" text;
UPDATE media_items SET download_audio_language = audio_languages[1]
WHERE audio_languages IS NOT NULL;
ALTER TABLE "media_items" DROP COLUMN "audio_languages";
-- step 20260915145012 add_removal_state_to_downloads sql
ALTER TABLE "downloads" ADD COLUMN "removal_requested_at" timestamp(0), ADD COLUMN "removal_kind" text, ADD COLUMN "removal_delete_files" boolean DEFAULT false NOT NULL, ADD COLUMN "removal_error" text;
-- step 20260920043400 create_subtitle_language_preferences sql
CREATE TABLE "subtitle_language_preferences" ("id" uuid, "user_id" uuid NOT NULL, CONSTRAINT "subtitle_language_preferences_user_id_fkey" FOREIGN KEY ("user_id") REFERENCES "users"("id") ON DELETE CASCADE, "media_item_id" uuid NOT NULL, CONSTRAINT "subtitle_language_preferences_media_item_id_fkey" FOREIGN KEY ("media_item_id") REFERENCES "media_items"("id") ON DELETE CASCADE, "mode" text NOT NULL, "language" text, "forced" boolean DEFAULT false NOT NULL, "hearing_impaired" boolean DEFAULT false NOT NULL, "track_title" text, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "subtitle_language_preferences_user_id_media_item_id_index" ON "subtitle_language_preferences" ("user_id", "media_item_id");
-- step 20260920043401 move_subtitle_language_to_downloads rust
-- step 20260922084004 add_info_hash_to_release_blacklist rust
-- step 20260924161507 add_totp_to_users sql
ALTER TABLE "users" ADD COLUMN "totp_secret_encrypted" text, ADD COLUMN "totp_enabled_at" timestamp(0), ADD COLUMN "totp_last_used_at" timestamp(0);
CREATE TABLE "user_recovery_codes" ("id" uuid, "user_id" uuid NOT NULL, CONSTRAINT "user_recovery_codes_user_id_fkey" FOREIGN KEY ("user_id") REFERENCES "users"("id") ON DELETE CASCADE, "code_hash" text NOT NULL, "used_at" timestamp(0), "inserted_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE INDEX "user_recovery_codes_user_id_index" ON "user_recovery_codes" ("user_id");
-- step 20260924231512 create_user_passkeys sql
CREATE TABLE "user_passkeys" ("id" uuid, "user_id" uuid NOT NULL, CONSTRAINT "user_passkeys_user_id_fkey" FOREIGN KEY ("user_id") REFERENCES "users"("id") ON DELETE CASCADE, "credential_id" text NOT NULL, "public_key" bytea NOT NULL, "rp_id" text NOT NULL, "sign_count" integer DEFAULT 0 NOT NULL, "aaguid" text, "transports" text DEFAULT '[]' NOT NULL, "name" text NOT NULL, "last_used_at" timestamp(0), "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "user_passkeys_credential_id_index" ON "user_passkeys" ("credential_id");
CREATE INDEX "user_passkeys_user_id_index" ON "user_passkeys" ("user_id");
-- step 20260929141207 plugin_contract_1_5 rust
-- step 20260929141855 migrate_plex_to_plugin rust
-- step 20260929142233 plugin_kv_instance_store sql
ALTER TABLE "plugin_kv" ADD COLUMN "size_bytes" bigint DEFAULT 0 NOT NULL;
ALTER TABLE plugin_kv ALTER COLUMN key TYPE text;
ALTER TABLE plugin_kv ALTER COLUMN plugin_slug TYPE text;
UPDATE plugin_kv SET size_bytes = octet_length(key) + coalesce(octet_length(value), 0);
CREATE INDEX "plugin_kv_instance_size_index" ON "plugin_kv" ("instance_id", "size_bytes");
-- step 20260929142410 add_origin_to_playback_progress sql
ALTER TABLE "playback_progress" ADD COLUMN "last_write_origin" text;
-- step 20260930001305 create_plugin_write_tables sql
ALTER TABLE "plugin_configs" ADD COLUMN "role_ceilings" text;
CREATE TABLE "plugin_write_grants" ("id" uuid, "plugin_slug" text NOT NULL, "user_id" uuid NOT NULL, CONSTRAINT "plugin_write_grants_user_id_fkey" FOREIGN KEY ("user_id") REFERENCES "users"("id") ON DELETE CASCADE, "surface" text NOT NULL, "scope" text NOT NULL, "session_id" text DEFAULT '' NOT NULL, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "plugin_write_grants_plugin_slug_user_id_surface_scope_session_id_index" ON "plugin_write_grants" ("plugin_slug", "user_id", "surface", "scope", "session_id");
CREATE INDEX "plugin_write_grants_user_id_index" ON "plugin_write_grants" ("user_id");
CREATE TABLE "plugin_pending_writes" ("id" uuid, "plugin_slug" text NOT NULL, "user_id" uuid NOT NULL, CONSTRAINT "plugin_pending_writes_user_id_fkey" FOREIGN KEY ("user_id") REFERENCES "users"("id") ON DELETE CASCADE, "session_id" text NOT NULL, "op" text NOT NULL, "surface" text NOT NULL, "args" text NOT NULL, "description" text NOT NULL, "expires_at" timestamp(0) NOT NULL, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE INDEX "plugin_pending_writes_plugin_slug_user_id_session_id_index" ON "plugin_pending_writes" ("plugin_slug", "user_id", "session_id");
CREATE TABLE "plugin_write_journal" ("id" uuid, "plugin_slug" text NOT NULL, "user_id" uuid NOT NULL, CONSTRAINT "plugin_write_journal_user_id_fkey" FOREIGN KEY ("user_id") REFERENCES "users"("id") ON DELETE CASCADE, "op" text NOT NULL, "surface" text NOT NULL, "args" text NOT NULL, "result" text NOT NULL, "inverse" text, "description" text NOT NULL, "batch_id" text NOT NULL, "status" text NOT NULL, "inserted_at" timestamp NOT NULL, "updated_at" timestamp NOT NULL, PRIMARY KEY ("id"));
CREATE INDEX "plugin_write_journal_plugin_slug_user_id_inserted_at_index" ON "plugin_write_journal" ("plugin_slug", "user_id", "inserted_at");
CREATE INDEX "plugin_write_journal_batch_id_index" ON "plugin_write_journal" ("batch_id");
-- step 20261002031600 create_plugin_shelves sql
CREATE TABLE "plugin_shelves" ("id" uuid, "plugin_slug" text NOT NULL, "shelf_key" text NOT NULL, "user_id" uuid NOT NULL, CONSTRAINT "plugin_shelves_user_id_fkey" FOREIGN KEY ("user_id") REFERENCES "users"("id") ON DELETE CASCADE, "status" text DEFAULT 'idle' NOT NULL, "filled_at" timestamp, "stale_at" timestamp, "failure_count" integer DEFAULT 0 NOT NULL, "last_error" text, "inserted_at" timestamp NOT NULL, "updated_at" timestamp NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "plugin_shelves_plugin_slug_shelf_key_user_id_index" ON "plugin_shelves" ("plugin_slug", "shelf_key", "user_id");
CREATE INDEX "plugin_shelves_user_id_index" ON "plugin_shelves" ("user_id");
CREATE TABLE "plugin_shelf_items" ("id" uuid, "shelf_id" uuid NOT NULL, CONSTRAINT "plugin_shelf_items_shelf_id_fkey" FOREIGN KEY ("shelf_id") REFERENCES "plugin_shelves"("id") ON DELETE CASCADE, "position" integer NOT NULL, "media_type" text NOT NULL, "provider" text NOT NULL, "provider_id" integer NOT NULL, "reason" text, "title" text NOT NULL, "year" integer, "poster_path" text, "inserted_at" timestamp NOT NULL, "updated_at" timestamp NOT NULL, PRIMARY KEY ("id"));
CREATE INDEX "plugin_shelf_items_shelf_id_position_index" ON "plugin_shelf_items" ("shelf_id", "position");
CREATE TABLE "plugin_shelf_dismissals" ("id" uuid, "plugin_slug" text NOT NULL, "shelf_key" text NOT NULL, "user_id" uuid NOT NULL, CONSTRAINT "plugin_shelf_dismissals_user_id_fkey" FOREIGN KEY ("user_id") REFERENCES "users"("id") ON DELETE CASCADE, "media_type" text NOT NULL, "provider" text NOT NULL, "provider_id" integer NOT NULL, "inserted_at" timestamp NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "plugin_shelf_dismissals_unique" ON "plugin_shelf_dismissals" ("plugin_slug", "shelf_key", "user_id", "media_type", "provider", "provider_id");
-- step 20261003004354 add_grab_delay_hours_to_quality_profiles sql
ALTER TABLE "quality_profiles" ADD COLUMN "grab_delay_hours" integer DEFAULT 0 NOT NULL;
-- step 20261003183450 add_name_to_library_paths sql
ALTER TABLE "library_paths" ADD COLUMN "name" text;
-- step 20261004013855 create_plugin_sources sql
CREATE TABLE "plugin_sources" ("id" uuid, "url" text NOT NULL, "name" text, "public_key" text NOT NULL, "key_id" text NOT NULL, "declared" boolean DEFAULT false NOT NULL, "enabled" boolean DEFAULT true NOT NULL, "last_error" text, "last_fetched_at" timestamp, "plugin_count" integer, "inserted_at" timestamp NOT NULL, "updated_at" timestamp NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "plugin_sources_url_index" ON "plugin_sources" ("url");
ALTER TABLE "plugin_configs" ADD COLUMN "plugin_source_id" uuid, ADD CONSTRAINT "plugin_configs_plugin_source_id_fkey" FOREIGN KEY ("plugin_source_id") REFERENCES "plugin_sources"("id") ON DELETE SET NULL;
CREATE INDEX "plugin_configs_plugin_source_id_index" ON "plugin_configs" ("plugin_source_id");
-- step 20261007193125 create_storage_backends sql
CREATE TABLE "storage_backends" ("id" uuid, "name" text NOT NULL, "endpoint" text, "region" text DEFAULT 'us-east-1' NOT NULL, "bucket" text NOT NULL, "access_key_id" text NOT NULL, "secret_access_key" text NOT NULL, "path_style" boolean DEFAULT true NOT NULL, "updated_by_id" uuid, CONSTRAINT "storage_backends_updated_by_id_fkey" FOREIGN KEY ("updated_by_id") REFERENCES "users"("id") ON DELETE SET NULL, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "storage_backends_name_index" ON "storage_backends" ("name");
-- step 20261007211437 allow_many_remote_copies_per_item sql
DROP INDEX "remote_item_mappings_movie_index";
DROP INDEX "remote_item_mappings_episode_index";
CREATE UNIQUE INDEX "remote_item_mappings_movie_copy_index" ON "remote_item_mappings" ("provider", "provider_instance_id", "media_item_id", "remote_id");
CREATE UNIQUE INDEX "remote_item_mappings_episode_copy_index" ON "remote_item_mappings" ("provider", "provider_instance_id", "episode_id", "remote_id");
-- step 20261011110156 add_in_library_to_cardigann_definitions sql
ALTER TABLE "cardigann_definitions" ADD COLUMN "in_library" boolean DEFAULT false NOT NULL;
UPDATE cardigann_definitions SET in_library = enabled;
-- step 20261011182448 rebuild_cardigann_search_sessions sql
DROP TABLE "cardigann_search_sessions";
CREATE TABLE "cardigann_search_sessions" ("id" uuid, "cardigann_definition_id" uuid NOT NULL, CONSTRAINT "cardigann_search_sessions_cardigann_definition_id_fkey" FOREIGN KEY ("cardigann_definition_id") REFERENCES "cardigann_definitions"("id") ON DELETE CASCADE, "cookies" text NOT NULL, "expires_at" timestamp(0), "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "cardigann_search_sessions_cardigann_definition_id_index" ON "cardigann_search_sessions" ("cardigann_definition_id");
-- step 20261011231535 add_metadata_source_pinned_to_media_items sql
ALTER TABLE "media_items" ADD COLUMN "metadata_source_pinned" boolean DEFAULT false NOT NULL;
-- step 20261012195307 refresh_watch_sync_mapping_inserted_at rust
-- step 20261013015421 drop_legacy_config_settings_category_check rust
-- step 20261013230540 create_indexer_search_events sql
CREATE TABLE "indexer_search_events" ("id" uuid, "indexer_id" text NOT NULL, "indexer_name" text NOT NULL, "indexer_type" text NOT NULL, "engine" text, "kind" text NOT NULL, "outcome" text NOT NULL, "error_message" text, "duration_ms" integer NOT NULL, "network_ms" integer, "result_count" integer DEFAULT 0 NOT NULL, "inserted_at" timestamp NOT NULL, PRIMARY KEY ("id"));
CREATE INDEX "indexer_search_events_indexer_id_inserted_at_index" ON "indexer_search_events" ("indexer_id", "inserted_at");
CREATE INDEX "indexer_search_events_inserted_at_index" ON "indexer_search_events" ("inserted_at");
-- step 20261015143712 cancel_snooze_looped_refresh_jobs sql
UPDATE oban_jobs
SET state = 'cancelled', cancelled_at = CURRENT_TIMESTAMP
WHERE worker IN ('Mydia.Jobs.MetadataRefresh', 'Mydia.Jobs.AiringEpisodeRefresh')
  AND state = 'scheduled'
  AND CAST(meta AS TEXT) LIKE '%"snoozed"%';
-- step 20261016200422 add_web_ui_url_to_download_client_configs sql
ALTER TABLE "download_client_configs" ADD COLUMN "web_ui_url" text;
-- step 20261017144407 backfill_eac3_audio_codec rust
-- step 20261018173349 add_feedback_to_plugin_shelf_dismissals sql
ALTER TABLE "plugin_shelf_dismissals" ADD COLUMN "rating" text DEFAULT 'down' NOT NULL, ADD COLUMN "via" text, ADD COLUMN "title" text, ADD COLUMN "year" integer;
-- step 20261023004320 retire_skipped_import_list_item_status sql
UPDATE import_list_items
SET status = 'pending', skip_reason = NULL
WHERE status = 'skipped';
-- step 20261024164324 reset_default_interface_language rust
-- step 20261025170251 fold_bdrip_into_bluray_in_quality_profiles rust
-- step 20261028014807 unhide_missing_rows_with_trashed_bytes rust
-- step 20261029050412 add_fallback_guid_to_release_blacklist sql
ALTER TABLE "release_blacklist" ADD COLUMN "fallback_guid" text;
CREATE INDEX "release_blacklist_indexer_fallback_guid_index" ON "release_blacklist" ("indexer", "fallback_guid");
-- step 20261030221440 create_tracker_rule_configs_and_sightings sql
CREATE TABLE "tracker_rule_configs" ("id" uuid, "tracker" text NOT NULL, "tracker_key" text NOT NULL, "seed_ratio" float, "seed_time" integer, "private" boolean, "updated_by_id" uuid, CONSTRAINT "tracker_rule_configs_updated_by_id_fkey" FOREIGN KEY ("updated_by_id") REFERENCES "users"("id") ON DELETE SET NULL, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "tracker_rule_configs_tracker_key_index" ON "tracker_rule_configs" ("tracker_key");
CREATE TABLE "tracker_sightings" ("id" uuid, "tracker" text NOT NULL, "tracker_key" text NOT NULL, "private" boolean, "minimum_ratio" float, "minimum_seed_time" integer, "last_seen_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "tracker_sightings_tracker_key_index" ON "tracker_sightings" ("tracker_key");
-- step 20261030232004 add_limits_to_tracker_rule_configs sql
ALTER TABLE "tracker_rule_configs" ADD COLUMN "grab_limit" integer, ADD COLUMN "query_limit" integer;
-- step 20261101010332 add_path_mapping_suggestion_to_downloads sql
ALTER TABLE "downloads" ADD COLUMN "path_mapping_remote_prefix" text, ADD COLUMN "path_mapping_local_prefix" text, ADD COLUMN "path_mapping_searched_at" timestamp(0);
-- step 20261111231518 create_discover_ignored_titles sql
CREATE TABLE "discover_ignored_titles" ("id" uuid, "user_id" uuid NOT NULL, CONSTRAINT "discover_ignored_titles_user_id_fkey" FOREIGN KEY ("user_id") REFERENCES "users"("id") ON DELETE CASCADE, "media_type" text NOT NULL, "provider" text NOT NULL, "provider_id" integer NOT NULL, "inserted_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "discover_ignored_titles_user_id_media_type_provider_provider_id_index" ON "discover_ignored_titles" ("user_id", "media_type", "provider", "provider_id");
-- step 20261117153412 partial_unique_media_segments_type sql
DROP INDEX "media_segments_media_file_id_type_index";
CREATE UNIQUE INDEX "media_segments_media_file_id_type_index" ON "media_segments" ("media_file_id", "type") WHERE type IN ('intro', 'credits');
-- step 20261120012842 add_http_requests_to_indexer_search_events sql
ALTER TABLE "indexer_search_events" ADD COLUMN "http_requests" integer;
-- step 20261121202526 add_poster_override_to_media_items sql
ALTER TABLE "media_items" ADD COLUMN "poster_override" text;
-- step 20261123155008 add_minimum_availability rust
-- step 20261127191049 create_smart_space_tables sql
CREATE TABLE "smart_space_overrides" ("id" uuid, "media_item_id" uuid NOT NULL, CONSTRAINT "smart_space_overrides_media_item_id_fkey" FOREIGN KEY ("media_item_id") REFERENCES "media_items"("id") ON DELETE CASCADE, "mode" text NOT NULL, "unit" text, "grace_days" integer, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "smart_space_overrides_media_item_id_index" ON "smart_space_overrides" ("media_item_id");
CREATE TABLE "smart_space_keeps" ("id" uuid, "media_item_id" uuid NOT NULL, CONSTRAINT "smart_space_keeps_media_item_id_fkey" FOREIGN KEY ("media_item_id") REFERENCES "media_items"("id") ON DELETE CASCADE, "season_number" integer, "episode_id" uuid, CONSTRAINT "smart_space_keeps_episode_id_fkey" FOREIGN KEY ("episode_id") REFERENCES "episodes"("id") ON DELETE CASCADE, "created_by_id" uuid, CONSTRAINT "smart_space_keeps_created_by_id_fkey" FOREIGN KEY ("created_by_id") REFERENCES "users"("id") ON DELETE SET NULL, "inserted_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
ALTER TABLE "smart_space_keeps" ADD CONSTRAINT "smart_space_keeps_one_level" CHECK (season_number IS NULL OR episode_id IS NULL);
CREATE INDEX "smart_space_keeps_media_item_id_index" ON "smart_space_keeps" ("media_item_id");
CREATE UNIQUE INDEX "smart_space_keeps_show_index" ON "smart_space_keeps" ("media_item_id") WHERE season_number IS NULL AND episode_id IS NULL;
CREATE UNIQUE INDEX "smart_space_keeps_season_index" ON "smart_space_keeps" ("media_item_id", "season_number") WHERE season_number IS NOT NULL;
CREATE UNIQUE INDEX "smart_space_keeps_episode_index" ON "smart_space_keeps" ("episode_id") WHERE episode_id IS NOT NULL;
-- step 20261128174841 move_vpn_config_settings sql
UPDATE config_settings
SET key = 'vpn.' || substr(key, 22), category = 'vpn'
WHERE key LIKE 'built_in_torrent.vpn\_%' ESCAPE '\';
-- step 20261204202431 create_custom_themes sql
CREATE TABLE "custom_themes" ("id" uuid, "slug" text NOT NULL, "label" text NOT NULL, "scheme" text NOT NULL, "variables" jsonb NOT NULL, "base" text NOT NULL, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "custom_themes_slug_index" ON "custom_themes" ("slug");
-- step 20261210172735 add_hero_to_saved_home_layouts rust
-- step 20261213123300 create_calendar_feed_tokens sql
CREATE TABLE "calendar_feed_tokens" ("id" uuid, "user_id" uuid NOT NULL, CONSTRAINT "calendar_feed_tokens_user_id_fkey" FOREIGN KEY ("user_id") REFERENCES "users"("id") ON DELETE CASCADE, "token_hash" text NOT NULL, "last_used_at" timestamp(0), "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
CREATE UNIQUE INDEX "calendar_feed_tokens_user_id_index" ON "calendar_feed_tokens" ("user_id");
CREATE UNIQUE INDEX "calendar_feed_tokens_token_hash_index" ON "calendar_feed_tokens" ("token_hash");
