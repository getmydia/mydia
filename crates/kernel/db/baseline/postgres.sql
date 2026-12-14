--
-- PostgreSQL database dump
--

-- Dumped from database version 17.12 (Debian 17.12-1.pgdg13+1)
-- Dumped by pg_dump version 17.12 (Debian 17.12-1.pgdg13+1)

--
-- Name: oban_job_state; Type: TYPE; Schema: public; Owner: -
--

CREATE TYPE public.oban_job_state AS ENUM (
    'available',
    'suspended',
    'scheduled',
    'executing',
    'retryable',
    'completed',
    'discarded',
    'cancelled'
);

--
-- Name: mydia_library_revision_apply(uuid, bigint, boolean); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.mydia_library_revision_apply(p_media_item_id uuid, p_revision bigint, p_deleted boolean) RETURNS void
    LANGUAGE sql
    AS $$
INSERT INTO media_item_revisions (revision, media_item_id, deleted, changed_at)
VALUES (p_revision, p_media_item_id, p_deleted, timezone('UTC', clock_timestamp()))
ON CONFLICT (media_item_id) DO UPDATE
    deleted = EXCLUDED.deleted,
    changed_at = EXCLUDED.changed_at
WHERE media_item_revisions.revision < EXCLUDED.revision
$$;

--
-- Name: mydia_library_revision_downloads_delete(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.mydia_library_revision_downloads_delete() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
PERFORM mydia_library_revision_mark_download(OLD.media_item_id, OLD.episode_id);
  RETURN NULL;
END
$$;

--
-- Name: mydia_library_revision_downloads_insert(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.mydia_library_revision_downloads_insert() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
PERFORM mydia_library_revision_mark_download(NEW.media_item_id, NEW.episode_id);
  RETURN NULL;
END
$$;

--
-- Name: mydia_library_revision_downloads_update(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.mydia_library_revision_downloads_update() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
  PERFORM mydia_library_revision_mark_download(NEW.media_item_id, NEW.episode_id);
  PERFORM mydia_library_revision_mark_download(OLD.media_item_id, OLD.episode_id);

  RETURN NULL;
END
$$;

--
-- Name: mydia_library_revision_episodes_delete(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.mydia_library_revision_episodes_delete() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
PERFORM mydia_library_revision_mark_live(OLD.media_item_id);
  RETURN NULL;
END
$$;

--
-- Name: mydia_library_revision_episodes_insert(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.mydia_library_revision_episodes_insert() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
PERFORM mydia_library_revision_mark_live(NEW.media_item_id);
  RETURN NULL;
END
$$;

--
-- Name: mydia_library_revision_episodes_update(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.mydia_library_revision_episodes_update() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
  PERFORM mydia_library_revision_mark_live(NEW.media_item_id);

  IF NEW.media_item_id IS DISTINCT FROM OLD.media_item_id THEN
    PERFORM mydia_library_revision_mark_live(OLD.media_item_id);
  END IF;

  RETURN NULL;
END
$$;

--
-- Name: mydia_library_revision_mark_download(uuid, uuid); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.mydia_library_revision_mark_download(p_media_item_id uuid, p_episode_id uuid) RETURNS void
    LANGUAGE plpgsql
    AS $$
BEGIN
  PERFORM mydia_library_revision_mark_live(p_media_item_id);
  PERFORM mydia_library_revision_mark_episode_owner(p_episode_id);
END
$$;

--
-- Name: mydia_library_revision_mark_episode_owner(uuid); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.mydia_library_revision_mark_episode_owner(p_episode_id uuid) RETURNS void
    LANGUAGE plpgsql
    AS $$
BEGIN
  IF p_episode_id IS NOT NULL THEN
    PERFORM mydia_library_revision_mark_live(
      (SELECT e.media_item_id FROM episodes e WHERE e.id = p_episode_id)
    );
  END IF;
END
$$;

--
-- Name: mydia_library_revision_mark_file(uuid, uuid, uuid); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.mydia_library_revision_mark_file(p_media_file_id uuid, p_media_item_id uuid, p_episode_id uuid) RETURNS void
    LANGUAGE plpgsql
    AS $$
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

--
-- Name: mydia_library_revision_mark_live(uuid); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.mydia_library_revision_mark_live(p_media_item_id uuid) RETURNS void
    LANGUAGE plpgsql
    AS $$
BEGIN
  IF p_media_item_id IS NOT NULL
     AND EXISTS (SELECT 1 FROM media_items WHERE id = p_media_item_id) THEN
    PERFORM mydia_mark_media_item_changed(p_media_item_id, false);
  END IF;
END
$$;

--
-- Name: mydia_library_revision_mark_profile_items(uuid); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.mydia_library_revision_mark_profile_items(p_profile_id uuid) RETURNS void
    LANGUAGE plpgsql
    AS $$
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

--
-- Name: mydia_library_revision_media_file_episodes_delete(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.mydia_library_revision_media_file_episodes_delete() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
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

--
-- Name: mydia_library_revision_media_file_episodes_insert(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.mydia_library_revision_media_file_episodes_insert() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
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

--
-- Name: mydia_library_revision_media_files_delete(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.mydia_library_revision_media_files_delete() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
PERFORM mydia_library_revision_mark_file(OLD.id, OLD.media_item_id, OLD.episode_id);
  RETURN NULL;
END
$$;

--
-- Name: mydia_library_revision_media_files_insert(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.mydia_library_revision_media_files_insert() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
PERFORM mydia_library_revision_mark_file(NEW.id, NEW.media_item_id, NEW.episode_id);
  RETURN NULL;
END
$$;

--
-- Name: mydia_library_revision_media_files_update(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.mydia_library_revision_media_files_update() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
  PERFORM mydia_library_revision_mark_file(NEW.id, NEW.media_item_id, NEW.episode_id);

  IF NEW.media_item_id IS DISTINCT FROM OLD.media_item_id
     OR NEW.episode_id IS DISTINCT FROM OLD.episode_id THEN
    PERFORM mydia_library_revision_mark_file(OLD.id, OLD.media_item_id, OLD.episode_id);
  END IF;

  RETURN NULL;
END
$$;

--
-- Name: mydia_library_revision_media_items_delete(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.mydia_library_revision_media_items_delete() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
PERFORM mydia_mark_media_item_changed(OLD.id, true);
  RETURN NULL;
END
$$;

--
-- Name: mydia_library_revision_media_items_insert(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.mydia_library_revision_media_items_insert() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
PERFORM mydia_mark_media_item_changed(NEW.id, false);
  RETURN NULL;
END
$$;

--
-- Name: mydia_library_revision_media_items_update(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.mydia_library_revision_media_items_update() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
PERFORM mydia_mark_media_item_changed(NEW.id, false);
  RETURN NULL;
END
$$;

--
-- Name: mydia_library_revision_quality_profiles_delete(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.mydia_library_revision_quality_profiles_delete() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
PERFORM mydia_library_revision_mark_profile_items(OLD.id);
  RETURN OLD;
END
$$;

--
-- Name: mydia_library_revision_quality_profiles_update(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.mydia_library_revision_quality_profiles_update() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
PERFORM mydia_library_revision_mark_profile_items(NEW.id);
  RETURN NULL;
END
$$;

--
-- Name: mydia_mark_media_item_changed(uuid, boolean); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.mydia_mark_media_item_changed(p_media_item_id uuid, p_deleted boolean DEFAULT false) RETURNS void
    LANGUAGE plpgsql
    AS $$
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

--
-- Name: api_keys; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.api_keys (
    id uuid NOT NULL,
    user_id uuid NOT NULL,
    name text NOT NULL,
    key_hash text NOT NULL,
    last_used_at timestamp(0) without time zone,
    expires_at timestamp(0) without time zone,
    inserted_at timestamp(0) without time zone NOT NULL,
    key_prefix text,
    revoked_at timestamp(0) without time zone,
    permissions text[]
);

--
-- Name: audio_language_preferences; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.audio_language_preferences (
    id uuid NOT NULL,
    user_id uuid NOT NULL,
    media_item_id uuid NOT NULL,
    language text NOT NULL,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL
);

--
-- Name: calendar_feed_tokens; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.calendar_feed_tokens (
    id uuid NOT NULL,
    user_id uuid NOT NULL,
    token_hash text NOT NULL,
    last_used_at timestamp(0) without time zone,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL
);

--
-- Name: cardigann_definitions; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.cardigann_definitions (
    id uuid NOT NULL,
    indexer_id text NOT NULL,
    name text NOT NULL,
    description text,
    language text,
    type text NOT NULL,
    encoding text,
    links text NOT NULL,
    capabilities text NOT NULL,
    definition text NOT NULL,
    schema_version text NOT NULL,
    enabled boolean DEFAULT false NOT NULL,
    config text,
    last_synced_at timestamp(0) without time zone,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL,
    health_status text DEFAULT 'unknown'::character varying,
    last_health_check_at timestamp(0) without time zone,
    last_successful_query_at timestamp(0) without time zone,
    consecutive_failures integer DEFAULT 0,
    flaresolverr_required boolean DEFAULT false,
    flaresolverr_enabled boolean DEFAULT false,
    active_link text,
    link_status text,
    in_library boolean DEFAULT false NOT NULL
);

--
-- Name: cardigann_search_sessions; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.cardigann_search_sessions (
    id uuid NOT NULL,
    cardigann_definition_id uuid NOT NULL,
    cookies text NOT NULL,
    expires_at timestamp(0) without time zone,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL
);

--
-- Name: collection_items; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.collection_items (
    id uuid NOT NULL,
    collection_id uuid NOT NULL,
    media_item_id uuid NOT NULL,
    "position" integer DEFAULT 0 NOT NULL,
    inserted_at timestamp(0) without time zone NOT NULL
);

--
-- Name: collections; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.collections (
    id uuid NOT NULL,
    name text NOT NULL,
    description text,
    type text DEFAULT 'manual'::character varying NOT NULL,
    poster_path text,
    sort_order text DEFAULT 'position'::character varying NOT NULL,
    smart_rules text,
    visibility text DEFAULT 'private'::character varying NOT NULL,
    is_system boolean DEFAULT false NOT NULL,
    "position" integer DEFAULT 0 NOT NULL,
    user_id uuid NOT NULL,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL,
    pinned_position integer,
    sidebar_icon text,
    exclusive boolean DEFAULT false NOT NULL
);

--
-- Name: config_settings; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.config_settings (
    id uuid NOT NULL,
    key text NOT NULL,
    value text,
    category text NOT NULL,
    description text,
    updated_by_id uuid,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL
);

--
-- Name: continue_watching_dismissals; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.continue_watching_dismissals (
    id uuid NOT NULL,
    user_id uuid NOT NULL,
    media_item_id uuid NOT NULL,
    dismissed_at timestamp(0) without time zone NOT NULL,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL
);

--
-- Name: custom_formats; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.custom_formats (
    id uuid NOT NULL,
    slug text NOT NULL,
    name text NOT NULL,
    description text,
    patterns text[] DEFAULT ARRAY[]::character varying[] NOT NULL,
    overrides_builtin boolean DEFAULT false NOT NULL,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL
);

--
-- Name: custom_themes; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.custom_themes (
    id uuid NOT NULL,
    slug text NOT NULL,
    label text NOT NULL,
    scheme text NOT NULL,
    variables jsonb NOT NULL,
    base text NOT NULL,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL
);

--
-- Name: discover_ignored_titles; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.discover_ignored_titles (
    id uuid NOT NULL,
    user_id uuid NOT NULL,
    media_type text NOT NULL,
    provider text NOT NULL,
    provider_id integer NOT NULL,
    inserted_at timestamp(0) without time zone NOT NULL
);

--
-- Name: download_client_configs; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.download_client_configs (
    id uuid NOT NULL,
    name text NOT NULL,
    type text NOT NULL,
    enabled boolean DEFAULT true,
    priority integer DEFAULT 1,
    host text,
    port integer,
    use_ssl boolean DEFAULT false,
    url_base text,
    username text,
    password text,
    api_key text,
    category text,
    download_directory text,
    connection_settings text,
    updated_by_id uuid,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL,
    remove_completed boolean DEFAULT false,
    categories jsonb DEFAULT '{}'::jsonb,
    priority_profile jsonb DEFAULT '{}'::jsonb,
    incomplete_grace_minutes integer DEFAULT 60,
    external_torrents text DEFAULT 'auto'::text NOT NULL,
    web_ui_url text
);

--
-- Name: downloads; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.downloads (
    id uuid NOT NULL,
    media_item_id uuid,
    episode_id uuid,
    indexer text,
    title text NOT NULL,
    download_url text,
    download_client text,
    download_client_id text,
    completed_at timestamp(0) without time zone,
    error_message text,
    metadata text,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL,
    import_retry_count integer DEFAULT 0,
    import_last_error text,
    import_next_retry_at timestamp(0) without time zone,
    import_failed_at timestamp(0) without time zone,
    library_path_id uuid,
    imported_at timestamp(0) without time zone,
    match_status text,
    last_progress_at timestamp without time zone,
    last_known_bytes bigint DEFAULT 0,
    bytes_pulled bigint,
    import_failure_reason text,
    import_reported_path text,
    last_observed_at timestamp without time zone,
    stalled_since timestamp without time zone,
    content_checked_at timestamp(0) without time zone,
    client_removed_at timestamp(0) without time zone,
    removal_requested_at timestamp(0) without time zone,
    removal_kind text,
    removal_delete_files boolean DEFAULT false NOT NULL,
    removal_error text,
    path_mapping_remote_prefix text,
    path_mapping_local_prefix text,
    path_mapping_searched_at timestamp(0) without time zone
);

--
-- Name: episodes; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.episodes (
    id uuid NOT NULL,
    media_item_id uuid NOT NULL,
    season_number integer NOT NULL,
    episode_number integer NOT NULL,
    title text,
    air_date date,
    metadata text,
    monitored boolean DEFAULT true,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL,
    last_upgrade_check_at timestamp(0) without time zone,
    absolute_number integer,
    provider_episode_id text,
    last_language_check_at timestamp(0) without time zone
);

--
-- Name: error_tracker_errors; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.error_tracker_errors (
    id bigint NOT NULL,
    kind character varying(255) NOT NULL,
    reason text NOT NULL,
    source_line text NOT NULL,
    source_function text NOT NULL,
    status character varying(255) NOT NULL,
    fingerprint character varying(255) NOT NULL,
    last_occurrence_at timestamp without time zone NOT NULL,
    inserted_at timestamp without time zone NOT NULL,
    updated_at timestamp without time zone NOT NULL,
    muted boolean DEFAULT false NOT NULL
);

--
-- Name: error_tracker_errors_id_seq; Type: SEQUENCE; Schema: public; Owner: -
--

CREATE SEQUENCE public.error_tracker_errors_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

--
-- Name: error_tracker_errors_id_seq; Type: SEQUENCE OWNED BY; Schema: public; Owner: -
--

ALTER SEQUENCE public.error_tracker_errors_id_seq OWNED BY public.error_tracker_errors.id;

--
-- Name: error_tracker_meta; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.error_tracker_meta (
    key character varying(255) NOT NULL,
    value character varying(255) NOT NULL
);

--
-- Name: error_tracker_occurrences; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.error_tracker_occurrences (
    id bigint NOT NULL,
    context jsonb NOT NULL,
    reason text NOT NULL,
    stacktrace jsonb NOT NULL,
    error_id bigint NOT NULL,
    inserted_at timestamp without time zone NOT NULL,
    breadcrumbs character varying(255)[] DEFAULT ARRAY[]::character varying[] NOT NULL
);

--
-- Name: error_tracker_occurrences_id_seq; Type: SEQUENCE; Schema: public; Owner: -
--

CREATE SEQUENCE public.error_tracker_occurrences_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

--
-- Name: error_tracker_occurrences_id_seq; Type: SEQUENCE OWNED BY; Schema: public; Owner: -
--

ALTER SEQUENCE public.error_tracker_occurrences_id_seq OWNED BY public.error_tracker_occurrences.id;

--
-- Name: events; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.events (
    id uuid NOT NULL,
    category text NOT NULL,
    type text NOT NULL,
    actor_type text,
    actor_id text,
    resource_type text,
    resource_id uuid,
    severity text DEFAULT 'info'::character varying NOT NULL,
    metadata text,
    inserted_at timestamp(0) without time zone NOT NULL
);

--
-- Name: import_candidates; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.import_candidates (
    id uuid NOT NULL,
    library_path_id uuid NOT NULL,
    relative_path text NOT NULL,
    anchor_key text NOT NULL,
    size bigint,
    mtime timestamp(0) without time zone,
    parsed_info text,
    provider_type text,
    provider_id text,
    title text,
    year integer,
    media_type text,
    confidence double precision,
    attempts integer DEFAULT 0 NOT NULL,
    last_error text,
    next_retry_at timestamp(0) without time zone,
    dismissed_at timestamp(0) without time zone,
    discovered_at timestamp(0) without time zone NOT NULL,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL,
    queued_op text,
    queued_at timestamp(0) without time zone,
    queue_error text,
    returned_at timestamp(0) without time zone
);

--
-- Name: import_list_items; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.import_list_items (
    id uuid NOT NULL,
    import_list_id uuid NOT NULL,
    tmdb_id integer NOT NULL,
    title text NOT NULL,
    year integer,
    poster_path text,
    status text DEFAULT 'pending'::character varying NOT NULL,
    skip_reason text,
    discovered_at timestamp(0) without time zone NOT NULL,
    media_item_id uuid,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL
);

--
-- Name: import_lists; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.import_lists (
    id uuid NOT NULL,
    name text NOT NULL,
    type text NOT NULL,
    media_type text NOT NULL,
    enabled boolean DEFAULT true NOT NULL,
    sync_interval integer DEFAULT 360 NOT NULL,
    auto_add boolean DEFAULT false NOT NULL,
    monitored boolean DEFAULT true NOT NULL,
    config jsonb DEFAULT '{}'::jsonb,
    last_synced_at timestamp(0) without time zone,
    sync_error text,
    quality_profile_id uuid,
    library_path_id uuid,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL,
    target_collection_id uuid
);

--
-- Name: import_runs; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.import_runs (
    id uuid NOT NULL,
    library_path_id uuid NOT NULL,
    user_id uuid,
    mode text DEFAULT 'review'::text NOT NULL,
    status text DEFAULT 'running'::text NOT NULL,
    phase text DEFAULT 'scanning'::text NOT NULL,
    files_discovered integer DEFAULT 0 NOT NULL,
    files_matched integer DEFAULT 0 NOT NULL,
    files_linked integer DEFAULT 0 NOT NULL,
    current_file text,
    error text,
    started_at timestamp(0) without time zone,
    finished_at timestamp(0) without time zone,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL
);

--
-- Name: indexer_configs; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.indexer_configs (
    id uuid NOT NULL,
    name text NOT NULL,
    type text NOT NULL,
    enabled boolean DEFAULT true,
    priority integer DEFAULT 1,
    base_url text,
    api_key text,
    rate_limit integer,
    connection_settings text,
    updated_by_id uuid,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL,
    env_name text,
    indexer_ids text[],
    categories text[],
    min_post_age_minutes integer
);

--
-- Name: indexer_search_events; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.indexer_search_events (
    id uuid NOT NULL,
    indexer_id text NOT NULL,
    indexer_name text NOT NULL,
    indexer_type text NOT NULL,
    engine text,
    kind text NOT NULL,
    outcome text NOT NULL,
    error_message text,
    duration_ms integer NOT NULL,
    network_ms integer,
    result_count integer DEFAULT 0 NOT NULL,
    inserted_at timestamp without time zone NOT NULL,
    http_requests integer
);

--
-- Name: library_paths; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.library_paths (
    id uuid NOT NULL,
    path text NOT NULL,
    type text NOT NULL,
    monitored boolean DEFAULT true,
    scan_interval integer,
    last_scan_at timestamp(0) without time zone,
    last_scan_status text,
    last_scan_error text,
    quality_profile_id uuid,
    updated_by_id uuid,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL,
    from_env boolean DEFAULT false NOT NULL,
    disabled boolean DEFAULT false NOT NULL,
    category_paths jsonb DEFAULT '{}'::jsonb,
    auto_organize boolean DEFAULT false,
    auto_import boolean DEFAULT false,
    auto_rename boolean DEFAULT true,
    write_nfo boolean DEFAULT false NOT NULL,
    tv_metadata_source text DEFAULT 'tvdb'::character varying NOT NULL,
    default_for_movies boolean DEFAULT false NOT NULL,
    default_for_series boolean DEFAULT false NOT NULL,
    name text,
    CONSTRAINT library_paths_type_check CHECK ((type = ANY (ARRAY[('movies'::character varying)::text, ('series'::character varying)::text, ('mixed'::character varying)::text, ('music'::character varying)::text, ('books'::character varying)::text, ('adult'::character varying)::text])))
);

--
-- Name: library_revision_clock; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.library_revision_clock (
    id integer NOT NULL,
    last_processed_date date NOT NULL,
    CONSTRAINT library_revision_clock_id_check CHECK ((id = 1))
);

--
-- Name: media_file_episodes; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.media_file_episodes (
    id uuid NOT NULL,
    media_file_id uuid NOT NULL,
    episode_id uuid NOT NULL,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL
);

--
-- Name: media_files; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.media_files (
    id uuid NOT NULL,
    media_item_id uuid,
    episode_id uuid,
    path text,
    size bigint,
    quality_profile_id uuid,
    resolution text,
    codec text,
    hdr_format text,
    audio_codec text,
    bitrate integer,
    verified_at timestamp(0) without time zone,
    metadata text,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL,
    library_path_id uuid,
    relative_path text,
    cover_blob text,
    sprite_blob text,
    vtt_blob text,
    preview_blob text,
    phash text,
    generated_at timestamp(0) without time zone,
    trashed_at timestamp(0) without time zone,
    analyzed_at timestamp(0) without time zone,
    analysis_attempts integer DEFAULT 0 NOT NULL,
    last_analysis_error text,
    supersedes_media_file_id uuid,
    segment_analysis_state text DEFAULT 'pending'::character varying NOT NULL,
    segments_analyzed_at timestamp(0) without time zone,
    segment_analysis_attempts integer DEFAULT 0 NOT NULL,
    last_segment_analysis_error text,
    fingerprint_blob text,
    dolby_vision_profile integer,
    dolby_vision_bl_compat_id integer,
    hdr_backfilled_at timestamp(0) without time zone,
    extra_kind text,
    extra_source text,
    extra_checked_at timestamp(0) without time zone,
    trashed_reason text,
    CONSTRAINT media_files_has_parent CHECK (((media_item_id IS NOT NULL) OR (episode_id IS NOT NULL)))
);

--
-- Name: media_hashes; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.media_hashes (
    media_file_id uuid NOT NULL,
    opensubtitles_hash text NOT NULL,
    file_size bigint NOT NULL,
    calculated_at timestamp(0) without time zone NOT NULL
);

--
-- Name: media_item_revisions; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.media_item_revisions (
    revision bigint NOT NULL,
    media_item_id uuid NOT NULL,
    deleted boolean DEFAULT false NOT NULL,
    changed_at timestamp(6) without time zone DEFAULT timezone('UTC'::text, clock_timestamp()) NOT NULL
);

--
-- Name: media_item_revisions_revision_seq; Type: SEQUENCE; Schema: public; Owner: -
--

ALTER TABLE public.media_item_revisions ALTER COLUMN revision ADD GENERATED BY DEFAULT AS IDENTITY (
    SEQUENCE NAME public.media_item_revisions_revision_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1
);

--
-- Name: media_items; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.media_items (
    id uuid NOT NULL,
    type text NOT NULL,
    title text NOT NULL,
    original_title text,
    year integer,
    tmdb_id integer,
    imdb_id text,
    metadata text,
    monitored boolean DEFAULT true,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL,
    quality_profile_id uuid,
    category text,
    category_override boolean DEFAULT false NOT NULL,
    seasons_refreshed_at timestamp(0) without time zone,
    tvdb_id integer,
    metadata_source text,
    last_upgrade_check_at timestamp(0) without time zone,
    library_path_id uuid,
    monitor_new_seasons text DEFAULT 'all'::character varying,
    season_order text,
    content_rating_age integer,
    last_language_check_at timestamp(0) without time zone,
    download_audio_language text,
    metadata_source_pinned boolean DEFAULT false NOT NULL,
    poster_override text,
    minimum_availability text
);

--
-- Name: media_requests; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.media_requests (
    id uuid NOT NULL,
    media_type text NOT NULL,
    title text NOT NULL,
    original_title text,
    year integer,
    tmdb_id integer,
    imdb_id text,
    status text DEFAULT 'pending'::character varying NOT NULL,
    requester_notes text,
    admin_notes text,
    rejection_reason text,
    approved_at timestamp(0) without time zone,
    rejected_at timestamp(0) without time zone,
    requester_id uuid NOT NULL,
    approved_by_id uuid,
    media_item_id uuid,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL,
    tvdb_id integer,
    poster_path text
);

--
-- Name: media_segments; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.media_segments (
    id uuid NOT NULL,
    media_file_id uuid NOT NULL,
    type text NOT NULL,
    start_ms integer NOT NULL,
    end_ms integer NOT NULL,
    source text NOT NULL,
    confidence double precision NOT NULL,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL
);

--
-- Name: media_server_configs; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.media_server_configs (
    id uuid NOT NULL,
    name text NOT NULL,
    type text NOT NULL,
    enabled boolean DEFAULT true,
    url text,
    token text,
    connection_settings text,
    updated_by_id uuid,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL,
    machine_identifier text,
    connections text,
    server_access_token text,
    last_auth_error text,
    last_auth_error_at timestamp(0) without time zone,
    connections_refreshed_at timestamp(0) without time zone
);

--
-- Name: media_server_user_links; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.media_server_user_links (
    id uuid NOT NULL,
    media_server_config_id uuid NOT NULL,
    user_id uuid NOT NULL,
    remote_user_id text,
    remote_username text,
    access_token text,
    enabled boolean DEFAULT true NOT NULL,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL
);

--
-- Name: oban_jobs; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.oban_jobs (
    id bigint NOT NULL,
    state public.oban_job_state DEFAULT 'available'::public.oban_job_state NOT NULL,
    queue text DEFAULT 'default'::text NOT NULL,
    worker text NOT NULL,
    args jsonb DEFAULT '{}'::jsonb NOT NULL,
    errors jsonb[] DEFAULT ARRAY[]::jsonb[] NOT NULL,
    attempt integer DEFAULT 0 NOT NULL,
    max_attempts integer DEFAULT 20 NOT NULL,
    inserted_at timestamp without time zone DEFAULT timezone('UTC'::text, now()) NOT NULL,
    scheduled_at timestamp without time zone DEFAULT timezone('UTC'::text, now()) NOT NULL,
    attempted_at timestamp without time zone,
    completed_at timestamp without time zone,
    attempted_by text[],
    discarded_at timestamp without time zone,
    priority integer DEFAULT 0 NOT NULL,
    tags text[] DEFAULT ARRAY[]::text[],
    meta jsonb DEFAULT '{}'::jsonb,
    cancelled_at timestamp without time zone,
    CONSTRAINT attempt_range CHECK (((attempt >= 0) AND (attempt <= max_attempts))),
    CONSTRAINT positive_max_attempts CHECK ((max_attempts > 0)),
    CONSTRAINT queue_length CHECK (((char_length(queue) > 0) AND (char_length(queue) < 128))),
    CONSTRAINT worker_length CHECK (((char_length(worker) > 0) AND (char_length(worker) < 128)))
);

--
-- Name: oban_jobs_id_seq; Type: SEQUENCE; Schema: public; Owner: -
--

CREATE SEQUENCE public.oban_jobs_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

--
-- Name: oban_jobs_id_seq; Type: SEQUENCE OWNED BY; Schema: public; Owner: -
--

ALTER SEQUENCE public.oban_jobs_id_seq OWNED BY public.oban_jobs.id;

--
-- Name: oban_peers; Type: TABLE; Schema: public; Owner: -
--

CREATE UNLOGGED TABLE public.oban_peers (
    name text NOT NULL,
    node text NOT NULL,
    started_at timestamp without time zone NOT NULL,
    expires_at timestamp without time zone NOT NULL
);

--
-- Name: pairing_claims; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.pairing_claims (
    id uuid NOT NULL,
    code text NOT NULL,
    user_id uuid NOT NULL,
    expires_at timestamp(0) without time zone NOT NULL,
    used_at timestamp(0) without time zone,
    device_id uuid,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL,
    lookup_key text
);

--
-- Name: path_mapping_configs; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.path_mapping_configs (
    id uuid NOT NULL,
    remote_prefix text NOT NULL,
    local_prefix text NOT NULL,
    updated_by_id uuid,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL
);

--
-- Name: perf_rollups; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.perf_rollups (
    id uuid NOT NULL,
    hour timestamp(0) without time zone NOT NULL,
    boot_id text NOT NULL,
    metric text NOT NULL,
    tags text NOT NULL,
    count integer NOT NULL,
    sum_us bigint NOT NULL,
    buckets text NOT NULL,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL
);

--
-- Name: playback_progress; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.playback_progress (
    id uuid NOT NULL,
    user_id uuid NOT NULL,
    media_item_id uuid,
    episode_id uuid,
    position_seconds integer NOT NULL,
    duration_seconds integer NOT NULL,
    completion_percentage double precision NOT NULL,
    watched boolean DEFAULT false NOT NULL,
    last_watched_at timestamp(0) without time zone NOT NULL,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL,
    last_write_origin text
);

--
-- Name: plugin_account_links; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.plugin_account_links (
    id uuid NOT NULL,
    instance_id uuid NOT NULL,
    plugin_slug text NOT NULL,
    user_id uuid,
    role text DEFAULT 'user'::text NOT NULL,
    source text DEFAULT 'user_flow'::text NOT NULL,
    status text DEFAULT 'active'::text NOT NULL,
    access_token text,
    external_user_id text,
    external_username text,
    last_error text,
    meta text,
    inserted_at timestamp without time zone NOT NULL,
    updated_at timestamp without time zone NOT NULL
);

--
-- Name: plugin_configs; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.plugin_configs (
    id uuid NOT NULL,
    slug text NOT NULL,
    name text NOT NULL,
    version text,
    enabled boolean DEFAULT false,
    priority integer DEFAULT 1,
    settings text,
    granted_capabilities text,
    source_url text,
    integrity_hash text,
    updated_by_id uuid,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL,
    wasm_module bytea,
    manifest text,
    last_scheduled_at timestamp without time zone,
    consecutive_schedule_failures integer DEFAULT 0 NOT NULL,
    role_ceilings text,
    plugin_source_id uuid
);

--
-- Name: plugin_instances; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.plugin_instances (
    id uuid NOT NULL,
    plugin_config_id uuid,
    plugin_slug text NOT NULL,
    name text NOT NULL,
    enabled boolean DEFAULT true NOT NULL,
    settings text,
    approved_endpoints text,
    remote_accounts text,
    last_scheduled_at timestamp without time zone,
    schedule_failures integer DEFAULT 0 NOT NULL,
    runtime_key text,
    inserted_at timestamp without time zone NOT NULL,
    updated_at timestamp without time zone NOT NULL
);

--
-- Name: plugin_kv; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.plugin_kv (
    id uuid NOT NULL,
    plugin_config_id uuid NOT NULL,
    plugin_slug text NOT NULL,
    key text NOT NULL,
    value text,
    inserted_at timestamp without time zone NOT NULL,
    updated_at timestamp without time zone NOT NULL,
    instance_id uuid,
    size_bytes bigint DEFAULT 0 NOT NULL
);

--
-- Name: plugin_logs; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.plugin_logs (
    id uuid NOT NULL,
    plugin_config_id uuid,
    slug text NOT NULL,
    invocation_id text NOT NULL,
    source text NOT NULL,
    level text NOT NULL,
    message text,
    metadata text,
    test_run boolean DEFAULT false NOT NULL,
    inserted_at timestamp without time zone NOT NULL,
    instance_id uuid
);

--
-- Name: plugin_pending_writes; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.plugin_pending_writes (
    id uuid NOT NULL,
    plugin_slug text NOT NULL,
    user_id uuid NOT NULL,
    session_id text NOT NULL,
    op text NOT NULL,
    surface text NOT NULL,
    args text NOT NULL,
    description text NOT NULL,
    expires_at timestamp(0) without time zone NOT NULL,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL
);

--
-- Name: plugin_shelf_dismissals; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.plugin_shelf_dismissals (
    id uuid NOT NULL,
    plugin_slug text NOT NULL,
    shelf_key text NOT NULL,
    user_id uuid NOT NULL,
    media_type text NOT NULL,
    provider text NOT NULL,
    provider_id integer NOT NULL,
    inserted_at timestamp without time zone NOT NULL,
    rating text DEFAULT 'down'::text NOT NULL,
    via text,
    title text,
    year integer
);

--
-- Name: plugin_shelf_items; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.plugin_shelf_items (
    id uuid NOT NULL,
    shelf_id uuid NOT NULL,
    "position" integer NOT NULL,
    media_type text NOT NULL,
    provider text NOT NULL,
    provider_id integer NOT NULL,
    reason text,
    title text NOT NULL,
    year integer,
    poster_path text,
    inserted_at timestamp without time zone NOT NULL,
    updated_at timestamp without time zone NOT NULL
);

--
-- Name: plugin_shelves; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.plugin_shelves (
    id uuid NOT NULL,
    plugin_slug text NOT NULL,
    shelf_key text NOT NULL,
    user_id uuid NOT NULL,
    status text DEFAULT 'idle'::text NOT NULL,
    filled_at timestamp without time zone,
    stale_at timestamp without time zone,
    failure_count integer DEFAULT 0 NOT NULL,
    last_error text,
    inserted_at timestamp without time zone NOT NULL,
    updated_at timestamp without time zone NOT NULL
);

--
-- Name: plugin_sources; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.plugin_sources (
    id uuid NOT NULL,
    url text NOT NULL,
    name text,
    public_key text NOT NULL,
    key_id text NOT NULL,
    declared boolean DEFAULT false NOT NULL,
    enabled boolean DEFAULT true NOT NULL,
    last_error text,
    last_fetched_at timestamp without time zone,
    plugin_count integer,
    inserted_at timestamp without time zone NOT NULL,
    updated_at timestamp without time zone NOT NULL
);

--
-- Name: plugin_write_grants; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.plugin_write_grants (
    id uuid NOT NULL,
    plugin_slug text NOT NULL,
    user_id uuid NOT NULL,
    surface text NOT NULL,
    scope text NOT NULL,
    session_id text DEFAULT ''::text NOT NULL,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL
);

--
-- Name: plugin_write_journal; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.plugin_write_journal (
    id uuid NOT NULL,
    plugin_slug text NOT NULL,
    user_id uuid NOT NULL,
    op text NOT NULL,
    surface text NOT NULL,
    args text NOT NULL,
    result text NOT NULL,
    inverse text,
    description text NOT NULL,
    batch_id text NOT NULL,
    status text NOT NULL,
    inserted_at timestamp without time zone NOT NULL,
    updated_at timestamp without time zone NOT NULL
);

--
-- Name: quality_profile_custom_formats; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.quality_profile_custom_formats (
    id uuid NOT NULL,
    quality_profile_id uuid NOT NULL,
    format_slug text NOT NULL,
    score integer DEFAULT 0 NOT NULL,
    reject boolean DEFAULT false NOT NULL,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL
);

--
-- Name: quality_profiles; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.quality_profiles (
    id uuid NOT NULL,
    name text NOT NULL,
    upgrades_allowed boolean DEFAULT true,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL,
    description text,
    is_system boolean DEFAULT false,
    version integer DEFAULT 1,
    source_url text,
    last_synced_at timestamp(0) without time zone,
    quality_standards text,
    upgrade_until_score integer DEFAULT 85,
    min_upgrade_margin integer DEFAULT 5,
    grab_delay_hours integer DEFAULT 0 NOT NULL
);

--
-- Name: release_blacklist; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.release_blacklist (
    id uuid NOT NULL,
    indexer text NOT NULL,
    guid text NOT NULL,
    title text NOT NULL,
    failure_reason text NOT NULL,
    expires_at timestamp without time zone,
    inserted_at timestamp without time zone NOT NULL,
    info_hash text,
    fallback_guid text
);

--
-- Name: remote_access_config; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.remote_access_config (
    id uuid NOT NULL,
    instance_id text NOT NULL,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL,
    cert_fingerprint text,
    direct_urls text[]
);

--
-- Name: remote_devices; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.remote_devices (
    id uuid NOT NULL,
    device_name text NOT NULL,
    platform text NOT NULL,
    token_hash text NOT NULL,
    last_seen_at timestamp(0) without time zone,
    revoked_at timestamp(0) without time zone,
    user_id uuid NOT NULL,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL,
    node_id text,
    client_device_id text
);

--
-- Name: remote_item_mappings; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.remote_item_mappings (
    id uuid NOT NULL,
    provider text NOT NULL,
    provider_instance_id text NOT NULL,
    media_item_id uuid,
    episode_id uuid,
    remote_id text NOT NULL,
    last_seen_at timestamp(0) without time zone,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL
);

--
-- Name: schema_migrations; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.schema_migrations (
    version bigint NOT NULL,
    inserted_at timestamp(0) without time zone
);

--
-- Name: search_backoffs; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.search_backoffs (
    id uuid NOT NULL,
    resource_type text NOT NULL,
    resource_id uuid NOT NULL,
    season_number integer,
    failure_count integer DEFAULT 0 NOT NULL,
    last_failure_reason text,
    next_eligible_at timestamp(0) without time zone,
    first_failed_at timestamp(0) without time zone,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL
);

--
-- Name: smart_space_keeps; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.smart_space_keeps (
    id uuid NOT NULL,
    media_item_id uuid NOT NULL,
    season_number integer,
    episode_id uuid,
    created_by_id uuid,
    inserted_at timestamp(0) without time zone NOT NULL,
    CONSTRAINT smart_space_keeps_one_level CHECK (((season_number IS NULL) OR (episode_id IS NULL)))
);

--
-- Name: smart_space_overrides; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.smart_space_overrides (
    id uuid NOT NULL,
    media_item_id uuid NOT NULL,
    mode text NOT NULL,
    unit text,
    grace_days integer,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL
);

--
-- Name: storage_backends; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.storage_backends (
    id uuid NOT NULL,
    name text NOT NULL,
    endpoint text,
    region text DEFAULT 'us-east-1'::text NOT NULL,
    bucket text NOT NULL,
    access_key_id text NOT NULL,
    secret_access_key text NOT NULL,
    path_style boolean DEFAULT true NOT NULL,
    updated_by_id uuid,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL
);

--
-- Name: subtitle_language_preferences; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.subtitle_language_preferences (
    id uuid NOT NULL,
    user_id uuid NOT NULL,
    media_item_id uuid NOT NULL,
    mode text NOT NULL,
    language text,
    forced boolean DEFAULT false NOT NULL,
    hearing_impaired boolean DEFAULT false NOT NULL,
    track_title text,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL
);

--
-- Name: subtitle_provider_configs; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.subtitle_provider_configs (
    id uuid NOT NULL,
    name text NOT NULL,
    type text NOT NULL,
    enabled boolean DEFAULT true NOT NULL,
    priority integer DEFAULT 0 NOT NULL,
    username text,
    password text,
    api_key text,
    env_name text,
    connection_settings text,
    quota_remaining integer,
    quota_total integer,
    quota_reset_at timestamp(0) without time zone,
    vip_status boolean DEFAULT false NOT NULL,
    updated_by_id uuid,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL
);

--
-- Name: subtitle_track_settings; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.subtitle_track_settings (
    id uuid NOT NULL,
    media_file_id uuid NOT NULL,
    track_ref text NOT NULL,
    offset_ms integer DEFAULT 0 NOT NULL,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL,
    resync_state text,
    resync_score double precision,
    resync_at timestamp(0) without time zone
);

--
-- Name: subtitles; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.subtitles (
    id uuid NOT NULL,
    media_file_id uuid NOT NULL,
    language text NOT NULL,
    provider text NOT NULL,
    subtitle_hash text NOT NULL,
    file_path text NOT NULL,
    format text NOT NULL,
    rating double precision,
    download_count integer,
    hearing_impaired boolean DEFAULT false NOT NULL,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL,
    origin text DEFAULT 'provider'::text NOT NULL,
    forced boolean DEFAULT false NOT NULL
);

--
-- Name: sync_runs; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.sync_runs (
    id uuid NOT NULL,
    provider text NOT NULL,
    provider_instance_id text NOT NULL,
    user_id uuid,
    direction text,
    status text NOT NULL,
    skip_reason text,
    started_at timestamp(0) without time zone,
    finished_at timestamp(0) without time zone,
    counts text,
    error text,
    inserted_at timestamp without time zone NOT NULL,
    updated_at timestamp without time zone NOT NULL
);

--
-- Name: tracker_rule_configs; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.tracker_rule_configs (
    id uuid NOT NULL,
    tracker text NOT NULL,
    tracker_key text NOT NULL,
    seed_ratio double precision,
    seed_time integer,
    private boolean,
    updated_by_id uuid,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL,
    grab_limit integer,
    query_limit integer
);

--
-- Name: tracker_sightings; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.tracker_sightings (
    id uuid NOT NULL,
    tracker text NOT NULL,
    tracker_key text NOT NULL,
    private boolean,
    minimum_ratio double precision,
    minimum_seed_time integer,
    last_seen_at timestamp(0) without time zone NOT NULL
);

--
-- Name: transcode_jobs; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.transcode_jobs (
    id uuid NOT NULL,
    media_file_id uuid NOT NULL,
    resolution text NOT NULL,
    status text NOT NULL,
    progress double precision,
    output_path text,
    file_size bigint,
    error text,
    started_at timestamp(0) without time zone,
    completed_at timestamp(0) without time zone,
    last_accessed_at timestamp(0) without time zone,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL,
    type text DEFAULT 'download'::character varying NOT NULL,
    user_id uuid
);

--
-- Name: user_access_restrictions; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.user_access_restrictions (
    id uuid NOT NULL,
    user_id uuid NOT NULL,
    allowed_categories text[],
    max_content_age integer,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL
);

--
-- Name: user_favorites; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.user_favorites (
    id uuid NOT NULL,
    user_id uuid NOT NULL,
    media_item_id uuid NOT NULL,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL
);

--
-- Name: user_integrations; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.user_integrations (
    id uuid NOT NULL,
    user_id uuid NOT NULL,
    provider text NOT NULL,
    access_token text NOT NULL,
    refresh_token text,
    token_expires_at timestamp(0) without time zone,
    external_user_id text,
    external_username text,
    scopes text,
    enabled boolean DEFAULT true NOT NULL,
    last_synced_at timestamp(0) without time zone,
    settings jsonb DEFAULT '{}'::jsonb,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL
);

--
-- Name: user_passkeys; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.user_passkeys (
    id uuid NOT NULL,
    user_id uuid NOT NULL,
    credential_id text NOT NULL,
    public_key bytea NOT NULL,
    rp_id text NOT NULL,
    sign_count integer DEFAULT 0 NOT NULL,
    aaguid text,
    transports text DEFAULT '[]'::text NOT NULL,
    name text NOT NULL,
    last_used_at timestamp(0) without time zone,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL
);

--
-- Name: user_preferences; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.user_preferences (
    id uuid NOT NULL,
    user_id uuid NOT NULL,
    preferences jsonb DEFAULT '{}'::jsonb,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL
);

--
-- Name: user_recovery_codes; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.user_recovery_codes (
    id uuid NOT NULL,
    user_id uuid NOT NULL,
    code_hash text NOT NULL,
    used_at timestamp(0) without time zone,
    inserted_at timestamp(0) without time zone NOT NULL
);

--
-- Name: users; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.users (
    id uuid NOT NULL,
    username text,
    email text,
    password_hash text,
    oidc_sub text,
    oidc_issuer text,
    role text DEFAULT 'user'::character varying NOT NULL,
    display_name text,
    avatar_url text,
    last_login_at timestamp(0) without time zone,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL,
    username_source text,
    totp_secret_encrypted text,
    totp_enabled_at timestamp(0) without time zone,
    totp_last_used_at timestamp(0) without time zone
);

--
-- Name: watch_sync_states; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.watch_sync_states (
    id uuid NOT NULL,
    user_id uuid NOT NULL,
    provider text NOT NULL,
    provider_instance_id text NOT NULL,
    media_item_id uuid,
    episode_id uuid,
    synced_watched boolean DEFAULT false NOT NULL,
    synced_position_seconds integer,
    synced_at timestamp(0) without time zone,
    remote_last_watched_at timestamp(0) without time zone,
    inserted_at timestamp(0) without time zone NOT NULL,
    updated_at timestamp(0) without time zone NOT NULL
);

--
-- Name: error_tracker_errors id; Type: DEFAULT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.error_tracker_errors ALTER COLUMN id SET DEFAULT nextval('public.error_tracker_errors_id_seq'::regclass);

--
-- Name: error_tracker_occurrences id; Type: DEFAULT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.error_tracker_occurrences ALTER COLUMN id SET DEFAULT nextval('public.error_tracker_occurrences_id_seq'::regclass);

--
-- Name: oban_jobs id; Type: DEFAULT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.oban_jobs ALTER COLUMN id SET DEFAULT nextval('public.oban_jobs_id_seq'::regclass);

--
-- Name: api_keys api_keys_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.api_keys
    ADD CONSTRAINT api_keys_pkey PRIMARY KEY (id);

--
-- Name: audio_language_preferences audio_language_preferences_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.audio_language_preferences
    ADD CONSTRAINT audio_language_preferences_pkey PRIMARY KEY (id);

--
-- Name: calendar_feed_tokens calendar_feed_tokens_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.calendar_feed_tokens
    ADD CONSTRAINT calendar_feed_tokens_pkey PRIMARY KEY (id);

--
-- Name: cardigann_definitions cardigann_definitions_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.cardigann_definitions
    ADD CONSTRAINT cardigann_definitions_pkey PRIMARY KEY (id);

--
-- Name: cardigann_search_sessions cardigann_search_sessions_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.cardigann_search_sessions
    ADD CONSTRAINT cardigann_search_sessions_pkey PRIMARY KEY (id);

--
-- Name: collection_items collection_items_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.collection_items
    ADD CONSTRAINT collection_items_pkey PRIMARY KEY (id);

--
-- Name: collections collections_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.collections
    ADD CONSTRAINT collections_pkey PRIMARY KEY (id);

--
-- Name: config_settings config_settings_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.config_settings
    ADD CONSTRAINT config_settings_pkey PRIMARY KEY (id);

--
-- Name: continue_watching_dismissals continue_watching_dismissals_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.continue_watching_dismissals
    ADD CONSTRAINT continue_watching_dismissals_pkey PRIMARY KEY (id);

--
-- Name: custom_formats custom_formats_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.custom_formats
    ADD CONSTRAINT custom_formats_pkey PRIMARY KEY (id);

--
-- Name: custom_themes custom_themes_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.custom_themes
    ADD CONSTRAINT custom_themes_pkey PRIMARY KEY (id);

--
-- Name: discover_ignored_titles discover_ignored_titles_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.discover_ignored_titles
    ADD CONSTRAINT discover_ignored_titles_pkey PRIMARY KEY (id);

--
-- Name: download_client_configs download_client_configs_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.download_client_configs
    ADD CONSTRAINT download_client_configs_pkey PRIMARY KEY (id);

--
-- Name: downloads downloads_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.downloads
    ADD CONSTRAINT downloads_pkey PRIMARY KEY (id);

--
-- Name: episodes episodes_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.episodes
    ADD CONSTRAINT episodes_pkey PRIMARY KEY (id);

--
-- Name: error_tracker_errors error_tracker_errors_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.error_tracker_errors
    ADD CONSTRAINT error_tracker_errors_pkey PRIMARY KEY (id);

--
-- Name: error_tracker_meta error_tracker_meta_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.error_tracker_meta
    ADD CONSTRAINT error_tracker_meta_pkey PRIMARY KEY (key);

--
-- Name: error_tracker_occurrences error_tracker_occurrences_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.error_tracker_occurrences
    ADD CONSTRAINT error_tracker_occurrences_pkey PRIMARY KEY (id);

--
-- Name: events events_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.events
    ADD CONSTRAINT events_pkey PRIMARY KEY (id);

--
-- Name: import_candidates import_candidates_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.import_candidates
    ADD CONSTRAINT import_candidates_pkey PRIMARY KEY (id);

--
-- Name: import_list_items import_list_items_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.import_list_items
    ADD CONSTRAINT import_list_items_pkey PRIMARY KEY (id);

--
-- Name: import_lists import_lists_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.import_lists
    ADD CONSTRAINT import_lists_pkey PRIMARY KEY (id);

--
-- Name: import_runs import_runs_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.import_runs
    ADD CONSTRAINT import_runs_pkey PRIMARY KEY (id);

--
-- Name: indexer_configs indexer_configs_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.indexer_configs
    ADD CONSTRAINT indexer_configs_pkey PRIMARY KEY (id);

--
-- Name: indexer_search_events indexer_search_events_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.indexer_search_events
    ADD CONSTRAINT indexer_search_events_pkey PRIMARY KEY (id);

--
-- Name: library_paths library_paths_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.library_paths
    ADD CONSTRAINT library_paths_pkey PRIMARY KEY (id);

--
-- Name: library_revision_clock library_revision_clock_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.library_revision_clock
    ADD CONSTRAINT library_revision_clock_pkey PRIMARY KEY (id);

--
-- Name: media_file_episodes media_file_episodes_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.media_file_episodes
    ADD CONSTRAINT media_file_episodes_pkey PRIMARY KEY (id);

--
-- Name: media_files media_files_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.media_files
    ADD CONSTRAINT media_files_pkey PRIMARY KEY (id);

--
-- Name: media_hashes media_hashes_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.media_hashes
    ADD CONSTRAINT media_hashes_pkey PRIMARY KEY (media_file_id);

--
-- Name: media_item_revisions media_item_revisions_media_item_id_key; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.media_item_revisions
    ADD CONSTRAINT media_item_revisions_media_item_id_key UNIQUE (media_item_id);

--
-- Name: media_item_revisions media_item_revisions_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.media_item_revisions
    ADD CONSTRAINT media_item_revisions_pkey PRIMARY KEY (revision);

--
-- Name: media_items media_items_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.media_items
    ADD CONSTRAINT media_items_pkey PRIMARY KEY (id);

--
-- Name: media_requests media_requests_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.media_requests
    ADD CONSTRAINT media_requests_pkey PRIMARY KEY (id);

--
-- Name: media_segments media_segments_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.media_segments
    ADD CONSTRAINT media_segments_pkey PRIMARY KEY (id);

--
-- Name: media_server_configs media_server_configs_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.media_server_configs
    ADD CONSTRAINT media_server_configs_pkey PRIMARY KEY (id);

--
-- Name: media_server_user_links media_server_user_links_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.media_server_user_links
    ADD CONSTRAINT media_server_user_links_pkey PRIMARY KEY (id);

--
-- Name: oban_jobs non_negative_priority; Type: CHECK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE public.oban_jobs
    ADD CONSTRAINT non_negative_priority CHECK ((priority >= 0)) NOT VALID;

--
-- Name: oban_jobs oban_jobs_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.oban_jobs
    ADD CONSTRAINT oban_jobs_pkey PRIMARY KEY (id);

--
-- Name: oban_peers oban_peers_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.oban_peers
    ADD CONSTRAINT oban_peers_pkey PRIMARY KEY (name);

--
-- Name: pairing_claims pairing_claims_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.pairing_claims
    ADD CONSTRAINT pairing_claims_pkey PRIMARY KEY (id);

--
-- Name: path_mapping_configs path_mapping_configs_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.path_mapping_configs
    ADD CONSTRAINT path_mapping_configs_pkey PRIMARY KEY (id);

--
-- Name: perf_rollups perf_rollups_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.perf_rollups
    ADD CONSTRAINT perf_rollups_pkey PRIMARY KEY (id);

--
-- Name: playback_progress playback_progress_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.playback_progress
    ADD CONSTRAINT playback_progress_pkey PRIMARY KEY (id);

--
-- Name: plugin_account_links plugin_account_links_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.plugin_account_links
    ADD CONSTRAINT plugin_account_links_pkey PRIMARY KEY (id);

--
-- Name: plugin_configs plugin_configs_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.plugin_configs
    ADD CONSTRAINT plugin_configs_pkey PRIMARY KEY (id);

--
-- Name: plugin_instances plugin_instances_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.plugin_instances
    ADD CONSTRAINT plugin_instances_pkey PRIMARY KEY (id);

--
-- Name: plugin_kv plugin_kv_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.plugin_kv
    ADD CONSTRAINT plugin_kv_pkey PRIMARY KEY (id);

--
-- Name: plugin_logs plugin_logs_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.plugin_logs
    ADD CONSTRAINT plugin_logs_pkey PRIMARY KEY (id);

--
-- Name: plugin_pending_writes plugin_pending_writes_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.plugin_pending_writes
    ADD CONSTRAINT plugin_pending_writes_pkey PRIMARY KEY (id);

--
-- Name: plugin_shelf_dismissals plugin_shelf_dismissals_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.plugin_shelf_dismissals
    ADD CONSTRAINT plugin_shelf_dismissals_pkey PRIMARY KEY (id);

--
-- Name: plugin_shelf_items plugin_shelf_items_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.plugin_shelf_items
    ADD CONSTRAINT plugin_shelf_items_pkey PRIMARY KEY (id);

--
-- Name: plugin_shelves plugin_shelves_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.plugin_shelves
    ADD CONSTRAINT plugin_shelves_pkey PRIMARY KEY (id);

--
-- Name: plugin_sources plugin_sources_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.plugin_sources
    ADD CONSTRAINT plugin_sources_pkey PRIMARY KEY (id);

--
-- Name: plugin_write_grants plugin_write_grants_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.plugin_write_grants
    ADD CONSTRAINT plugin_write_grants_pkey PRIMARY KEY (id);

--
-- Name: plugin_write_journal plugin_write_journal_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.plugin_write_journal
    ADD CONSTRAINT plugin_write_journal_pkey PRIMARY KEY (id);

--
-- Name: quality_profile_custom_formats quality_profile_custom_formats_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.quality_profile_custom_formats
    ADD CONSTRAINT quality_profile_custom_formats_pkey PRIMARY KEY (id);

--
-- Name: quality_profiles quality_profiles_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.quality_profiles
    ADD CONSTRAINT quality_profiles_pkey PRIMARY KEY (id);

--
-- Name: release_blacklist release_blacklist_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.release_blacklist
    ADD CONSTRAINT release_blacklist_pkey PRIMARY KEY (id);

--
-- Name: remote_access_config remote_access_config_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.remote_access_config
    ADD CONSTRAINT remote_access_config_pkey PRIMARY KEY (id);

--
-- Name: remote_devices remote_devices_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.remote_devices
    ADD CONSTRAINT remote_devices_pkey PRIMARY KEY (id);

--
-- Name: remote_item_mappings remote_item_mappings_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.remote_item_mappings
    ADD CONSTRAINT remote_item_mappings_pkey PRIMARY KEY (id);

--
-- Name: schema_migrations schema_migrations_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.schema_migrations
    ADD CONSTRAINT schema_migrations_pkey PRIMARY KEY (version);

--
-- Name: search_backoffs search_backoffs_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.search_backoffs
    ADD CONSTRAINT search_backoffs_pkey PRIMARY KEY (id);

--
-- Name: smart_space_keeps smart_space_keeps_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.smart_space_keeps
    ADD CONSTRAINT smart_space_keeps_pkey PRIMARY KEY (id);

--
-- Name: smart_space_overrides smart_space_overrides_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.smart_space_overrides
    ADD CONSTRAINT smart_space_overrides_pkey PRIMARY KEY (id);

--
-- Name: storage_backends storage_backends_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.storage_backends
    ADD CONSTRAINT storage_backends_pkey PRIMARY KEY (id);

--
-- Name: subtitle_language_preferences subtitle_language_preferences_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.subtitle_language_preferences
    ADD CONSTRAINT subtitle_language_preferences_pkey PRIMARY KEY (id);

--
-- Name: subtitle_provider_configs subtitle_provider_configs_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.subtitle_provider_configs
    ADD CONSTRAINT subtitle_provider_configs_pkey PRIMARY KEY (id);

--
-- Name: subtitle_track_settings subtitle_track_settings_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.subtitle_track_settings
    ADD CONSTRAINT subtitle_track_settings_pkey PRIMARY KEY (id);

--
-- Name: subtitles subtitles_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.subtitles
    ADD CONSTRAINT subtitles_pkey PRIMARY KEY (id);

--
-- Name: sync_runs sync_runs_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.sync_runs
    ADD CONSTRAINT sync_runs_pkey PRIMARY KEY (id);

--
-- Name: tracker_rule_configs tracker_rule_configs_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.tracker_rule_configs
    ADD CONSTRAINT tracker_rule_configs_pkey PRIMARY KEY (id);

--
-- Name: tracker_sightings tracker_sightings_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.tracker_sightings
    ADD CONSTRAINT tracker_sightings_pkey PRIMARY KEY (id);

--
-- Name: transcode_jobs transcode_jobs_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.transcode_jobs
    ADD CONSTRAINT transcode_jobs_pkey PRIMARY KEY (id);

--
-- Name: user_access_restrictions user_access_restrictions_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.user_access_restrictions
    ADD CONSTRAINT user_access_restrictions_pkey PRIMARY KEY (id);

--
-- Name: user_favorites user_favorites_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.user_favorites
    ADD CONSTRAINT user_favorites_pkey PRIMARY KEY (id);

--
-- Name: user_integrations user_integrations_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.user_integrations
    ADD CONSTRAINT user_integrations_pkey PRIMARY KEY (id);

--
-- Name: user_passkeys user_passkeys_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.user_passkeys
    ADD CONSTRAINT user_passkeys_pkey PRIMARY KEY (id);

--
-- Name: user_preferences user_preferences_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.user_preferences
    ADD CONSTRAINT user_preferences_pkey PRIMARY KEY (id);

--
-- Name: user_recovery_codes user_recovery_codes_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.user_recovery_codes
    ADD CONSTRAINT user_recovery_codes_pkey PRIMARY KEY (id);

--
-- Name: users users_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.users
    ADD CONSTRAINT users_pkey PRIMARY KEY (id);

--
-- Name: watch_sync_states watch_sync_states_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.watch_sync_states
    ADD CONSTRAINT watch_sync_states_pkey PRIMARY KEY (id);

--
-- Name: api_keys_key_hash_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX api_keys_key_hash_index ON public.api_keys USING btree (key_hash);

--
-- Name: api_keys_key_prefix_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX api_keys_key_prefix_index ON public.api_keys USING btree (key_prefix);

--
-- Name: api_keys_user_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX api_keys_user_id_index ON public.api_keys USING btree (user_id);

--
-- Name: audio_language_preferences_user_id_media_item_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX audio_language_preferences_user_id_media_item_id_index ON public.audio_language_preferences USING btree (user_id, media_item_id);

--
-- Name: calendar_feed_tokens_token_hash_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX calendar_feed_tokens_token_hash_index ON public.calendar_feed_tokens USING btree (token_hash);

--
-- Name: calendar_feed_tokens_user_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX calendar_feed_tokens_user_id_index ON public.calendar_feed_tokens USING btree (user_id);

--
-- Name: cardigann_definitions_enabled_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX cardigann_definitions_enabled_index ON public.cardigann_definitions USING btree (enabled);

--
-- Name: cardigann_definitions_flaresolverr_enabled_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX cardigann_definitions_flaresolverr_enabled_index ON public.cardigann_definitions USING btree (flaresolverr_enabled);

--
-- Name: cardigann_definitions_flaresolverr_required_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX cardigann_definitions_flaresolverr_required_index ON public.cardigann_definitions USING btree (flaresolverr_required);

--
-- Name: cardigann_definitions_health_status_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX cardigann_definitions_health_status_index ON public.cardigann_definitions USING btree (health_status);

--
-- Name: cardigann_definitions_indexer_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX cardigann_definitions_indexer_id_index ON public.cardigann_definitions USING btree (indexer_id);

--
-- Name: cardigann_definitions_last_health_check_at_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX cardigann_definitions_last_health_check_at_index ON public.cardigann_definitions USING btree (last_health_check_at);

--
-- Name: cardigann_definitions_type_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX cardigann_definitions_type_index ON public.cardigann_definitions USING btree (type);

--
-- Name: cardigann_search_sessions_cardigann_definition_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX cardigann_search_sessions_cardigann_definition_id_index ON public.cardigann_search_sessions USING btree (cardigann_definition_id);

--
-- Name: collection_items_collection_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX collection_items_collection_id_index ON public.collection_items USING btree (collection_id);

--
-- Name: collection_items_collection_id_media_item_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX collection_items_collection_id_media_item_id_index ON public.collection_items USING btree (collection_id, media_item_id);

--
-- Name: collection_items_media_item_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX collection_items_media_item_id_index ON public.collection_items USING btree (media_item_id);

--
-- Name: collections_is_system_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX collections_is_system_index ON public.collections USING btree (is_system);

--
-- Name: collections_type_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX collections_type_index ON public.collections USING btree (type);

--
-- Name: collections_user_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX collections_user_id_index ON public.collections USING btree (user_id);

--
-- Name: collections_user_id_pinned_position_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX collections_user_id_pinned_position_index ON public.collections USING btree (user_id, pinned_position);

--
-- Name: collections_visibility_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX collections_visibility_index ON public.collections USING btree (visibility);

--
-- Name: config_settings_category_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX config_settings_category_index ON public.config_settings USING btree (category);

--
-- Name: config_settings_key_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX config_settings_key_index ON public.config_settings USING btree (key);

--
-- Name: continue_watching_dismissals_user_id_media_item_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX continue_watching_dismissals_user_id_media_item_id_index ON public.continue_watching_dismissals USING btree (user_id, media_item_id);

--
-- Name: custom_formats_slug_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX custom_formats_slug_index ON public.custom_formats USING btree (slug);

--
-- Name: custom_themes_slug_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX custom_themes_slug_index ON public.custom_themes USING btree (slug);

--
-- Name: discover_ignored_titles_user_id_media_type_provider_provider_id; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX discover_ignored_titles_user_id_media_type_provider_provider_id ON public.discover_ignored_titles USING btree (user_id, media_type, provider, provider_id);

--
-- Name: download_client_configs_enabled_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX download_client_configs_enabled_index ON public.download_client_configs USING btree (enabled);

--
-- Name: download_client_configs_name_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX download_client_configs_name_index ON public.download_client_configs USING btree (name);

--
-- Name: download_client_configs_priority_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX download_client_configs_priority_index ON public.download_client_configs USING btree (priority);

--
-- Name: download_client_configs_type_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX download_client_configs_type_index ON public.download_client_configs USING btree (type);

--
-- Name: downloads_download_client_download_client_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX downloads_download_client_download_client_id_index ON public.downloads USING btree (download_client, download_client_id);

--
-- Name: downloads_download_client_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX downloads_download_client_id_index ON public.downloads USING btree (download_client_id);

--
-- Name: downloads_episode_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX downloads_episode_id_index ON public.downloads USING btree (episode_id);

--
-- Name: downloads_import_failed_at_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX downloads_import_failed_at_index ON public.downloads USING btree (import_failed_at);

--
-- Name: downloads_import_next_retry_at_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX downloads_import_next_retry_at_index ON public.downloads USING btree (import_next_retry_at);

--
-- Name: downloads_imported_at_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX downloads_imported_at_index ON public.downloads USING btree (imported_at);

--
-- Name: downloads_inserted_at_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX downloads_inserted_at_index ON public.downloads USING btree (inserted_at);

--
-- Name: downloads_library_path_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX downloads_library_path_id_index ON public.downloads USING btree (library_path_id);

--
-- Name: downloads_match_status_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX downloads_match_status_index ON public.downloads USING btree (match_status);

--
-- Name: downloads_media_item_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX downloads_media_item_id_index ON public.downloads USING btree (media_item_id);

--
-- Name: episodes_air_date_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX episodes_air_date_index ON public.episodes USING btree (air_date);

--
-- Name: episodes_last_language_check_at_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX episodes_last_language_check_at_index ON public.episodes USING btree (last_language_check_at);

--
-- Name: episodes_last_upgrade_check_at_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX episodes_last_upgrade_check_at_index ON public.episodes USING btree (last_upgrade_check_at);

--
-- Name: episodes_media_item_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX episodes_media_item_id_index ON public.episodes USING btree (media_item_id);

--
-- Name: episodes_media_item_id_provider_episode_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX episodes_media_item_id_provider_episode_id_index ON public.episodes USING btree (media_item_id, provider_episode_id) WHERE (provider_episode_id IS NOT NULL);

--
-- Name: episodes_media_item_id_season_number_episode_number_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX episodes_media_item_id_season_number_episode_number_index ON public.episodes USING btree (media_item_id, season_number, episode_number);

--
-- Name: error_tracker_errors_fingerprint_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX error_tracker_errors_fingerprint_index ON public.error_tracker_errors USING btree (fingerprint);

--
-- Name: error_tracker_errors_last_occurrence_at_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX error_tracker_errors_last_occurrence_at_index ON public.error_tracker_errors USING btree (last_occurrence_at);

--
-- Name: error_tracker_occurrences_error_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX error_tracker_occurrences_error_id_index ON public.error_tracker_occurrences USING btree (error_id);

--
-- Name: events_actor_type_actor_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX events_actor_type_actor_id_index ON public.events USING btree (actor_type, actor_id);

--
-- Name: events_category_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX events_category_index ON public.events USING btree (category);

--
-- Name: events_category_type_inserted_at_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX events_category_type_inserted_at_index ON public.events USING btree (category, type, inserted_at);

--
-- Name: events_inserted_at_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX events_inserted_at_index ON public.events USING btree (inserted_at);

--
-- Name: events_resource_type_resource_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX events_resource_type_resource_id_index ON public.events USING btree (resource_type, resource_id);

--
-- Name: events_type_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX events_type_index ON public.events USING btree (type);

--
-- Name: import_candidates_library_path_id_anchor_key_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX import_candidates_library_path_id_anchor_key_index ON public.import_candidates USING btree (library_path_id, anchor_key);

--
-- Name: import_candidates_library_path_id_dismissed_at_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX import_candidates_library_path_id_dismissed_at_index ON public.import_candidates USING btree (library_path_id, dismissed_at);

--
-- Name: import_candidates_library_path_id_relative_path_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX import_candidates_library_path_id_relative_path_index ON public.import_candidates USING btree (library_path_id, relative_path);

--
-- Name: import_candidates_queued_op_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX import_candidates_queued_op_index ON public.import_candidates USING btree (library_path_id, queued_op) WHERE (queued_op IS NOT NULL);

--
-- Name: import_list_items_import_list_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX import_list_items_import_list_id_index ON public.import_list_items USING btree (import_list_id);

--
-- Name: import_list_items_list_tmdb_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX import_list_items_list_tmdb_unique ON public.import_list_items USING btree (import_list_id, tmdb_id);

--
-- Name: import_list_items_media_item_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX import_list_items_media_item_id_index ON public.import_list_items USING btree (media_item_id);

--
-- Name: import_list_items_status_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX import_list_items_status_index ON public.import_list_items USING btree (status);

--
-- Name: import_list_items_tmdb_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX import_list_items_tmdb_id_index ON public.import_list_items USING btree (tmdb_id);

--
-- Name: import_lists_enabled_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX import_lists_enabled_index ON public.import_lists USING btree (enabled);

--
-- Name: import_lists_media_type_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX import_lists_media_type_index ON public.import_lists USING btree (media_type);

--
-- Name: import_lists_target_collection_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX import_lists_target_collection_id_index ON public.import_lists USING btree (target_collection_id);

--
-- Name: import_lists_type_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX import_lists_type_index ON public.import_lists USING btree (type);

--
-- Name: import_lists_type_media_type_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX import_lists_type_media_type_index ON public.import_lists USING btree (type, media_type);

--
-- Name: import_runs_library_path_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX import_runs_library_path_id_index ON public.import_runs USING btree (library_path_id);

--
-- Name: import_runs_one_active_per_library_path; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX import_runs_one_active_per_library_path ON public.import_runs USING btree (library_path_id) WHERE (status = ANY (ARRAY['running'::text, 'stopping'::text]));

--
-- Name: indexer_configs_enabled_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX indexer_configs_enabled_index ON public.indexer_configs USING btree (enabled);

--
-- Name: indexer_configs_name_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX indexer_configs_name_index ON public.indexer_configs USING btree (name);

--
-- Name: indexer_configs_priority_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX indexer_configs_priority_index ON public.indexer_configs USING btree (priority);

--
-- Name: indexer_configs_type_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX indexer_configs_type_index ON public.indexer_configs USING btree (type);

--
-- Name: indexer_search_events_indexer_id_inserted_at_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX indexer_search_events_indexer_id_inserted_at_index ON public.indexer_search_events USING btree (indexer_id, inserted_at);

--
-- Name: indexer_search_events_inserted_at_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX indexer_search_events_inserted_at_index ON public.indexer_search_events USING btree (inserted_at);

--
-- Name: library_paths_monitored_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX library_paths_monitored_index ON public.library_paths USING btree (monitored);

--
-- Name: library_paths_path_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX library_paths_path_index ON public.library_paths USING btree (path);

--
-- Name: library_paths_quality_profile_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX library_paths_quality_profile_id_index ON public.library_paths USING btree (quality_profile_id);

--
-- Name: library_paths_single_default_for_movies; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX library_paths_single_default_for_movies ON public.library_paths USING btree (default_for_movies) WHERE (default_for_movies = true);

--
-- Name: library_paths_single_default_for_series; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX library_paths_single_default_for_series ON public.library_paths USING btree (default_for_series) WHERE (default_for_series = true);

--
-- Name: library_paths_type_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX library_paths_type_index ON public.library_paths USING btree (type);

--
-- Name: media_file_episodes_episode_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX media_file_episodes_episode_id_index ON public.media_file_episodes USING btree (episode_id);

--
-- Name: media_file_episodes_media_file_id_episode_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX media_file_episodes_media_file_id_episode_id_index ON public.media_file_episodes USING btree (media_file_id, episode_id);

--
-- Name: media_files_active_library_path_relative_path_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX media_files_active_library_path_relative_path_index ON public.media_files USING btree (library_path_id, relative_path) WHERE (trashed_at IS NULL);

--
-- Name: media_files_episode_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX media_files_episode_id_index ON public.media_files USING btree (episode_id);

--
-- Name: media_files_library_path_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX media_files_library_path_id_index ON public.media_files USING btree (library_path_id);

--
-- Name: media_files_library_path_id_relative_path_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX media_files_library_path_id_relative_path_index ON public.media_files USING btree (library_path_id, relative_path);

--
-- Name: media_files_media_item_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX media_files_media_item_id_index ON public.media_files USING btree (media_item_id);

--
-- Name: media_files_phash_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX media_files_phash_index ON public.media_files USING btree (phash);

--
-- Name: media_files_segment_analysis_state_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX media_files_segment_analysis_state_index ON public.media_files USING btree (segment_analysis_state);

--
-- Name: media_files_supersedes_media_file_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX media_files_supersedes_media_file_id_index ON public.media_files USING btree (supersedes_media_file_id);

--
-- Name: media_files_trashed_at_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX media_files_trashed_at_index ON public.media_files USING btree (trashed_at) WHERE (NOT (trashed_at IS NULL));

--
-- Name: media_files_unanalyzed_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX media_files_unanalyzed_idx ON public.media_files USING btree (analysis_attempts, inserted_at, id) WHERE (analyzed_at IS NULL);

--
-- Name: media_files_unresolved_idx; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX media_files_unresolved_idx ON public.media_files USING btree (library_path_id) WHERE ((media_item_id IS NULL) AND (episode_id IS NULL) AND (trashed_at IS NULL));

--
-- Name: media_hashes_opensubtitles_hash_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX media_hashes_opensubtitles_hash_index ON public.media_hashes USING btree (opensubtitles_hash);

--
-- Name: media_items_category_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX media_items_category_index ON public.media_items USING btree (category);

--
-- Name: media_items_content_rating_age_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX media_items_content_rating_age_index ON public.media_items USING btree (content_rating_age);

--
-- Name: media_items_imdb_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX media_items_imdb_id_index ON public.media_items USING btree (imdb_id);

--
-- Name: media_items_last_language_check_at_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX media_items_last_language_check_at_index ON public.media_items USING btree (last_language_check_at);

--
-- Name: media_items_last_upgrade_check_at_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX media_items_last_upgrade_check_at_index ON public.media_items USING btree (last_upgrade_check_at);

--
-- Name: media_items_library_path_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX media_items_library_path_id_index ON public.media_items USING btree (library_path_id);

--
-- Name: media_items_quality_profile_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX media_items_quality_profile_id_index ON public.media_items USING btree (quality_profile_id);

--
-- Name: media_items_title_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX media_items_title_index ON public.media_items USING btree (title);

--
-- Name: media_items_type_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX media_items_type_index ON public.media_items USING btree (type);

--
-- Name: media_items_type_tmdb_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX media_items_type_tmdb_id_index ON public.media_items USING btree (type, tmdb_id) WHERE (tmdb_id IS NOT NULL);

--
-- Name: media_items_type_tvdb_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX media_items_type_tvdb_id_index ON public.media_items USING btree (type, tvdb_id) WHERE (tvdb_id IS NOT NULL);

--
-- Name: media_requests_approved_by_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX media_requests_approved_by_id_index ON public.media_requests USING btree (approved_by_id);

--
-- Name: media_requests_imdb_id_status_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX media_requests_imdb_id_status_index ON public.media_requests USING btree (imdb_id, status);

--
-- Name: media_requests_media_item_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX media_requests_media_item_id_index ON public.media_requests USING btree (media_item_id);

--
-- Name: media_requests_media_type_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX media_requests_media_type_index ON public.media_requests USING btree (media_type);

--
-- Name: media_requests_requester_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX media_requests_requester_id_index ON public.media_requests USING btree (requester_id);

--
-- Name: media_requests_status_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX media_requests_status_index ON public.media_requests USING btree (status);

--
-- Name: media_requests_tmdb_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX media_requests_tmdb_id_index ON public.media_requests USING btree (tmdb_id);

--
-- Name: media_requests_tmdb_id_status_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX media_requests_tmdb_id_status_index ON public.media_requests USING btree (tmdb_id, status);

--
-- Name: media_requests_tvdb_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX media_requests_tvdb_id_index ON public.media_requests USING btree (tvdb_id);

--
-- Name: media_requests_type_tmdb_id_status_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX media_requests_type_tmdb_id_status_index ON public.media_requests USING btree (media_type, tmdb_id, status);

--
-- Name: media_requests_type_tvdb_id_status_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX media_requests_type_tvdb_id_status_index ON public.media_requests USING btree (media_type, tvdb_id, status);

--
-- Name: media_segments_media_file_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX media_segments_media_file_id_index ON public.media_segments USING btree (media_file_id);

--
-- Name: media_segments_media_file_id_type_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX media_segments_media_file_id_type_index ON public.media_segments USING btree (media_file_id, type) WHERE (type = ANY (ARRAY['intro'::text, 'credits'::text]));

--
-- Name: media_server_configs_enabled_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX media_server_configs_enabled_index ON public.media_server_configs USING btree (enabled);

--
-- Name: media_server_configs_machine_identifier_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX media_server_configs_machine_identifier_index ON public.media_server_configs USING btree (machine_identifier);

--
-- Name: media_server_configs_name_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX media_server_configs_name_index ON public.media_server_configs USING btree (name);

--
-- Name: media_server_configs_type_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX media_server_configs_type_index ON public.media_server_configs USING btree (type);

--
-- Name: media_server_user_links_config_remote_user_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX media_server_user_links_config_remote_user_index ON public.media_server_user_links USING btree (media_server_config_id, remote_user_id) WHERE (remote_user_id IS NOT NULL);

--
-- Name: media_server_user_links_media_server_config_id_user_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX media_server_user_links_media_server_config_id_user_id_index ON public.media_server_user_links USING btree (media_server_config_id, user_id);

--
-- Name: media_server_user_links_user_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX media_server_user_links_user_id_index ON public.media_server_user_links USING btree (user_id);

--
-- Name: oban_jobs_args_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX oban_jobs_args_index ON public.oban_jobs USING gin (args);

--
-- Name: oban_jobs_meta_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX oban_jobs_meta_index ON public.oban_jobs USING gin (meta);

--
-- Name: oban_jobs_state_cancelled_at_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX oban_jobs_state_cancelled_at_index ON public.oban_jobs USING btree (state, cancelled_at);

--
-- Name: oban_jobs_state_discarded_at_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX oban_jobs_state_discarded_at_index ON public.oban_jobs USING btree (state, discarded_at);

--
-- Name: oban_jobs_state_queue_priority_scheduled_at_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX oban_jobs_state_queue_priority_scheduled_at_id_index ON public.oban_jobs USING btree (state, queue, priority, scheduled_at, id);

--
-- Name: pairing_claims_code_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX pairing_claims_code_index ON public.pairing_claims USING btree (code);

--
-- Name: pairing_claims_device_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX pairing_claims_device_id_index ON public.pairing_claims USING btree (device_id);

--
-- Name: pairing_claims_expires_at_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX pairing_claims_expires_at_index ON public.pairing_claims USING btree (expires_at);

--
-- Name: pairing_claims_lookup_key_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX pairing_claims_lookup_key_index ON public.pairing_claims USING btree (lookup_key);

--
-- Name: pairing_claims_user_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX pairing_claims_user_id_index ON public.pairing_claims USING btree (user_id);

--
-- Name: path_mapping_configs_remote_prefix_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX path_mapping_configs_remote_prefix_index ON public.path_mapping_configs USING btree (remote_prefix);

--
-- Name: perf_rollups_hour_boot_id_metric_tags_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX perf_rollups_hour_boot_id_metric_tags_index ON public.perf_rollups USING btree (hour, boot_id, metric, tags);

--
-- Name: playback_progress_episode_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX playback_progress_episode_id_index ON public.playback_progress USING btree (episode_id);

--
-- Name: playback_progress_last_watched_at_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX playback_progress_last_watched_at_index ON public.playback_progress USING btree (last_watched_at);

--
-- Name: playback_progress_media_item_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX playback_progress_media_item_id_index ON public.playback_progress USING btree (media_item_id);

--
-- Name: playback_progress_user_episode_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX playback_progress_user_episode_unique ON public.playback_progress USING btree (user_id, episode_id) WHERE (episode_id IS NOT NULL);

--
-- Name: playback_progress_user_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX playback_progress_user_id_index ON public.playback_progress USING btree (user_id);

--
-- Name: playback_progress_user_media_item_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX playback_progress_user_media_item_unique ON public.playback_progress USING btree (user_id, media_item_id) WHERE (media_item_id IS NOT NULL);

--
-- Name: plugin_account_links_instance_credential_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX plugin_account_links_instance_credential_index ON public.plugin_account_links USING btree (instance_id, role) WHERE (role = ANY (ARRAY['owner'::text, 'endpoint'::text]));

--
-- Name: plugin_account_links_instance_external_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX plugin_account_links_instance_external_index ON public.plugin_account_links USING btree (instance_id, external_user_id) WHERE ((role = 'user'::text) AND (external_user_id IS NOT NULL));

--
-- Name: plugin_account_links_instance_user_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX plugin_account_links_instance_user_index ON public.plugin_account_links USING btree (instance_id, user_id) WHERE (user_id IS NOT NULL);

--
-- Name: plugin_account_links_plugin_slug_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX plugin_account_links_plugin_slug_index ON public.plugin_account_links USING btree (plugin_slug);

--
-- Name: plugin_account_links_user_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX plugin_account_links_user_id_index ON public.plugin_account_links USING btree (user_id);

--
-- Name: plugin_configs_enabled_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX plugin_configs_enabled_index ON public.plugin_configs USING btree (enabled);

--
-- Name: plugin_configs_plugin_source_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX plugin_configs_plugin_source_id_index ON public.plugin_configs USING btree (plugin_source_id);

--
-- Name: plugin_configs_slug_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX plugin_configs_slug_index ON public.plugin_configs USING btree (slug);

--
-- Name: plugin_instances_plugin_config_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX plugin_instances_plugin_config_id_index ON public.plugin_instances USING btree (plugin_config_id);

--
-- Name: plugin_instances_plugin_slug_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX plugin_instances_plugin_slug_index ON public.plugin_instances USING btree (plugin_slug);

--
-- Name: plugin_instances_plugin_slug_runtime_key_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX plugin_instances_plugin_slug_runtime_key_index ON public.plugin_instances USING btree (plugin_slug, runtime_key);

--
-- Name: plugin_kv_instance_id_key_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX plugin_kv_instance_id_key_index ON public.plugin_kv USING btree (instance_id, key);

--
-- Name: plugin_kv_instance_size_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX plugin_kv_instance_size_index ON public.plugin_kv USING btree (instance_id, size_bytes);

--
-- Name: plugin_kv_plugin_slug_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX plugin_kv_plugin_slug_index ON public.plugin_kv USING btree (plugin_slug);

--
-- Name: plugin_logs_instance_id_inserted_at_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX plugin_logs_instance_id_inserted_at_index ON public.plugin_logs USING btree (instance_id, inserted_at);

--
-- Name: plugin_logs_invocation_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX plugin_logs_invocation_id_index ON public.plugin_logs USING btree (invocation_id);

--
-- Name: plugin_logs_slug_inserted_at_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX plugin_logs_slug_inserted_at_index ON public.plugin_logs USING btree (slug, inserted_at);

--
-- Name: plugin_pending_writes_plugin_slug_user_id_session_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX plugin_pending_writes_plugin_slug_user_id_session_id_index ON public.plugin_pending_writes USING btree (plugin_slug, user_id, session_id);

--
-- Name: plugin_shelf_dismissals_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX plugin_shelf_dismissals_unique ON public.plugin_shelf_dismissals USING btree (plugin_slug, shelf_key, user_id, media_type, provider, provider_id);

--
-- Name: plugin_shelf_items_shelf_id_position_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX plugin_shelf_items_shelf_id_position_index ON public.plugin_shelf_items USING btree (shelf_id, "position");

--
-- Name: plugin_shelves_plugin_slug_shelf_key_user_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX plugin_shelves_plugin_slug_shelf_key_user_id_index ON public.plugin_shelves USING btree (plugin_slug, shelf_key, user_id);

--
-- Name: plugin_shelves_user_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX plugin_shelves_user_id_index ON public.plugin_shelves USING btree (user_id);

--
-- Name: plugin_sources_url_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX plugin_sources_url_index ON public.plugin_sources USING btree (url);

--
-- Name: plugin_write_grants_plugin_slug_user_id_surface_scope_session_i; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX plugin_write_grants_plugin_slug_user_id_surface_scope_session_i ON public.plugin_write_grants USING btree (plugin_slug, user_id, surface, scope, session_id);

--
-- Name: plugin_write_grants_user_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX plugin_write_grants_user_id_index ON public.plugin_write_grants USING btree (user_id);

--
-- Name: plugin_write_journal_batch_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX plugin_write_journal_batch_id_index ON public.plugin_write_journal USING btree (batch_id);

--
-- Name: plugin_write_journal_plugin_slug_user_id_inserted_at_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX plugin_write_journal_plugin_slug_user_id_inserted_at_index ON public.plugin_write_journal USING btree (plugin_slug, user_id, inserted_at);

--
-- Name: quality_profile_custom_formats_format_slug_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX quality_profile_custom_formats_format_slug_index ON public.quality_profile_custom_formats USING btree (format_slug);

--
-- Name: quality_profile_custom_formats_quality_profile_id_format_slug_i; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX quality_profile_custom_formats_quality_profile_id_format_slug_i ON public.quality_profile_custom_formats USING btree (quality_profile_id, format_slug);

--
-- Name: quality_profiles_is_system_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX quality_profiles_is_system_index ON public.quality_profiles USING btree (is_system);

--
-- Name: quality_profiles_name_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX quality_profiles_name_index ON public.quality_profiles USING btree (name);

--
-- Name: quality_profiles_version_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX quality_profiles_version_index ON public.quality_profiles USING btree (version);

--
-- Name: release_blacklist_expires_at_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX release_blacklist_expires_at_index ON public.release_blacklist USING btree (expires_at);

--
-- Name: release_blacklist_indexer_fallback_guid_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX release_blacklist_indexer_fallback_guid_index ON public.release_blacklist USING btree (indexer, fallback_guid);

--
-- Name: release_blacklist_indexer_guid_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX release_blacklist_indexer_guid_unique ON public.release_blacklist USING btree (indexer, guid);

--
-- Name: release_blacklist_info_hash_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX release_blacklist_info_hash_index ON public.release_blacklist USING btree (info_hash);

--
-- Name: remote_access_config_instance_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX remote_access_config_instance_id_index ON public.remote_access_config USING btree (instance_id);

--
-- Name: remote_devices_node_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX remote_devices_node_id_index ON public.remote_devices USING btree (node_id);

--
-- Name: remote_devices_token_hash_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX remote_devices_token_hash_index ON public.remote_devices USING btree (token_hash);

--
-- Name: remote_devices_user_id_client_device_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX remote_devices_user_id_client_device_id_index ON public.remote_devices USING btree (user_id, client_device_id);

--
-- Name: remote_devices_user_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX remote_devices_user_id_index ON public.remote_devices USING btree (user_id);

--
-- Name: remote_item_mappings_episode_copy_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX remote_item_mappings_episode_copy_index ON public.remote_item_mappings USING btree (provider, provider_instance_id, episode_id, remote_id);

--
-- Name: remote_item_mappings_movie_copy_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX remote_item_mappings_movie_copy_index ON public.remote_item_mappings USING btree (provider, provider_instance_id, media_item_id, remote_id);

--
-- Name: remote_item_mappings_provider_provider_instance_id_remote_id_in; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX remote_item_mappings_provider_provider_instance_id_remote_id_in ON public.remote_item_mappings USING btree (provider, provider_instance_id, remote_id);

--
-- Name: search_backoffs_resource_type_next_eligible_at_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX search_backoffs_resource_type_next_eligible_at_index ON public.search_backoffs USING btree (resource_type, next_eligible_at);

--
-- Name: search_backoffs_resource_unique; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX search_backoffs_resource_unique ON public.search_backoffs USING btree (resource_type, resource_id, COALESCE(season_number, '-1'::integer));

--
-- Name: smart_space_keeps_episode_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX smart_space_keeps_episode_index ON public.smart_space_keeps USING btree (episode_id) WHERE (episode_id IS NOT NULL);

--
-- Name: smart_space_keeps_media_item_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX smart_space_keeps_media_item_id_index ON public.smart_space_keeps USING btree (media_item_id);

--
-- Name: smart_space_keeps_season_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX smart_space_keeps_season_index ON public.smart_space_keeps USING btree (media_item_id, season_number) WHERE (season_number IS NOT NULL);

--
-- Name: smart_space_keeps_show_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX smart_space_keeps_show_index ON public.smart_space_keeps USING btree (media_item_id) WHERE ((season_number IS NULL) AND (episode_id IS NULL));

--
-- Name: smart_space_overrides_media_item_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX smart_space_overrides_media_item_id_index ON public.smart_space_overrides USING btree (media_item_id);

--
-- Name: storage_backends_name_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX storage_backends_name_index ON public.storage_backends USING btree (name);

--
-- Name: subtitle_language_preferences_user_id_media_item_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX subtitle_language_preferences_user_id_media_item_id_index ON public.subtitle_language_preferences USING btree (user_id, media_item_id);

--
-- Name: subtitle_provider_configs_enabled_priority_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX subtitle_provider_configs_enabled_priority_index ON public.subtitle_provider_configs USING btree (enabled, priority);

--
-- Name: subtitle_provider_configs_name_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX subtitle_provider_configs_name_index ON public.subtitle_provider_configs USING btree (name);

--
-- Name: subtitle_track_settings_media_file_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX subtitle_track_settings_media_file_id_index ON public.subtitle_track_settings USING btree (media_file_id);

--
-- Name: subtitle_track_settings_media_file_id_track_ref_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX subtitle_track_settings_media_file_id_track_ref_index ON public.subtitle_track_settings USING btree (media_file_id, track_ref);

--
-- Name: subtitles_language_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX subtitles_language_index ON public.subtitles USING btree (language);

--
-- Name: subtitles_media_file_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX subtitles_media_file_id_index ON public.subtitles USING btree (media_file_id);

--
-- Name: subtitles_media_file_id_subtitle_hash_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX subtitles_media_file_id_subtitle_hash_index ON public.subtitles USING btree (media_file_id, subtitle_hash);

--
-- Name: sync_runs_inserted_at_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX sync_runs_inserted_at_index ON public.sync_runs USING btree (inserted_at);

--
-- Name: sync_runs_provider_provider_instance_id_inserted_at_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX sync_runs_provider_provider_instance_id_inserted_at_index ON public.sync_runs USING btree (provider, provider_instance_id, inserted_at);

--
-- Name: tracker_rule_configs_tracker_key_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX tracker_rule_configs_tracker_key_index ON public.tracker_rule_configs USING btree (tracker_key);

--
-- Name: tracker_sightings_tracker_key_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX tracker_sightings_tracker_key_index ON public.tracker_sightings USING btree (tracker_key);

--
-- Name: transcode_jobs_media_file_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX transcode_jobs_media_file_id_index ON public.transcode_jobs USING btree (media_file_id);

--
-- Name: transcode_jobs_media_file_id_resolution_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX transcode_jobs_media_file_id_resolution_index ON public.transcode_jobs USING btree (media_file_id, resolution) WHERE (type = 'download'::text);

--
-- Name: transcode_jobs_status_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX transcode_jobs_status_index ON public.transcode_jobs USING btree (status);

--
-- Name: transcode_jobs_type_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX transcode_jobs_type_index ON public.transcode_jobs USING btree (type);

--
-- Name: user_access_restrictions_user_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX user_access_restrictions_user_id_index ON public.user_access_restrictions USING btree (user_id);

--
-- Name: user_favorites_media_item_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX user_favorites_media_item_id_index ON public.user_favorites USING btree (media_item_id);

--
-- Name: user_favorites_user_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX user_favorites_user_id_index ON public.user_favorites USING btree (user_id);

--
-- Name: user_favorites_user_id_media_item_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX user_favorites_user_id_media_item_id_index ON public.user_favorites USING btree (user_id, media_item_id);

--
-- Name: user_integrations_provider_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX user_integrations_provider_index ON public.user_integrations USING btree (provider);

--
-- Name: user_integrations_user_id_provider_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX user_integrations_user_id_provider_index ON public.user_integrations USING btree (user_id, provider);

--
-- Name: user_passkeys_credential_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX user_passkeys_credential_id_index ON public.user_passkeys USING btree (credential_id);

--
-- Name: user_passkeys_user_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX user_passkeys_user_id_index ON public.user_passkeys USING btree (user_id);

--
-- Name: user_preferences_user_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX user_preferences_user_id_index ON public.user_preferences USING btree (user_id);

--
-- Name: user_recovery_codes_user_id_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX user_recovery_codes_user_id_index ON public.user_recovery_codes USING btree (user_id);

--
-- Name: users_email_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX users_email_index ON public.users USING btree (email);

--
-- Name: users_oidc_sub_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX users_oidc_sub_index ON public.users USING btree (oidc_sub);

--
-- Name: users_oidc_sub_oidc_issuer_index; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX users_oidc_sub_oidc_issuer_index ON public.users USING btree (oidc_sub, oidc_issuer);

--
-- Name: users_username_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX users_username_index ON public.users USING btree (username);

--
-- Name: watch_sync_states_episode_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX watch_sync_states_episode_index ON public.watch_sync_states USING btree (user_id, provider, provider_instance_id, episode_id);

--
-- Name: watch_sync_states_movie_index; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX watch_sync_states_movie_index ON public.watch_sync_states USING btree (user_id, provider, provider_instance_id, media_item_id);

--
-- Name: downloads mydia_library_revision_downloads_delete; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER mydia_library_revision_downloads_delete AFTER DELETE ON public.downloads FOR EACH ROW EXECUTE FUNCTION public.mydia_library_revision_downloads_delete();

--
-- Name: downloads mydia_library_revision_downloads_insert; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER mydia_library_revision_downloads_insert AFTER INSERT ON public.downloads FOR EACH ROW EXECUTE FUNCTION public.mydia_library_revision_downloads_insert();

--
-- Name: downloads mydia_library_revision_downloads_update; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER mydia_library_revision_downloads_update AFTER UPDATE OF media_item_id, episode_id, completed_at, error_message ON public.downloads FOR EACH ROW WHEN (((old.media_item_id IS DISTINCT FROM new.media_item_id) OR (old.episode_id IS DISTINCT FROM new.episode_id) OR (old.completed_at IS DISTINCT FROM new.completed_at) OR (old.error_message IS DISTINCT FROM new.error_message))) EXECUTE FUNCTION public.mydia_library_revision_downloads_update();

--
-- Name: episodes mydia_library_revision_episodes_delete; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER mydia_library_revision_episodes_delete AFTER DELETE ON public.episodes FOR EACH ROW EXECUTE FUNCTION public.mydia_library_revision_episodes_delete();

--
-- Name: episodes mydia_library_revision_episodes_insert; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER mydia_library_revision_episodes_insert AFTER INSERT ON public.episodes FOR EACH ROW EXECUTE FUNCTION public.mydia_library_revision_episodes_insert();

--
-- Name: episodes mydia_library_revision_episodes_update; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER mydia_library_revision_episodes_update AFTER UPDATE OF media_item_id, season_number, episode_number, title, air_date, monitored, provider_episode_id, metadata ON public.episodes FOR EACH ROW WHEN (((old.media_item_id IS DISTINCT FROM new.media_item_id) OR (old.season_number IS DISTINCT FROM new.season_number) OR (old.episode_number IS DISTINCT FROM new.episode_number) OR (old.title IS DISTINCT FROM new.title) OR (old.air_date IS DISTINCT FROM new.air_date) OR (old.monitored IS DISTINCT FROM new.monitored) OR (old.provider_episode_id IS DISTINCT FROM new.provider_episode_id) OR (old.metadata IS DISTINCT FROM new.metadata))) EXECUTE FUNCTION public.mydia_library_revision_episodes_update();

--
-- Name: media_file_episodes mydia_library_revision_media_file_episodes_delete; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER mydia_library_revision_media_file_episodes_delete AFTER DELETE ON public.media_file_episodes FOR EACH ROW EXECUTE FUNCTION public.mydia_library_revision_media_file_episodes_delete();

--
-- Name: media_file_episodes mydia_library_revision_media_file_episodes_insert; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER mydia_library_revision_media_file_episodes_insert AFTER INSERT ON public.media_file_episodes FOR EACH ROW EXECUTE FUNCTION public.mydia_library_revision_media_file_episodes_insert();

--
-- Name: media_files mydia_library_revision_media_files_delete; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER mydia_library_revision_media_files_delete AFTER DELETE ON public.media_files FOR EACH ROW EXECUTE FUNCTION public.mydia_library_revision_media_files_delete();

--
-- Name: media_files mydia_library_revision_media_files_insert; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER mydia_library_revision_media_files_insert AFTER INSERT ON public.media_files FOR EACH ROW EXECUTE FUNCTION public.mydia_library_revision_media_files_insert();

--
-- Name: media_files mydia_library_revision_media_files_update; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER mydia_library_revision_media_files_update AFTER UPDATE OF media_item_id, episode_id, trashed_at, extra_kind ON public.media_files FOR EACH ROW WHEN (((old.media_item_id IS DISTINCT FROM new.media_item_id) OR (old.episode_id IS DISTINCT FROM new.episode_id) OR (old.trashed_at IS DISTINCT FROM new.trashed_at) OR (old.extra_kind IS DISTINCT FROM new.extra_kind))) EXECUTE FUNCTION public.mydia_library_revision_media_files_update();

--
-- Name: media_items mydia_library_revision_media_items_delete; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER mydia_library_revision_media_items_delete AFTER DELETE ON public.media_items FOR EACH ROW EXECUTE FUNCTION public.mydia_library_revision_media_items_delete();

--
-- Name: media_items mydia_library_revision_media_items_insert; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER mydia_library_revision_media_items_insert AFTER INSERT ON public.media_items FOR EACH ROW EXECUTE FUNCTION public.mydia_library_revision_media_items_insert();

--
-- Name: media_items mydia_library_revision_media_items_update; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER mydia_library_revision_media_items_update AFTER UPDATE ON public.media_items FOR EACH ROW EXECUTE FUNCTION public.mydia_library_revision_media_items_update();

--
-- Name: quality_profiles mydia_library_revision_quality_profiles_delete; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER mydia_library_revision_quality_profiles_delete BEFORE DELETE ON public.quality_profiles FOR EACH ROW EXECUTE FUNCTION public.mydia_library_revision_quality_profiles_delete();

--
-- Name: quality_profiles mydia_library_revision_quality_profiles_update; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER mydia_library_revision_quality_profiles_update AFTER UPDATE OF name ON public.quality_profiles FOR EACH ROW WHEN ((old.name IS DISTINCT FROM new.name)) EXECUTE FUNCTION public.mydia_library_revision_quality_profiles_update();

--
-- Name: api_keys api_keys_user_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.api_keys
    ADD CONSTRAINT api_keys_user_id_fkey FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;

--
-- Name: audio_language_preferences audio_language_preferences_media_item_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.audio_language_preferences
    ADD CONSTRAINT audio_language_preferences_media_item_id_fkey FOREIGN KEY (media_item_id) REFERENCES public.media_items(id) ON DELETE CASCADE;

--
-- Name: audio_language_preferences audio_language_preferences_user_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.audio_language_preferences
    ADD CONSTRAINT audio_language_preferences_user_id_fkey FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;

--
-- Name: calendar_feed_tokens calendar_feed_tokens_user_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.calendar_feed_tokens
    ADD CONSTRAINT calendar_feed_tokens_user_id_fkey FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;

--
-- Name: cardigann_search_sessions cardigann_search_sessions_cardigann_definition_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.cardigann_search_sessions
    ADD CONSTRAINT cardigann_search_sessions_cardigann_definition_id_fkey FOREIGN KEY (cardigann_definition_id) REFERENCES public.cardigann_definitions(id) ON DELETE CASCADE;

--
-- Name: collection_items collection_items_collection_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.collection_items
    ADD CONSTRAINT collection_items_collection_id_fkey FOREIGN KEY (collection_id) REFERENCES public.collections(id) ON DELETE CASCADE;

--
-- Name: collection_items collection_items_media_item_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.collection_items
    ADD CONSTRAINT collection_items_media_item_id_fkey FOREIGN KEY (media_item_id) REFERENCES public.media_items(id) ON DELETE CASCADE;

--
-- Name: collections collections_user_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.collections
    ADD CONSTRAINT collections_user_id_fkey FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;

--
-- Name: config_settings config_settings_updated_by_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.config_settings
    ADD CONSTRAINT config_settings_updated_by_id_fkey FOREIGN KEY (updated_by_id) REFERENCES public.users(id) ON DELETE SET NULL;

--
-- Name: continue_watching_dismissals continue_watching_dismissals_media_item_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.continue_watching_dismissals
    ADD CONSTRAINT continue_watching_dismissals_media_item_id_fkey FOREIGN KEY (media_item_id) REFERENCES public.media_items(id) ON DELETE CASCADE;

--
-- Name: continue_watching_dismissals continue_watching_dismissals_user_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.continue_watching_dismissals
    ADD CONSTRAINT continue_watching_dismissals_user_id_fkey FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;

--
-- Name: discover_ignored_titles discover_ignored_titles_user_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.discover_ignored_titles
    ADD CONSTRAINT discover_ignored_titles_user_id_fkey FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;

--
-- Name: download_client_configs download_client_configs_updated_by_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.download_client_configs
    ADD CONSTRAINT download_client_configs_updated_by_id_fkey FOREIGN KEY (updated_by_id) REFERENCES public.users(id) ON DELETE SET NULL;

--
-- Name: downloads downloads_episode_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.downloads
    ADD CONSTRAINT downloads_episode_id_fkey FOREIGN KEY (episode_id) REFERENCES public.episodes(id) ON DELETE SET NULL;

--
-- Name: downloads downloads_library_path_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.downloads
    ADD CONSTRAINT downloads_library_path_id_fkey FOREIGN KEY (library_path_id) REFERENCES public.library_paths(id) ON DELETE SET NULL;

--
-- Name: downloads downloads_media_item_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.downloads
    ADD CONSTRAINT downloads_media_item_id_fkey FOREIGN KEY (media_item_id) REFERENCES public.media_items(id) ON DELETE CASCADE;

--
-- Name: episodes episodes_media_item_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.episodes
    ADD CONSTRAINT episodes_media_item_id_fkey FOREIGN KEY (media_item_id) REFERENCES public.media_items(id) ON DELETE CASCADE;

--
-- Name: error_tracker_occurrences error_tracker_occurrences_error_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.error_tracker_occurrences
    ADD CONSTRAINT error_tracker_occurrences_error_id_fkey FOREIGN KEY (error_id) REFERENCES public.error_tracker_errors(id) ON DELETE CASCADE;

--
-- Name: import_candidates import_candidates_library_path_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.import_candidates
    ADD CONSTRAINT import_candidates_library_path_id_fkey FOREIGN KEY (library_path_id) REFERENCES public.library_paths(id) ON DELETE CASCADE;

--
-- Name: import_list_items import_list_items_import_list_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.import_list_items
    ADD CONSTRAINT import_list_items_import_list_id_fkey FOREIGN KEY (import_list_id) REFERENCES public.import_lists(id) ON DELETE CASCADE;

--
-- Name: import_list_items import_list_items_media_item_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.import_list_items
    ADD CONSTRAINT import_list_items_media_item_id_fkey FOREIGN KEY (media_item_id) REFERENCES public.media_items(id) ON DELETE SET NULL;

--
-- Name: import_lists import_lists_library_path_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.import_lists
    ADD CONSTRAINT import_lists_library_path_id_fkey FOREIGN KEY (library_path_id) REFERENCES public.library_paths(id) ON DELETE SET NULL;

--
-- Name: import_lists import_lists_quality_profile_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.import_lists
    ADD CONSTRAINT import_lists_quality_profile_id_fkey FOREIGN KEY (quality_profile_id) REFERENCES public.quality_profiles(id) ON DELETE SET NULL;

--
-- Name: import_lists import_lists_target_collection_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.import_lists
    ADD CONSTRAINT import_lists_target_collection_id_fkey FOREIGN KEY (target_collection_id) REFERENCES public.collections(id) ON DELETE SET NULL;

--
-- Name: import_runs import_runs_library_path_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.import_runs
    ADD CONSTRAINT import_runs_library_path_id_fkey FOREIGN KEY (library_path_id) REFERENCES public.library_paths(id) ON DELETE CASCADE;

--
-- Name: import_runs import_runs_user_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.import_runs
    ADD CONSTRAINT import_runs_user_id_fkey FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE SET NULL;

--
-- Name: indexer_configs indexer_configs_updated_by_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.indexer_configs
    ADD CONSTRAINT indexer_configs_updated_by_id_fkey FOREIGN KEY (updated_by_id) REFERENCES public.users(id) ON DELETE SET NULL;

--
-- Name: library_paths library_paths_quality_profile_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.library_paths
    ADD CONSTRAINT library_paths_quality_profile_id_fkey FOREIGN KEY (quality_profile_id) REFERENCES public.quality_profiles(id) ON DELETE SET NULL;

--
-- Name: library_paths library_paths_updated_by_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.library_paths
    ADD CONSTRAINT library_paths_updated_by_id_fkey FOREIGN KEY (updated_by_id) REFERENCES public.users(id) ON DELETE SET NULL;

--
-- Name: media_file_episodes media_file_episodes_episode_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.media_file_episodes
    ADD CONSTRAINT media_file_episodes_episode_id_fkey FOREIGN KEY (episode_id) REFERENCES public.episodes(id) ON DELETE CASCADE;

--
-- Name: media_file_episodes media_file_episodes_media_file_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.media_file_episodes
    ADD CONSTRAINT media_file_episodes_media_file_id_fkey FOREIGN KEY (media_file_id) REFERENCES public.media_files(id) ON DELETE CASCADE;

--
-- Name: media_files media_files_episode_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.media_files
    ADD CONSTRAINT media_files_episode_id_fkey FOREIGN KEY (episode_id) REFERENCES public.episodes(id);

--
-- Name: media_files media_files_library_path_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.media_files
    ADD CONSTRAINT media_files_library_path_id_fkey FOREIGN KEY (library_path_id) REFERENCES public.library_paths(id) ON DELETE CASCADE;

--
-- Name: media_files media_files_media_item_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.media_files
    ADD CONSTRAINT media_files_media_item_id_fkey FOREIGN KEY (media_item_id) REFERENCES public.media_items(id) ON DELETE CASCADE;

--
-- Name: media_files media_files_quality_profile_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.media_files
    ADD CONSTRAINT media_files_quality_profile_id_fkey FOREIGN KEY (quality_profile_id) REFERENCES public.quality_profiles(id);

--
-- Name: media_files media_files_supersedes_media_file_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.media_files
    ADD CONSTRAINT media_files_supersedes_media_file_id_fkey FOREIGN KEY (supersedes_media_file_id) REFERENCES public.media_files(id) ON DELETE SET NULL;

--
-- Name: media_hashes media_hashes_media_file_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.media_hashes
    ADD CONSTRAINT media_hashes_media_file_id_fkey FOREIGN KEY (media_file_id) REFERENCES public.media_files(id) ON DELETE CASCADE;

--
-- Name: media_items media_items_library_path_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.media_items
    ADD CONSTRAINT media_items_library_path_id_fkey FOREIGN KEY (library_path_id) REFERENCES public.library_paths(id) ON DELETE SET NULL;

--
-- Name: media_items media_items_quality_profile_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.media_items
    ADD CONSTRAINT media_items_quality_profile_id_fkey FOREIGN KEY (quality_profile_id) REFERENCES public.quality_profiles(id) ON DELETE SET NULL;

--
-- Name: media_requests media_requests_approved_by_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.media_requests
    ADD CONSTRAINT media_requests_approved_by_id_fkey FOREIGN KEY (approved_by_id) REFERENCES public.users(id) ON DELETE SET NULL;

--
-- Name: media_requests media_requests_media_item_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.media_requests
    ADD CONSTRAINT media_requests_media_item_id_fkey FOREIGN KEY (media_item_id) REFERENCES public.media_items(id) ON DELETE SET NULL;

--
-- Name: media_requests media_requests_requester_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.media_requests
    ADD CONSTRAINT media_requests_requester_id_fkey FOREIGN KEY (requester_id) REFERENCES public.users(id) ON DELETE RESTRICT;

--
-- Name: media_segments media_segments_media_file_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.media_segments
    ADD CONSTRAINT media_segments_media_file_id_fkey FOREIGN KEY (media_file_id) REFERENCES public.media_files(id) ON DELETE CASCADE;

--
-- Name: media_server_configs media_server_configs_updated_by_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.media_server_configs
    ADD CONSTRAINT media_server_configs_updated_by_id_fkey FOREIGN KEY (updated_by_id) REFERENCES public.users(id) ON DELETE SET NULL;

--
-- Name: media_server_user_links media_server_user_links_media_server_config_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.media_server_user_links
    ADD CONSTRAINT media_server_user_links_media_server_config_id_fkey FOREIGN KEY (media_server_config_id) REFERENCES public.media_server_configs(id) ON DELETE CASCADE;

--
-- Name: media_server_user_links media_server_user_links_user_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.media_server_user_links
    ADD CONSTRAINT media_server_user_links_user_id_fkey FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;

--
-- Name: pairing_claims pairing_claims_device_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.pairing_claims
    ADD CONSTRAINT pairing_claims_device_id_fkey FOREIGN KEY (device_id) REFERENCES public.remote_devices(id) ON DELETE SET NULL;

--
-- Name: pairing_claims pairing_claims_user_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.pairing_claims
    ADD CONSTRAINT pairing_claims_user_id_fkey FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;

--
-- Name: path_mapping_configs path_mapping_configs_updated_by_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.path_mapping_configs
    ADD CONSTRAINT path_mapping_configs_updated_by_id_fkey FOREIGN KEY (updated_by_id) REFERENCES public.users(id) ON DELETE SET NULL;

--
-- Name: playback_progress playback_progress_episode_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.playback_progress
    ADD CONSTRAINT playback_progress_episode_id_fkey FOREIGN KEY (episode_id) REFERENCES public.episodes(id) ON DELETE SET NULL;

--
-- Name: playback_progress playback_progress_media_item_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.playback_progress
    ADD CONSTRAINT playback_progress_media_item_id_fkey FOREIGN KEY (media_item_id) REFERENCES public.media_items(id) ON DELETE CASCADE;

--
-- Name: playback_progress playback_progress_user_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.playback_progress
    ADD CONSTRAINT playback_progress_user_id_fkey FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;

--
-- Name: plugin_account_links plugin_account_links_instance_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.plugin_account_links
    ADD CONSTRAINT plugin_account_links_instance_id_fkey FOREIGN KEY (instance_id) REFERENCES public.plugin_instances(id) ON DELETE CASCADE;

--
-- Name: plugin_account_links plugin_account_links_user_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.plugin_account_links
    ADD CONSTRAINT plugin_account_links_user_id_fkey FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;

--
-- Name: plugin_configs plugin_configs_plugin_source_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.plugin_configs
    ADD CONSTRAINT plugin_configs_plugin_source_id_fkey FOREIGN KEY (plugin_source_id) REFERENCES public.plugin_sources(id) ON DELETE SET NULL;

--
-- Name: plugin_configs plugin_configs_updated_by_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.plugin_configs
    ADD CONSTRAINT plugin_configs_updated_by_id_fkey FOREIGN KEY (updated_by_id) REFERENCES public.users(id) ON DELETE SET NULL;

--
-- Name: plugin_instances plugin_instances_plugin_config_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.plugin_instances
    ADD CONSTRAINT plugin_instances_plugin_config_id_fkey FOREIGN KEY (plugin_config_id) REFERENCES public.plugin_configs(id) ON DELETE CASCADE;

--
-- Name: plugin_kv plugin_kv_instance_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.plugin_kv
    ADD CONSTRAINT plugin_kv_instance_id_fkey FOREIGN KEY (instance_id) REFERENCES public.plugin_instances(id) ON DELETE CASCADE;

--
-- Name: plugin_kv plugin_kv_plugin_config_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.plugin_kv
    ADD CONSTRAINT plugin_kv_plugin_config_id_fkey FOREIGN KEY (plugin_config_id) REFERENCES public.plugin_configs(id) ON DELETE CASCADE;

--
-- Name: plugin_logs plugin_logs_instance_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.plugin_logs
    ADD CONSTRAINT plugin_logs_instance_id_fkey FOREIGN KEY (instance_id) REFERENCES public.plugin_instances(id) ON DELETE CASCADE;

--
-- Name: plugin_logs plugin_logs_plugin_config_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.plugin_logs
    ADD CONSTRAINT plugin_logs_plugin_config_id_fkey FOREIGN KEY (plugin_config_id) REFERENCES public.plugin_configs(id) ON DELETE CASCADE;

--
-- Name: plugin_pending_writes plugin_pending_writes_user_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.plugin_pending_writes
    ADD CONSTRAINT plugin_pending_writes_user_id_fkey FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;

--
-- Name: plugin_shelf_dismissals plugin_shelf_dismissals_user_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.plugin_shelf_dismissals
    ADD CONSTRAINT plugin_shelf_dismissals_user_id_fkey FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;

--
-- Name: plugin_shelf_items plugin_shelf_items_shelf_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.plugin_shelf_items
    ADD CONSTRAINT plugin_shelf_items_shelf_id_fkey FOREIGN KEY (shelf_id) REFERENCES public.plugin_shelves(id) ON DELETE CASCADE;

--
-- Name: plugin_shelves plugin_shelves_user_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.plugin_shelves
    ADD CONSTRAINT plugin_shelves_user_id_fkey FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;

--
-- Name: plugin_write_grants plugin_write_grants_user_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.plugin_write_grants
    ADD CONSTRAINT plugin_write_grants_user_id_fkey FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;

--
-- Name: plugin_write_journal plugin_write_journal_user_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.plugin_write_journal
    ADD CONSTRAINT plugin_write_journal_user_id_fkey FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;

--
-- Name: quality_profile_custom_formats quality_profile_custom_formats_quality_profile_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.quality_profile_custom_formats
    ADD CONSTRAINT quality_profile_custom_formats_quality_profile_id_fkey FOREIGN KEY (quality_profile_id) REFERENCES public.quality_profiles(id) ON DELETE CASCADE;

--
-- Name: remote_devices remote_devices_user_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.remote_devices
    ADD CONSTRAINT remote_devices_user_id_fkey FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;

--
-- Name: remote_item_mappings remote_item_mappings_episode_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.remote_item_mappings
    ADD CONSTRAINT remote_item_mappings_episode_id_fkey FOREIGN KEY (episode_id) REFERENCES public.episodes(id) ON DELETE CASCADE;

--
-- Name: remote_item_mappings remote_item_mappings_media_item_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.remote_item_mappings
    ADD CONSTRAINT remote_item_mappings_media_item_id_fkey FOREIGN KEY (media_item_id) REFERENCES public.media_items(id) ON DELETE CASCADE;

--
-- Name: smart_space_keeps smart_space_keeps_created_by_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.smart_space_keeps
    ADD CONSTRAINT smart_space_keeps_created_by_id_fkey FOREIGN KEY (created_by_id) REFERENCES public.users(id) ON DELETE SET NULL;

--
-- Name: smart_space_keeps smart_space_keeps_episode_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.smart_space_keeps
    ADD CONSTRAINT smart_space_keeps_episode_id_fkey FOREIGN KEY (episode_id) REFERENCES public.episodes(id) ON DELETE CASCADE;

--
-- Name: smart_space_keeps smart_space_keeps_media_item_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.smart_space_keeps
    ADD CONSTRAINT smart_space_keeps_media_item_id_fkey FOREIGN KEY (media_item_id) REFERENCES public.media_items(id) ON DELETE CASCADE;

--
-- Name: smart_space_overrides smart_space_overrides_media_item_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.smart_space_overrides
    ADD CONSTRAINT smart_space_overrides_media_item_id_fkey FOREIGN KEY (media_item_id) REFERENCES public.media_items(id) ON DELETE CASCADE;

--
-- Name: storage_backends storage_backends_updated_by_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.storage_backends
    ADD CONSTRAINT storage_backends_updated_by_id_fkey FOREIGN KEY (updated_by_id) REFERENCES public.users(id) ON DELETE SET NULL;

--
-- Name: subtitle_language_preferences subtitle_language_preferences_media_item_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.subtitle_language_preferences
    ADD CONSTRAINT subtitle_language_preferences_media_item_id_fkey FOREIGN KEY (media_item_id) REFERENCES public.media_items(id) ON DELETE CASCADE;

--
-- Name: subtitle_language_preferences subtitle_language_preferences_user_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.subtitle_language_preferences
    ADD CONSTRAINT subtitle_language_preferences_user_id_fkey FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;

--
-- Name: subtitle_provider_configs subtitle_provider_configs_updated_by_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.subtitle_provider_configs
    ADD CONSTRAINT subtitle_provider_configs_updated_by_id_fkey FOREIGN KEY (updated_by_id) REFERENCES public.users(id) ON DELETE SET NULL;

--
-- Name: subtitle_track_settings subtitle_track_settings_media_file_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.subtitle_track_settings
    ADD CONSTRAINT subtitle_track_settings_media_file_id_fkey FOREIGN KEY (media_file_id) REFERENCES public.media_files(id) ON DELETE CASCADE;

--
-- Name: subtitles subtitles_media_file_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.subtitles
    ADD CONSTRAINT subtitles_media_file_id_fkey FOREIGN KEY (media_file_id) REFERENCES public.media_files(id) ON DELETE CASCADE;

--
-- Name: sync_runs sync_runs_user_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.sync_runs
    ADD CONSTRAINT sync_runs_user_id_fkey FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;

--
-- Name: tracker_rule_configs tracker_rule_configs_updated_by_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.tracker_rule_configs
    ADD CONSTRAINT tracker_rule_configs_updated_by_id_fkey FOREIGN KEY (updated_by_id) REFERENCES public.users(id) ON DELETE SET NULL;

--
-- Name: transcode_jobs transcode_jobs_media_file_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.transcode_jobs
    ADD CONSTRAINT transcode_jobs_media_file_id_fkey FOREIGN KEY (media_file_id) REFERENCES public.media_files(id) ON DELETE CASCADE;

--
-- Name: transcode_jobs transcode_jobs_user_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.transcode_jobs
    ADD CONSTRAINT transcode_jobs_user_id_fkey FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE SET NULL;

--
-- Name: user_access_restrictions user_access_restrictions_user_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.user_access_restrictions
    ADD CONSTRAINT user_access_restrictions_user_id_fkey FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;

--
-- Name: user_favorites user_favorites_media_item_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.user_favorites
    ADD CONSTRAINT user_favorites_media_item_id_fkey FOREIGN KEY (media_item_id) REFERENCES public.media_items(id) ON DELETE CASCADE;

--
-- Name: user_favorites user_favorites_user_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.user_favorites
    ADD CONSTRAINT user_favorites_user_id_fkey FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;

--
-- Name: user_integrations user_integrations_user_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.user_integrations
    ADD CONSTRAINT user_integrations_user_id_fkey FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;

--
-- Name: user_passkeys user_passkeys_user_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.user_passkeys
    ADD CONSTRAINT user_passkeys_user_id_fkey FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;

--
-- Name: user_preferences user_preferences_user_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.user_preferences
    ADD CONSTRAINT user_preferences_user_id_fkey FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;

--
-- Name: user_recovery_codes user_recovery_codes_user_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.user_recovery_codes
    ADD CONSTRAINT user_recovery_codes_user_id_fkey FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;

--
-- Name: watch_sync_states watch_sync_states_episode_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.watch_sync_states
    ADD CONSTRAINT watch_sync_states_episode_id_fkey FOREIGN KEY (episode_id) REFERENCES public.episodes(id) ON DELETE CASCADE;

--
-- Name: watch_sync_states watch_sync_states_media_item_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.watch_sync_states
    ADD CONSTRAINT watch_sync_states_media_item_id_fkey FOREIGN KEY (media_item_id) REFERENCES public.media_items(id) ON DELETE CASCADE;

--
-- Name: watch_sync_states watch_sync_states_user_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.watch_sync_states
    ADD CONSTRAINT watch_sync_states_user_id_fkey FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;

--
-- PostgreSQL database dump complete
--

--
-- PostgreSQL database dump
--

-- Dumped from database version 17.12 (Debian 17.12-1.pgdg13+1)
-- Dumped by pg_dump version 17.12 (Debian 17.12-1.pgdg13+1)

--
-- Data for Name: schema_migrations; Type: TABLE DATA; Schema: public; Owner: -
--

INSERT INTO public.schema_migrations VALUES (20251103225445, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251103225446, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251103225447, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251104022339, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251104023000, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251104023001, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251104023003, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251104023004, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251104023006, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251104211435, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251105033610, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251105212851, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251106183710, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251106191246, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251108213827, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251108213906, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251108220600, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251109154026, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251112034834, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251114212620, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251115185757, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251115195206, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251116022802, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251116051018, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251116051145, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251116052601, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251116152505, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251118193530, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251120222936, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251124004619, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251124184927, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251124185243, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251125032719, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251125194517, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251128014213, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251128025915, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251128234700, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251128234701, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251129040242, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251129040723, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251129041017, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251129041018, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251129052609, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251129200111, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251129200227, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251206040615, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251206224051, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251207000000, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251208025951, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251208030219, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251209183656, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251209185148, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251210013242, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251210013336, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251210154247, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251213051135, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251225044807, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251225060000, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251225132113, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251226020220, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251226051714, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251226052500, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251226204340, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251228214554, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251228233655, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251228233656, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20251229080825, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260110133111, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260111001128, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260113121442, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260119193326, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260119194743, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260119223125, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260120150000, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260120200000, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260222000000, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260223000000, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260223100000, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260224023323, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260225023400, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260322000000, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260326000000, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260326025526, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260329231421, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260514073704, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260514113509, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260514131906, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260515135634, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260516152731, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260604120000, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260604120100, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260608020000, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260608030000, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260608120000, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260608120100, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260609000001, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260609000002, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260609000003, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260609000004, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260616040800, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260616120000, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260628000000, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260730000000, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260730153426, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260730160558, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260730170000, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260731000000, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260731120000, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260731130000, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260731130100, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260804120000, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260804182323, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260809202500, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260811100000, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260811105000, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260811110000, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260811120000, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260811120100, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260811130000, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260811130001, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260811172639, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260811172941, '2026-12-14 23:37:11');
INSERT INTO public.schema_migrations VALUES (20260811173217, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260811180000, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260811190000, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260812000000, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260812120000, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260812150000, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260812170000, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260812180000, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260812190000, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260813120000, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260813130000, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260813140000, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260813160000, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260813215500, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260815094137, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260815094512, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260815143726, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260815221245, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260815234517, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260817143012, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260817143147, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260817143311, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260817143452, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260817143638, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260817161500, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260817163000, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260819142737, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260819154217, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260819171204, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260819171533, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260819183042, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260820143712, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260822151843, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260823032730, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260824141207, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260824142931, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260825001815, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260826201450, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260827151000, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260828174312, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260830143721, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260901120000, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260901145004, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260901173000, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260901234336, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260902104517, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260902200319, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260902200320, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260905143000, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260905143001, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260905143012, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260905173317, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260906003007, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260910183841, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260911131949, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260912203657, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260912205942, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260912232615, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260914202511, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260915010335, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260915013905, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260915030611, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260915040110, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260915145012, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260920043400, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260920043401, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260922084004, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260924161507, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260924231512, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260929141207, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260929141855, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260929142233, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260929142410, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20260930001305, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20261002031600, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20261003004354, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20261003183450, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20261004013855, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20261007193125, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20261007211437, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20261011110156, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20261011182448, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20261011231535, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20261012195307, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20261013015421, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20261013230540, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20261015143712, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20261016200422, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20261017144407, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20261018173349, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20261023004320, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20261024164324, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20261025170251, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20261028014807, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20261029050412, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20261030221440, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20261030232004, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20261101010332, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20261111231518, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20261117153412, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20261120012842, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20261121202526, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20261123155008, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20261127191049, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20261128174841, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20261204202431, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20261210172735, '2026-12-14 23:37:12');
INSERT INTO public.schema_migrations VALUES (20261213123300, '2026-12-14 23:37:12');

--
-- PostgreSQL database dump complete
--

