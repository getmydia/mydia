defmodule Mydia.Health.Alerts.Observations do
  @moduledoc """
  Reads the fatal conditions `Mydia.Health.Alerts` watches, right now.

  Every source is already cached in memory or is a local filesystem check, so
  gathering makes no network calls:

    * the built-in torrent client's `Status` (engine, disk),
    * the built-in VPN's `Mydia.Vpn.Status`, with its config (whether
      torrents go through it, and VPN keys the YAML file still has in their
      old place),
    * `ClientHealth.status_map/0` for every download client,
    * `Indexers.Health.status_map/0` merged with
      `CardigannSummary.status_map/0`, as the home dashboard does,
    * `DirProbe.dir?/1` (`File.dir?/1` with a 5-second limit) on each
      enabled, local library root; a root that does not answer is reported
      as not responding.

  Returns `%{key => nil | observation}`. The six fixed keys are always
  present; `{:library_root_missing, id}` appears only for a failing root.

  A source that raises or exits is logged at most once an hour and its
  conditions read as clear: a broken health check must never invent a fatal
  banner.
  """

  require Logger

  alias Mydia.Downloads.BuiltIn
  alias Mydia.Downloads.BuiltIn.Status
  alias Mydia.Downloads.ClientHealth
  alias Mydia.Vpn.Config, as: VpnConfig
  alias Mydia.Vpn.Status, as: VpnStatus
  alias Mydia.Health.Alerts.{DirProbe, Evaluator}
  alias Mydia.Indexers.CardigannSummary
  alias Mydia.Settings
  alias Mydia.Settings.LibraryPath
  alias Mydia.Settings.RuntimeConfig

  @log_every_seconds 3600
  # The VPN form lives on its row in Admin, Settings.
  @vpn_fix_path "/admin/settings#vpn-settings-row"

  @spec gather(keyword()) :: Evaluator.observations()
  def gather(sources \\ default_sources()) do
    built_in = read(sources, :built_in_status, nil)
    vpn = read(sources, :vpn_status, nil)
    vpn_config = read(sources, :vpn_config, nil)
    vpn_torrent_reason = Mydia.Vpn.torrent_blocking_reason(vpn_config, vpn)
    clients = read(sources, :client_status, %{})
    indexers = read(sources, :indexer_status, %{})
    paths = read(sources, :library_paths, [])
    dir? = Keyword.fetch!(sources, :dir?)

    built_in_blocked = built_in_blocked(built_in, vpn_torrent_reason)

    %{
      built_in_blocked: built_in_blocked,
      vpn_down: vpn_down(vpn, built_in != nil and vpn_torrent_reason != nil),
      built_in_low_disk: built_in_low_disk(built_in),
      all_download_clients_down: all_clients_down(clients, built_in_blocked != nil),
      all_indexers_down: all_indexers_down(indexers),
      vpn_config_moved: vpn_config_moved(vpn_config)
    }
    |> Map.merge(missing_roots(paths, dir?))
  end

  @doc false
  def default_sources do
    [
      built_in_status: fn -> if Process.whereis(Status), do: Status.get() end,
      vpn_status: &Mydia.Vpn.status/0,
      vpn_config: &Mydia.Vpn.config/0,
      client_status: &ClientHealth.status_map/0,
      indexer_status: fn ->
        Map.merge(Mydia.Indexers.Health.status_map(), CardigannSummary.status_map())
      end,
      library_paths: fn -> Settings.list_library_paths() end,
      dir?: &DirProbe.dir?/1
    ]
  end

  defp built_in_blocked(nil, _vpn_reason), do: nil

  # While torrents are tunneled the VPN's reason comes first, as in
  # `BuiltIn.guard/3`.
  defp built_in_blocked(%Status{} = status, vpn_reason) do
    case vpn_reason || Status.blocking_reason(status) do
      nil ->
        nil

      reason ->
        %{
          title: "Downloads stopped: the built-in client is blocked",
          detail: Status.describe(reason),
          fix_path: "/admin/clients",
          immediate: immediate?(reason)
        }
    end
  end

  # When the built-in client is already blocked by the VPN, that alert names
  # the cause; a second banner would be noise.
  defp vpn_down(nil, _named_by_built_in?), do: nil
  defp vpn_down(_status, true), do: nil

  defp vpn_down(%VpnStatus{} = status, false) do
    case VpnStatus.blocking_reason(status) do
      nil ->
        nil

      reason ->
        %{
          title: "The built-in VPN is not working",
          detail: VpnStatus.describe(reason),
          fix_path: @vpn_fix_path,
          immediate: immediate?(reason)
        }
    end
  end

  # A container missing a capability stays that way until it is recreated, so
  # these skip the 10-minute grace.
  defp immediate?(reason), do: reason in Mydia.Vpn.Preflight.reasons()

  # VPN keys left under built_in_torrent in the YAML file are ignored, so the
  # VPN the operator configured there is not running.
  defp vpn_config_moved(%VpnConfig{warnings: warnings}) do
    case for({:moved_config_key, _, _} = w <- warnings, do: VpnStatus.describe(w)) do
      [] ->
        nil

      details ->
        %{
          title: "VPN settings in the YAML file are ignored",
          detail: Enum.join(details, " "),
          fix_path: @vpn_fix_path
        }
    end
  end

  defp vpn_config_moved(_config), do: nil

  defp built_in_low_disk(%Status{disk: {:low, %{free: free, reserve: reserve}}}) do
    %{
      title: "Downloads paused: low disk space",
      detail: "Free space is #{free}, below the #{reserve} reserve. Downloads are paused.",
      fix_path: "/admin/clients"
    }
  end

  defp built_in_low_disk(_), do: nil

  # When the built-in client is blocked and it is the only enabled client, the
  # built-in alert already names the cause; a second banner would be noise.
  defp all_clients_down(clients, built_in_blocked?) do
    statuses = active_statuses(clients)

    cond do
      not all_unhealthy?(statuses) ->
        nil

      built_in_blocked? and only_built_in?(clients) ->
        nil

      true ->
        %{title: "Every download client is unreachable", detail: nil, fix_path: "/admin/clients"}
    end
  end

  defp only_built_in?(clients) do
    built_in_id = RuntimeConfig.build_runtime_id(:download_client, BuiltIn.name())

    case Enum.reject(clients, fn {_id, status} -> status_of(status) == :disabled end) do
      [{^built_in_id, _}] -> true
      _ -> false
    end
  end

  defp all_indexers_down(indexers) do
    if all_unhealthy?(active_statuses(indexers)),
      do: %{title: "Every indexer is failing", detail: nil, fix_path: "/admin/indexers"}
  end

  defp missing_roots(paths, dir?) do
    for %LibraryPath{disabled: false, path: path} = lp <- paths,
        is_binary(path),
        not Mydia.Storage.s3?(path),
        result <- [dir?.(path)],
        result != true,
        into: %{} do
      {{:library_root_missing, lp.id || path},
       %{
         title: "A library folder is missing",
         detail: root_detail(path, result),
         fix_path: "/admin/library-paths"
       }}
    end
  end

  defp root_detail(path, :timeout),
    do: "#{path} is not responding. Its drive or network share may be hung."

  defp root_detail(path, _), do: "#{path} does not exist or is not a folder."

  defp active_statuses(status_map) do
    status_map
    |> Map.values()
    |> Enum.map(&status_of/1)
    |> Enum.reject(&(&1 == :disabled))
  end

  defp status_of(%{status: status}), do: status
  defp status_of(status) when is_atom(status), do: status

  defp all_unhealthy?([]), do: false
  defp all_unhealthy?(statuses), do: Enum.all?(statuses, &(&1 == :unhealthy))

  # A source left out (tests) reads as the fallback.
  defp read(sources, name, fallback) do
    Keyword.get(sources, name, fn -> fallback end).()
  rescue
    e ->
      log_failure(name, Exception.message(e))
      fallback
  catch
    kind, reason ->
      log_failure(name, inspect({kind, reason}))
      fallback
  end

  defp log_failure(name, message) do
    key = {__MODULE__, :last_logged, name}
    now = System.monotonic_time(:second)
    last = :persistent_term.get(key, nil)

    if is_nil(last) or now - last >= @log_every_seconds do
      :persistent_term.put(key, now)
      Logger.warning("Health alerts could not read #{name}: #{message}")
    end
  end
end
