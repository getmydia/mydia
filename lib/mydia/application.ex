defmodule Mydia.Application do
  # See https://hexdocs.pm/elixir/Application.html
  # for more information on OTP Applications
  @moduledoc false

  use Application

  require Logger

  # Check if running in CLI mode (quiet startup)
  defp cli_mode?, do: System.get_env("MYDIA_CLI_MODE") == "true"

  @booted_at_key {__MODULE__, :booted_at}

  @doc """
  When this node started the application, as a UTC `DateTime`.

  No Oban Lifeline runs here, so a job row left in `executing` is orphaned
  only by a crash or restart, and every job executing now was attempted after
  this time. Before `start/2` has run it falls back to the VM's start.
  """
  @spec booted_at() :: DateTime.t()
  def booted_at do
    case :persistent_term.get(@booted_at_key, nil) do
      %DateTime{} = booted_at -> booted_at
      nil -> vm_started_at()
    end
  end

  @doc false
  # Set once at start; tests override it.
  @spec put_booted_at(DateTime.t()) :: :ok
  def put_booted_at(%DateTime{} = booted_at),
    do: :persistent_term.put(@booted_at_key, booted_at)

  defp vm_started_at do
    # Both monotonic readings are in native units.
    uptime = System.monotonic_time() - :erlang.system_info(:start_time)
    uptime = System.convert_time_unit(uptime, :native, :microsecond)
    DateTime.add(DateTime.utc_now(), -uptime, :microsecond)
  end

  @impl true
  def start(_type, _args) do
    put_booted_at(DateTime.utc_now())

    # Suppress logger output in CLI mode
    if cli_mode?(), do: Logger.configure(level: :error)

    # Create ETS tables before supervision tree for O(1) token lookups
    create_ets_tables()

    # Load and validate configuration at startup
    config = load_config!()

    # Store validated config in Application environment for fast access
    Application.put_env(:mydia, :runtime_config, config)

    # Outbound proxy: cache the effective config, then route every Req call
    # through the proxy-aware adapter. Installed unconditionally; with no proxy
    # it is a pass-through. Keyword.put keeps any other default options.
    Mydia.Net.Proxy.refresh(config)
    Req.default_options(Keyword.put(Req.default_options(), :adapter, Mydia.Net.ProxyAdapter))

    # One line saying what ENABLE_PLAYER left out, before anything starts.
    Mydia.Player.log_boot_state()

    children = children()

    # Both attached before the supervisor starts: Oban is one of the children
    # Supervisor.start_link/2 is about to start, and it can begin executing
    # (and failing) jobs immediately. Attaching after start_link/2 leaves a
    # window where a job can start or fail before anything is listening. For
    # ErrorLogger the failure goes unlogged, exactly what that handler exists
    # to prevent. For Broadcaster the job is never reported to
    # Mydia.Jobs.StatusTracker, which learns jobs only from these events, so a
    # long job picked up at boot would stay out of the sidebar for its whole
    # run.
    #
    # Safe this early because neither handler needs a process until a job
    # runs. ErrorLogger only calls Logger.error. Broadcaster casts to
    # StatusTracker and enqueues failure events on Mydia.Events.Writer, and
    # both of those are children that start before Oban does.
    Mydia.Jobs.ErrorLogger.attach()
    Mydia.Jobs.Broadcaster.attach()

    # See https://hexdocs.pm/elixir/Supervisor.html
    # for other strategies and supported options
    opts = [strategy: :one_for_one, name: Mydia.Supervisor]

    with {:ok, pid} <- Supervisor.start_link(children, opts) do
      # Crash capture is handled by Tower (see Mydia.CrashReporter.TowerReporter),
      # which auto-attaches its :logger handler on application start.

      # Reset any jobs stuck in executing state from previous runs
      reset_stale_jobs()
      # Register download client adapters after supervisor has started
      Mydia.Downloads.register_clients()
      # Register indexer adapters after supervisor has started
      Mydia.Indexers.register_adapters()
      # Register metadata provider adapters
      Mydia.Metadata.register_providers()
      # Rehydrate installed WASM plugins into the runtime registry
      Mydia.Plugins.register_plugins()
      # Ensure default quality profiles exist (skip in test environment)
      if Application.get_env(:mydia, :start_health_monitors, true) do
        # First health checks, deferred until the adapters above exist.
        Mydia.Downloads.ClientHealth.refresh_all_clients()
        Mydia.Indexers.Health.refresh_all_indexers()
        ensure_default_quality_profiles()
        validate_library_paths()
        # Sync library paths and populate relative paths for media files
        Mydia.Library.StartupSync.sync_all()
        # Check for database integrity issues and queue repairs if needed
        Mydia.Library.DatabaseHealthCheck.run()
        # Lets Scope.for_user/1 skip its per-request restriction lookup on
        # installs with no restricted accounts. Until this runs the flag is
        # absent, which reads as "look it up". Never raises.
        Mydia.Accounts.refresh_access_restrictions_flag()
        # Gives an instance left without an admin (#1549) one back by
        # promoting its oldest local account.
        Mydia.Accounts.AdminGuard.restore()
        # One-shot HDR backfill. Idempotent by row state, so enqueuing on
        # every boot is harmless once the set has drained. enqueue_once/0
        # protects its own Oban.insert/1 call (never raises), matching the
        # convention DatabaseHealthCheck.run/0 and StartupSync.sync_all/0
        # already follow in this same block.
        Mydia.Jobs.HdrBackfill.enqueue_once()
        # One-shot: stored path-mapping suggestions for downloads that failed
        # with a mount mismatch before suggestions were stored (#1315).
        # Idempotent by row state; enqueue_once/0 never raises.
        Mydia.Jobs.PathMappingSuggestionBackfill.enqueue_once()
        # One-shot repair for items the metadata enricher silently re-monitored
        # before #653 was fixed. Idempotent by item state plus its own decision
        # event, but unlike HdrBackfill there is no stamp column: every boot
        # re-queries every currently-monitored item id and its recent event
        # history to find the (usually empty) remainder, so the cost scales
        # with library size for the life of the deployment rather than
        # shrinking to a cheap no-match. enqueue_once/0 protects its own
        # Oban.insert/1 call.
        Mydia.Jobs.MonitoringRepair.enqueue_once()
        # One-shot repair for TV files attached straight to their show before
        # MediaFile.changeset/2 refused that shape. Idempotent by row state:
        # once drained, this is one query returning nothing. enqueue_once/0
        # protects its own Oban.insert/1 call.
        Mydia.Jobs.ShowFileRepair.enqueue_once()
        # Derives content_rating_age for rows written before the column
        # existed. Without it every existing title stays unrated, and the first
        # age limit an admin sets hides the whole library. Idempotent by row
        # state; enqueue_once/0 never raises.
        Mydia.Jobs.ContentRatingAgeBackfill.enqueue_once()
        # Fetches a certification once for rows stored without one, which are
        # invisible to every age-limited account. Unique forever on its
        # version; enqueue_once/0 never raises.
        Mydia.Jobs.ContentRatingFetch.enqueue_once()
        # Checks for a newer Mydia release 10-60 minutes after boot.
        # enqueue_after_boot/0 never raises.
        Mydia.Jobs.UpdateCheck.enqueue_after_boot()
        # Clean up stale HLS session directories
        cleanup_stale_hls_sessions()
      end

      {:ok, pid}
    end
  end

  @doc """
  The supervision children, in start order.

  Public so the order itself can be asserted. Position is load-bearing in at
  least three places here, and `Mydia.Jobs.ImportRunReconciler` is the sharpest
  of them: its entire safety argument for reading a lingering `executing` Oban
  job as stale is that it runs before any Oban child exists. A refactor that
  moved it below `oban_children/1` would leave every other test green while
  making it release healthy, just-started jobs.

  `oban_config` is a parameter rather than a direct env read so a test can ask
  what the list looks like with Oban present. The test environment disables
  Oban (`testing: :manual`), which would otherwise make any assertion about
  ordering around it vacuously true.
  """
  @spec children(keyword()) :: [:supervisor.child_spec() | {module(), term()} | module()]
  def children(oban_config \\ Application.get_env(:mydia, Oban, [])) do
    [
      MydiaWeb.Telemetry,
      Mydia.Repo,
      # Backs up the database before the migrator touches it. Needs a live Repo
      # to ask whether migrations are pending, so it sits between the two, and
      # returns :ignore once done rather than lingering as a process.
      {Mydia.Release.MigrationBackup, skip: skip_migrations?()},
      {Ecto.Migrator,
       repos: Application.fetch_env!(:mydia, :ecto_repos), skip: skip_migrations?()},
      # Re-merges the database configuration layer, which start/2 could not read
      # because it runs before this tree exists. Must sit after the migrator: on
      # a fresh install config_settings does not exist until the migrator has
      # run. Returns :ignore once done. See the module doc.
      {Mydia.Config.Bootstrap, skip: skip_config_merge?()},
      # Runs the UTC-day revision catch-up once, after the migrator and the config
      # merge, and before the endpoint can serve a stale revision feed. Returns
      # :ignore once done. See the module doc.
      {Mydia.LibraryApi.RevisionClockBootstrap, skip: skip_revision_clock?()}
    ] ++
      [
        # Releases import runs whose coordinator died with the previous node.
        # Must run after the migrator (it queries import_runs) and before the
        # Oban child below, because "no queue has started yet" is exactly what
        # lets it read a lingering `executing` job row as an orphan rather than
        # as a healthy job this boot just picked up. Returns :ignore once done.
        Mydia.Jobs.ImportRunReconciler,
        # Re-enqueues the accept/rematch/delete drains the previous node died
        # in the middle of. Same position and for the same reason as above.
        Mydia.Jobs.ImportQueueReconciler,
        {DNSCluster, query: Application.get_env(:mydia, :dns_cluster_query) || :ignore},
        {Phoenix.PubSub, name: Mydia.PubSub},
        Mydia.Accounts.CustomThemes.CacheListener,
        # Decides which executing jobs the sidebar shows. Uses PubSub, and must
        # be up before the Oban child below: a job-start event cast to a
        # tracker that is not running yet is dropped. Starts empty and touches
        # the repo only on its reconcile tick, so it is safe in every
        # environment.
        Mydia.Jobs.StatusTracker,
        # Owns every asynchronous event insert. Must sit after the repo and
        # PubSub, which it uses, and therefore stops before them on shutdown so
        # its terminate/2 has a chance to flush what is still buffered (best
        # effort, not a guarantee; see the writer's moduledoc).
        Mydia.Events.Writer,
        # Performance metrics. After the repo and the migrator for the same
        # reason as the events writer: its flusher writes a final batch in
        # terminate/2, so it must stop before the repo does. Returns :ignore
        # when disabled.
        Mydia.Perf.Supervisor,
        # Prometheus endpoint. Returns :ignore unless MYDIA_METRICS_ENABLED.
        # Its slow poller queries the repo, so it starts after it.
        Mydia.Metrics.Supervisor,
        # Indexer search metrics. After the repo for the same reason as the
        # events writer: terminate/2 writes a final batch.
        Mydia.Indexers.SearchStats.Recorder,
        # Trackers seen in search results, for the Indexers page. After the
        # repo for the same reason: terminate/2 writes the last batch.
        Mydia.Indexers.TrackerSightings.Recorder,
        Mydia.Downloads.Client.Registry,
        # Owns the ETS table holding the derived set of client torrents Mydia
        # does not manage. init/1 only creates the table (no I/O), so unlike
        # ClientHealth this is safe to start in every environment.
        Mydia.Downloads.ExternalTorrents,
        # Last status each download client answered with, read when a page's
        # bounded poll times out. Table-only init, safe in every environment.
        Mydia.Downloads.ClientStatusCache,
        # qBittorrent session cookies, reused so polling does not evict the
        # operator's WebUI session. Table-only init, like the cache above.
        Mydia.Downloads.Client.QBittorrent.SessionCache,
        # Which Prowlarr indexers are private. Table-only init, like the
        # status cache above.
        Mydia.Indexers.Adapter.ProwlarrPrivacy,
        Mydia.Indexers.Adapter.Registry,
        Mydia.Indexers.RateLimiter,
        Mydia.Indexers.FlareSolverr.Gate,
        Mydia.Indexers.FlareSolverr.ClearanceCache,
        # Passive circuit breaker for subtitle providers. In-memory only, no DB,
        # so it is safe to start in every environment including tests.
        Mydia.Subtitles.Health,
        Mydia.Metadata.Provider.Registry,
        Mydia.Metadata.Cache,
        Mydia.Metadata.ProviderIDRegistry,
        {Task.Supervisor, name: Mydia.TaskSupervisor},
        # Supervises optimistic manual-grab pipelines (Mydia.Downloads.Grabber)
        # so grabs survive the LiveView that started them.
        {Task.Supervisor, name: Mydia.Downloads.GrabSupervisor},
        # WASM plugin platform: per-plugin pools register here and live under
        # the dynamic supervisor (see Mydia.Plugins.Host); the Agent registry
        # holds installed plugin descriptors (see Mydia.Plugins.Registry).
        Mydia.Plugins.Registry,
        {Registry, keys: :unique, name: Mydia.Plugins.PoolRegistry},
        {DynamicSupervisor, name: Mydia.Plugins.PoolSupervisor, strategy: :one_for_one},
        # Per-plugin invocation single-flight lock (U4): serializes on-event /
        # on-schedule / inline calls for one plugin so shared KV state is safe.
        Mydia.Plugins.SingleFlight,
        # Fans "events:all" out to subscribed plugins (U5). Replaces the Luerl
        # hooks manager removed in U11.
        Mydia.Plugins.Dispatcher,
        {Registry, keys: :unique, name: Mydia.Downloads.Client.Debrid.FetcherRegistry},
        {DynamicSupervisor,
         name: Mydia.Downloads.Client.Debrid.FetcherSupervisor, strategy: :one_for_one},
        Mydia.Downloads.Client.Debrid.RateLimiter,
        {Registry, keys: :unique, name: Mydia.Downloads.Seedbox.FetcherRegistry},
        {DynamicSupervisor,
         name: Mydia.Downloads.Seedbox.FetcherSupervisor, strategy: :one_for_one},
        Mydia.CrashReporter.Throttle,
        Mydia.CrashReporter.Queue,
        Mydia.Accounts.ApiKeyRateLimiter
      ] ++
      Mydia.Player.children() ++
      built_in_torrent_children() ++
      client_health_children() ++
      indexer_health_children() ++
      cardigann_engine_children() ++
      media_server_health_children() ++
      plugin_instance_health_children() ++
      health_alerts_children() ++
      oban_children(oban_config) ++
      oidc_children() ++
      [
        # Start a worker by calling: Mydia.Worker.start_link(arg)
        # {Mydia.Worker, arg},
        # Start to serve requests, typically the last entry
        MydiaWeb.Endpoint
      ]
  end

  # Tell Phoenix to update the endpoint configuration
  # whenever the application is updated.
  @impl true
  def config_change(changed, _new, removed) do
    MydiaWeb.Endpoint.config_change(changed, removed)
    :ok
  end

  # The switcher decides whether the Prowlarr wasm engine runs, and starts it
  # after boot when it was chosen; the built-in engine serves until it is
  # ready. Nothing is started when Cardigann is off.
  defp cardigann_engine_children do
    if Mydia.Indexers.CardigannFeatureFlags.enabled?(),
      do: [Mydia.Indexers.Cardigann.Wasm.Slots, Mydia.Indexers.Cardigann.EngineSwitcher],
      else: []
  end

  # The built-in torrent client reads the configured download clients, so it
  # is gated like ClientHealth: the supervisor's own process has no SQL
  # Sandbox connection under mix test. It sits after the migrator and the
  # config merge, so the read sees a migrated database. The built-in VPN runs
  # whether or not the torrent client does, and starts first.
  defp built_in_torrent_children do
    if Application.get_env(:mydia, :start_health_monitors, true) do
      [
        {DynamicSupervisor, name: Mydia.Vpn.Instances, strategy: :one_for_one},
        Mydia.Vpn.Manager,
        {DynamicSupervisor, name: Mydia.Downloads.BuiltIn.Instances, strategy: :one_for_one},
        Mydia.Downloads.BuiltIn.Manager
      ]
    else
      []
    end
  end

  # Reads the caches the health monitors above fill, so it starts after them
  # and is gated the same way.
  defp health_alerts_children do
    if Application.get_env(:mydia, :start_health_monitors, true) do
      [Mydia.Health.Alerts]
    else
      []
    end
  end

  defp client_health_children do
    # Don't start ClientHealth in test environment to avoid SQL Sandbox conflicts
    if Application.get_env(:mydia, :start_health_monitors, true) do
      [Mydia.Downloads.ClientHealth]
    else
      []
    end
  end

  defp indexer_health_children do
    # Don't start IndexerHealth in test environment to avoid SQL Sandbox conflicts
    if Application.get_env(:mydia, :start_health_monitors, true) do
      [Mydia.Indexers.Health]
    else
      []
    end
  end

  defp media_server_health_children do
    # Don't start MediaServerHealth in test environment to avoid SQL Sandbox conflicts
    if Application.get_env(:mydia, :start_health_monitors, true) do
      [Mydia.MediaServer.Health]
    else
      []
    end
  end

  defp plugin_instance_health_children do
    # Gated in test like the other health monitors: its checks touch the DB
    # from unsupervised tasks, which the SQL sandbox rejects.
    if Application.get_env(:mydia, :start_health_monitors, true) do
      [Mydia.Plugins.InstanceHealth]
    else
      []
    end
  end

  defp oban_children(oban_config) do
    # Don't start Oban in test environment to avoid pool conflicts with SQL Sandbox
    # Skip Oban if testing is manual or queues are disabled
    if Keyword.get(oban_config, :testing) == :manual or
         Keyword.get(oban_config, :queues) == false do
      []
    else
      runtime_oban =
        case Application.get_env(:mydia, :runtime_config) do
          %{oban: %Mydia.Config.Schema.Oban{} = oban} -> oban
          _ -> nil
        end

      configured_oban = Mydia.Jobs.ObanConfig.apply_runtime_config(oban_config, runtime_oban)
      final_config = Mydia.Player.prune_oban_config(configured_oban)

      [{Oban, final_config}]
    end
  end

  defp oidc_children do
    # Start OIDC provider configuration workers if configured in runtime.exs
    # This is needed because UeberauthOidcc.Application starts before runtime.exs runs,
    # so the issuers config is not available when it starts. We need to start the
    # provider workers ourselves after runtime.exs has set the configuration.
    #
    # However, in releases where runtime.exs runs before the app starts, the library
    # may already start the workers. We check if they're already running to avoid
    # "already started" errors.
    case Application.get_env(:ueberauth_oidcc, :issuers) do
      nil ->
        []

      [] ->
        []

      issuers when is_list(issuers) ->
        # Filter out issuers whose workers are already running
        issuers_to_start =
          Enum.reject(issuers, fn child_opts ->
            name = Map.fetch!(child_opts, :name)
            # Check if the worker is already registered
            case Process.whereis(name) do
              nil -> false
              _pid -> true
            end
          end)

        if issuers_to_start == [] do
          Logger.info("OIDC provider workers already running (started by library)")
          []
        else
          Logger.info(
            "Starting OIDC provider configuration workers for #{length(issuers_to_start)} issuer(s)"
          )

          for child_opts <- issuers_to_start do
            name = Map.fetch!(child_opts, :name)
            child_opts = Map.put_new(child_opts, :backoff_type, :random)
            Logger.info("  - Starting OIDC provider: #{inspect(name)}")
            Supervisor.child_spec({Oidcc.ProviderConfiguration.Worker, child_opts}, id: name)
          end
        end
    end
  end

  defp skip_migrations? do
    # By default, sqlite migrations are run when using a release
    System.get_env("RELEASE_NAME") == nil
  end

  # The merge reads config_settings from the supervisor's own process, which
  # owns no SQL Sandbox connection, so running it under `mix test` raises
  # DBConnection.OwnershipError before any test starts, and that error is
  # deliberately absent from load_database_config/1's rescue list. Same reason
  # ClientHealth, IndexerHealth and MediaServerHealth are gated in test; those
  # use `++ []` splicing because their position does not matter, while this
  # child has to stay between Ecto.Migrator and its consumers, so it stays in
  # the list and no-ops instead.
  defp skip_config_merge? do
    not Application.get_env(:mydia, :start_health_monitors, true)
  end

  # The catch-up sweep opens a transaction from the supervisor's own process,
  # which owns no SQL Sandbox connection, so running it under `mix test` raises
  # DBConnection.OwnershipError before any test starts. Like the config merge it
  # stays in the list and no-ops instead of being spliced out, because its
  # position between the migrator and the endpoint is load-bearing.
  defp skip_revision_clock? do
    not Application.get_env(:mydia, :start_health_monitors, true)
  end

  defp load_config! do
    # Phase one: no database layer. Mydia.Repo is a child of the tree this
    # config is used to build, and on a fresh install config_settings has not
    # been migrated. Mydia.Config.Bootstrap merges the database layer after
    # Ecto.Migrator.
    Mydia.Config.Loader.load!(sources: [:yaml, :env])
  end

  defp ensure_default_quality_profiles do
    case Mydia.Settings.ensure_default_quality_profiles() do
      {:ok, count} when count > 0 ->
        unless cli_mode?(), do: IO.puts("✓ Created #{count} default quality profile(s)")

      {:ok, 0} ->
        :ok

      {:error, _reason} ->
        # Database not ready yet, profiles will be created on next startup
        :ok
    end
  end

  defp validate_library_paths do
    # Validate library paths from runtime configuration
    config = Application.get_env(:mydia, :runtime_config, Mydia.Config.Schema.defaults())

    paths_to_validate = []

    # Check movies_path if configured
    paths_to_validate =
      if is_struct(config) and Map.has_key?(config, :media) and config.media.movies_path do
        [{config.media.movies_path, "movies"} | paths_to_validate]
      else
        paths_to_validate
      end

    # Check tv_path if configured
    paths_to_validate =
      if is_struct(config) and Map.has_key?(config, :media) and config.media.tv_path do
        [{config.media.tv_path, "TV shows"} | paths_to_validate]
      else
        paths_to_validate
      end

    # Validate each path
    validation_results =
      Enum.map(paths_to_validate, fn {path, media_type} ->
        validate_single_path(path, media_type)
      end)

    # Report validation results
    errors =
      Enum.filter(validation_results, fn {status, _path, _media_type, _reason} ->
        status == :error
      end)

    warnings =
      Enum.filter(validation_results, fn {status, _path, _media_type, _reason} ->
        status == :warning
      end)

    unless cli_mode?() do
      if errors != [] do
        IO.puts("\n⚠️  Library Path Validation Errors:")

        Enum.each(errors, fn {:error, path, media_type, reason} ->
          IO.puts("  ✗ #{media_type} path '#{path}': #{reason}")
        end)

        IO.puts("\nPlease fix these paths in your configuration file or environment variables.")
      end

      if warnings != [] do
        IO.puts("\n⚠️  Library Path Validation Warnings:")

        Enum.each(warnings, fn {:warning, path, media_type, reason} ->
          IO.puts("  ! #{media_type} path '#{path}': #{reason}")
        end)
      end

      if errors == [] and warnings == [] and paths_to_validate != [] do
        IO.puts("✓ All library paths validated successfully")
      end
    end

    # Return validation status
    if errors != [] do
      {:error, :invalid_library_paths}
    else
      :ok
    end
  end

  defp validate_single_path(path, media_type) do
    cond do
      is_nil(path) or path == "" ->
        {:warning, path, media_type, "path is not configured"}

      not File.exists?(path) ->
        {:error, path, media_type, "path does not exist"}

      not File.dir?(path) ->
        {:error, path, media_type, "path exists but is not a directory"}

      true ->
        # Check if path is readable
        case File.ls(path) do
          {:ok, _} ->
            {:ok, path, media_type, "valid"}

          {:error, reason} ->
            {:error, path, media_type, "path exists but is not readable: #{inspect(reason)}"}
        end
    end
  end

  defp cleanup_stale_hls_sessions do
    # Cleanup DB records for streaming jobs
    Mydia.Downloads.delete_all_streaming_jobs()

    case Mydia.Streaming.HlsCleanup.cleanup_stale_sessions() do
      {:ok, 0} ->
        :ok

      {:ok, count} ->
        unless cli_mode?(), do: IO.puts("✓ Cleaned up #{count} stale HLS session directory(ies)")

      {:error, _reason} ->
        # Don't fail startup on cleanup errors
        :ok
    end
  end

  defp reset_stale_jobs do
    # Only reset stale jobs if Oban is configured to run
    oban_config = Application.get_env(:mydia, Oban, [])

    if Keyword.get(oban_config, :testing) != :manual and
         Keyword.get(oban_config, :queues) != false do
      case Mydia.Jobs.reset_stale_executing_jobs() do
        {:ok, 0} ->
          :ok

        {:ok, count} ->
          unless cli_mode?(), do: IO.puts("✓ Reset #{count} stale job(s) to available state")
      end
    end
  end

  defp create_ets_tables do
    # Create ETS tables for O(1) media token lookups
    # These must be created before the supervision tree starts
    Mydia.Media.TokenCache.create_table()
    Mydia.RemoteAccess.LivenessThrottle.create_table()
  end
end
