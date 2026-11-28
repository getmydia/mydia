defmodule Mydia.Downloads.Client.Nzbget do
  @moduledoc """
  NZBGet download client adapter.

  Implements the download client behaviour for NZBGet using its JSON-RPC API.
  NZBGet is a lightweight, high-performance Usenet binary downloader written in C++.

  ## API Documentation

  NZBGet API: https://nzbget.net/api

  ## Authentication

  NZBGet uses HTTP Basic Authentication. The username and password are passed
  in the request headers for all API calls.

  ## Configuration

  The adapter expects the following configuration:

      config = %{
        type: :nzbget,
        host: "localhost",
        port: 6789,
        use_ssl: false,
        username: "nzbget",
        password: "tegbzn6789",
        url_base: nil,  # optional, e.g., "/nzbget"
        options: %{
          timeout: 30_000,
          connect_timeout: 5_000
        }
      }

  ## State Mapping

  NZBGet states are mapped to our internal states:

    * `DOWNLOADING`, `FETCHING` -> `:downloading`
    * `PAUSED` -> `:paused`
    * `SUCCESS/*` -> `:completed`
    * `DELETED/*`, `FAILURE/*`, `WARNING/*` -> `:error`
    * `QUEUED` -> `:downloading` (queued but counted as downloading)
    * `PP_QUEUED`, `LOADING_PARS`, `VERIFYING`, `REPAIRING`, `UNPACKING`, `MOVING` -> `:checking`

  ## JSON-RPC Protocol

  NZBGet uses JSON-RPC 2.0. All requests are POST with JSON body:

      {
        "jsonrpc": "2.0",
        "method": "version",
        "params": [],
        "id": 1
      }

  Response format:

      {
        "jsonrpc": "2.0",
        "result": "21.0",
        "id": 1
      }

  ## Priority

  NZBGet's `append` RPC accepts any integer priority. The default mapping when
  `priority_profile` is empty:

    * `:verylow`  -> `-100`
    * `:low`      -> `-50`
    * `:normal`   -> `0`
    * `:high`     -> `50`
    * `:veryhigh` -> `100`

  `priority_profile` may provide per-atom overrides. Values are passed through
  verbatim; integers are expected.
  """

  @behaviour Mydia.Downloads.Client

  @impl true
  def supported_protocols, do: [:nzb]

  alias Mydia.Net.Egress
  alias Mydia.Downloads.Client.{Error, HTTP}
  alias Mydia.Downloads.Priority
  alias Mydia.Downloads.Client.Helpers
  alias Mydia.Downloads.Structs.{ClientInfo, DownloadStatus}
  require Logger

  @default_priority_map %{
    verylow: -100,
    low: -50,
    normal: 0,
    high: 50,
    veryhigh: 100
  }

  @impl true
  def test_connection(config) do
    if config[:username] && config[:password] do
      do_test_connection(config)
    else
      {:error, Error.invalid_config("Username and password are required for NZBGet")}
    end
  end

  defp do_test_connection(config) do
    case rpc_call(config, "version", []) do
      {:ok, version} when is_binary(version) ->
        {:ok, ClientInfo.new(version: version, api_version: "JSON-RPC 2.0")}

      {:ok, result} ->
        {:error, Error.api_error("Unexpected version response", %{result: result})}

      {:error, error} ->
        {:error, error}
    end
  end

  @impl true
  def add_torrent(config, torrent, opts \\ []) do
    if config[:username] && config[:password] do
      do_add_nzb(config, torrent, opts)
    else
      {:error, Error.invalid_config("Username and password are required for NZBGet")}
    end
  end

  defp do_add_nzb(config, {:url, url}, opts) do
    # Actually, for URLs we download the NZB and send as file
    case fetch_nzb_from_url(url) do
      {:ok, nzb_content} ->
        do_add_nzb(config, {:file, nzb_content}, opts)

      {:error, _} = error ->
        error
    end
  end

  defp do_add_nzb(config, {:file, file_contents}, opts) do
    # For file uploads, we need to base64 encode the content
    # Use the title from opts if provided, otherwise fall back to "upload.nzb"
    nzb_filename =
      case Keyword.get(opts, :title) do
        nil -> "upload.nzb"
        title -> "#{title}.nzb"
      end

    nzb_content_base64 = Base.encode64(file_contents)
    category = Keyword.get(opts, :category, "")
    priority = map_priority(Keyword.get(opts, :priority), config)
    add_paused = Keyword.get(opts, :paused, false)

    params = [
      nzb_filename,
      nzb_content_base64,
      category,
      priority,
      # AddToTop
      false,
      add_paused,
      # DupeKey
      "",
      # DupeScore
      0,
      # DupeMode
      "SCORE"
    ]

    case rpc_call(config, "append", params) do
      {:ok, nzb_id} when is_integer(nzb_id) ->
        {:ok, Integer.to_string(nzb_id)}

      {:ok, result} ->
        {:error, Error.api_error("Failed to add NZB", %{result: result})}

      {:error, error} ->
        {:error, error}
    end
  end

  defp do_add_nzb(_config, {:magnet, _magnet_link}, _opts) do
    {:error, Error.invalid_torrent("NZBGet does not support magnet links (Usenet client)")}
  end

  @impl true
  def get_status(config, client_id) do
    # Convert string ID to integer for NZBGet
    nzb_id = String.to_integer(client_id)

    with {:ok, groups} <- list_groups(config),
         {:ok, history} <- list_history(config) do
      # Search in active groups first, then history
      all_items = groups ++ history

      case find_item_by_id(all_items, nzb_id) do
        nil ->
          {:error, Error.not_found("Download not found")}

        item ->
          {:ok, parse_item_status(item)}
      end
    end
  rescue
    ArgumentError ->
      {:error, Error.invalid_torrent("Invalid NZB ID format")}
  end

  @impl true
  def list_torrents(config, opts \\ []) do
    filter = Keyword.get(opts, :filter, :all)

    with {:ok, groups} <- list_groups(config),
         {:ok, history} <- list_history(config) do
      all_items = groups ++ history

      filtered_items =
        case filter do
          :all ->
            all_items

          :downloading ->
            Enum.filter(all_items, fn item ->
              status = get_in(item, ["Status"]) || ""
              status in ["DOWNLOADING", "FETCHING", "QUEUED"]
            end)

          :paused ->
            Enum.filter(all_items, fn item ->
              get_in(item, ["Status"]) == "PAUSED"
            end)

          :completed ->
            Enum.filter(all_items, fn item ->
              status = get_in(item, ["Status"]) || ""
              status_class(status) == "SUCCESS"
            end)

          :active ->
            Enum.filter(all_items, fn item ->
              status = get_in(item, ["Status"]) || ""
              status in ["DOWNLOADING", "FETCHING", "VERIFYING", "REPAIRING", "UNPACKING"]
            end)

          _ ->
            all_items
        end

      torrents = Enum.map(filtered_items, &parse_item_status/1)
      {:ok, torrents}
    end
  end

  @impl true
  def remove_torrent(config, client_id, opts \\ []) do
    if config[:username] && config[:password] do
      do_remove(config, client_id, opts)
    else
      {:error, Error.invalid_config("Username and password are required for NZBGet")}
    end
  end

  defp do_remove(config, client_id, opts) do
    nzb_id = String.to_integer(client_id)
    delete_files = Keyword.get(opts, :delete_files, false)

    # First try to remove from queue using GroupDelete
    case rpc_call(config, "editqueue", ["GroupDelete", 0, "", [nzb_id]]) do
      {:ok, true} ->
        :ok

      {:ok, false} ->
        # Not in queue, try removing from history
        remove_from_history(config, nzb_id, delete_files)

      {:error, error} ->
        {:error, error}
    end
  rescue
    ArgumentError ->
      {:error, Error.invalid_torrent("Invalid NZB ID format")}
  end

  defp remove_from_history(config, nzb_id, delete_files) do
    # HistoryDelete parameters: [NZBID, FinalDelete (deletes files)]
    case rpc_call(config, "history", ["delete", 0, "", [nzb_id]]) do
      {:ok, true} ->
        if delete_files do
          # Also delete files from disk using HistoryFinalDelete
          rpc_call(config, "history", ["finaldelete", 0, "", [nzb_id]])
        end

        :ok

      {:ok, false} ->
        {:error, Error.not_found("Download not found in queue or history")}

      {:error, error} ->
        {:error, error}
    end
  end

  @impl true
  def pause_torrent(config, client_id) do
    if config[:username] && config[:password] do
      do_pause(config, client_id)
    else
      {:error, Error.invalid_config("Username and password are required for NZBGet")}
    end
  end

  defp do_pause(config, client_id) do
    nzb_id = String.to_integer(client_id)

    # Use editqueue with GroupPause command
    case rpc_call(config, "editqueue", ["GroupPause", 0, "", [nzb_id]]) do
      {:ok, true} ->
        :ok

      {:ok, false} ->
        {:error, Error.api_error("Failed to pause download (not in queue)")}

      {:error, error} ->
        {:error, error}
    end
  rescue
    ArgumentError ->
      {:error, Error.invalid_torrent("Invalid NZB ID format")}
  end

  @impl true
  def resume_torrent(config, client_id) do
    if config[:username] && config[:password] do
      do_resume(config, client_id)
    else
      {:error, Error.invalid_config("Username and password are required for NZBGet")}
    end
  end

  defp do_resume(config, client_id) do
    nzb_id = String.to_integer(client_id)

    # Use editqueue with GroupResume command
    case rpc_call(config, "editqueue", ["GroupResume", 0, "", [nzb_id]]) do
      {:ok, true} ->
        :ok

      {:ok, false} ->
        {:error, Error.api_error("Failed to resume download (not in queue)")}

      {:error, error} ->
        {:error, error}
    end
  rescue
    ArgumentError ->
      {:error, Error.invalid_torrent("Invalid NZB ID format")}
  end

  ## Private Functions - RPC Communication

  defp rpc_call(config, method, params) do
    req = HTTP.new_request(config)
    rpc_path = build_rpc_path(config)

    request_body = %{
      jsonrpc: "2.0",
      method: method,
      params: params,
      id: :rand.uniform(1_000_000)
    }

    case HTTP.post(req, rpc_path, json: request_body) do
      {:ok, %{status: 200, body: body}} when is_map(body) ->
        case body do
          %{"result" => result} ->
            {:ok, result}

          %{"error" => error} ->
            error_message = get_in(error, ["message"]) || "Unknown RPC error"
            {:error, Error.api_error("RPC error: #{error_message}", %{error: error})}

          _ ->
            {:error, Error.parse_error("Invalid JSON-RPC response", %{body: body})}
        end

      {:ok, %{status: 401}} ->
        {:error, Error.authentication_failed("Invalid username or password")}

      {:ok, %{status: status, body: body}} ->
        {:error, Error.api_error("Unexpected response status", %{status: status, body: body})}

      {:error, error} ->
        {:error, error}
    end
  end

  defp build_rpc_path(config) do
    # "/nzbget/" would otherwise give "/nzbget//jsonrpc" (#765)
    base = String.trim_trailing(config[:url_base] || "", "/")
    "#{base}/jsonrpc"
  end

  defp list_groups(config) do
    case rpc_call(config, "listgroups", []) do
      {:ok, groups} when is_list(groups) ->
        {:ok, groups}

      {:ok, result} ->
        {:error, Error.api_error("Invalid listgroups response", %{result: result})}

      {:error, error} ->
        {:error, error}
    end
  end

  defp list_history(config) do
    # History parameters: [Hidden]
    case rpc_call(config, "history", [false]) do
      {:ok, history} when is_list(history) ->
        {:ok, history}

      {:ok, result} ->
        {:error, Error.api_error("Invalid history response", %{result: result})}

      {:error, error} ->
        {:error, error}
    end
  end

  defp find_item_by_id(items, nzb_id) do
    Enum.find(items, fn item ->
      # In groups, it's "NZBID", in history it might be "ID" or "NZBID"
      item_id = get_in(item, ["NZBID"]) || get_in(item, ["ID"])
      item_id == nzb_id
    end)
  end

  defp parse_item_status(item) do
    nzb_id = get_in(item, ["NZBID"]) || get_in(item, ["ID"]) || 0
    nzb_name = get_in(item, ["NZBName"]) || get_in(item, ["Name"]) || ""
    status = get_in(item, ["Status"]) || "UNKNOWN"

    # NZBGet reports sizes as MiB integers under FileSizeMB / RemainingSizeMB;
    # convert via the shared helper to keep arithmetic consistent across
    # adapters. Helpers.parse_size_mb_to_bytes coerces nil to 0.
    file_size_bytes = Helpers.parse_size_mb_to_bytes(get_in(item, ["FileSizeMB"]))
    remaining_size_bytes = Helpers.parse_size_mb_to_bytes(get_in(item, ["RemainingSizeMB"]))
    downloaded_size_bytes = file_size_bytes - remaining_size_bytes

    # Calculate progress
    progress =
      if file_size_bytes > 0, do: downloaded_size_bytes / file_size_bytes * 100, else: 0.0

    # Download speed (bytes per second)
    download_speed = get_in(item, ["DownloadRate"]) || 0

    # ETA is not directly provided, calculate from remaining size and speed
    eta_seconds =
      if download_speed > 0, do: div(remaining_size_bytes, download_speed), else: nil

    # Get destination path
    dest_dir = get_in(item, ["DestDir"]) || ""

    # Parse timestamps (NZBGet uses Unix timestamps)
    added_at = Helpers.parse_timestamp_unix(get_in(item, ["MinPostTime"]))

    # For history items, use the completion time
    completed_at =
      if status_class(status) == "SUCCESS" do
        Helpers.parse_timestamp_unix(get_in(item, ["HistoryTime"]))
      else
        nil
      end

    DownloadStatus.new(%{
      id: Integer.to_string(nzb_id),
      name: nzb_name,
      state: parse_state(status),
      progress: progress,
      download_speed: download_speed,
      # Usenet doesn't upload
      upload_speed: 0,
      downloaded: downloaded_size_bytes,
      # Usenet doesn't upload
      uploaded: 0,
      size: file_size_bytes,
      eta: eta_seconds,
      # Usenet doesn't have ratios
      ratio: 0.0,
      save_path: dest_dir,
      added_at: added_at,
      completed_at: completed_at
    })
  end

  defp parse_state(status) when is_binary(status) do
    case status_class(status) do
      "DOWNLOADING" -> :downloading
      "FETCHING" -> :downloading
      "QUEUED" -> :downloading
      "PAUSED" -> :paused
      "SUCCESS" -> :completed
      "DELETED" -> :error
      "FAILURE" -> :error
      "WARNING" -> :error
      "PP_QUEUED" -> :checking
      "LOADING_PARS" -> :checking
      "VERIFYING" -> :checking
      "REPAIRING" -> :checking
      "UNPACKING" -> :checking
      "MOVING" -> :checking
      "EXECUTING_SCRIPT" -> :checking
      _ -> :error
    end
  end

  defp status_class(status) when is_binary(status) do
    status
    |> String.split("/", parts: 2)
    |> hd()
  end

  defp fetch_nzb_from_url(url) do
    Logger.debug("Fetching NZB from URL: #{Helpers.redact_url(url)}")

    # Configure Req with reasonable timeouts and no retries
    # to avoid test timeouts when connecting to unreachable hosts
    case Egress.get(:indexers, url,
           connect_options: [timeout: 5000],
           receive_timeout: 10_000,
           max_retries: 0
         ) do
      {:ok, %{status: 200, body: body}} when is_binary(body) ->
        {:ok, body}

      {:ok, %{status: status}} ->
        {:error, Error.api_error("Failed to fetch NZB from URL", %{status: status, url: url})}

      {:error, exception} ->
        {:error, Error.network_error("Failed to fetch NZB: #{inspect(exception)}")}
    end
  end

  # Resolves a Priority atom into NZBGet's native integer priority. Consults
  # `config[:priority_profile]` first (per-client overrides); falls back to the
  # hardcoded default mapping (see @moduledoc) when the profile is empty or
  # doesn't contain the atom. Returns 0 (normal) when no priority is supplied
  # to preserve historical behaviour.
  defp map_priority(nil, _config), do: 0

  defp map_priority(atom, config) when atom in [:verylow, :low, :normal, :high, :veryhigh] do
    profile = Helpers.priority_profile(config)
    default = Map.fetch!(@default_priority_map, atom)
    Priority.resolve(atom, profile, default)
  end

  defp map_priority(_other, _config), do: 0
end
