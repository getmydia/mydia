defmodule Mydia.Vpn.SettingsFile do
  @moduledoc """
  Renders and writes `settings.env`, the file the root-side gluetun loop
  reads (one `KEY=value` per line, no quoting, no shell evaluation).

  Keys are written in the loop's allowlist order, `VPN_ENABLED` first and
  `TUNNEL_TORRENTS` (`1` or `0`, from `built_in_torrent.through_vpn`) last.
  `CONTROL_PORT`, `PROXY_PORT` and `API_PORT` come just before it.
  Fields whose environment variable is set are left out: those values reach
  gluetun from the root's own environment and are never copied to disk. Nil
  and blank fields are left out too. The file is written atomically (temp
  file, then rename) with mode 600 in a mode 700 directory, and not at all
  when it already holds the same bytes.
  """

  alias Mydia.Config.Schema.Vpn
  alias Mydia.Vpn.Config

  # In a subdirectory of its own: the root-side loop never opens anything
  # under /config itself; it reads this file as mydia.
  @file_name "settings/settings.env"

  # The root-side loop hashes only this much of the file
  # (docker/vpn-preflight.sh), so a longer file could never match the hash
  # the Vpn gate waits for.
  @max_bytes 65_536

  # {section field, gluetun key}, in the loop's allowlist order.
  @fields [
    provider: "VPN_SERVICE_PROVIDER",
    type: "VPN_TYPE",
    openvpn_user: "OPENVPN_USER",
    openvpn_password: "OPENVPN_PASSWORD",
    wireguard_private_key: "WIREGUARD_PRIVATE_KEY",
    wireguard_addresses: "WIREGUARD_ADDRESSES",
    server_countries: "SERVER_COUNTRIES",
    server_regions: "SERVER_REGIONS",
    server_cities: "SERVER_CITIES",
    server_hostnames: "SERVER_HOSTNAMES",
    port_forwarding: "VPN_PORT_FORWARDING"
  ]

  @doc "Where the settings file lives."
  @spec path(Config.t()) :: Path.t()
  def path(%Config{gluetun_dir: dir}), do: Path.join(dir, @file_name)

  @doc "Lowercase SHA-256 hex of the file content."
  @spec hash(binary()) :: String.t()
  def hash(content), do: :crypto.hash(:sha256, content) |> Base.encode16(case: :lower)

  @doc """
  The file content for this config. `env` is the process environment (a map),
  used only to tell which fields come from env. Raises `ArgumentError` when a
  value contains a newline, or when the content is over the 65536 bytes the
  root-side loop reads; the message never includes a value.
  """
  @spec render(Config.t(), %{String.t() => String.t()}) :: String.t()
  def render(%Config{enabled?: true, section: section} = config, env) do
    env_vars = Vpn.env_vars()

    lines =
      for {field, key} <- @fields,
          not env_set?(env, Keyword.fetch!(env_vars, field)),
          value = value(field, Map.fetch!(section, field)),
          value != nil do
        if String.contains?(value, ["\n", "\r"]) do
          raise ArgumentError, "VPN setting #{key} contains a line break"
        end

        "#{key}=#{value}\n"
      end

    ports =
      for {field, key} <- [control_port: "CONTROL_PORT", proxy_port: "PROXY_PORT"],
          not env_set?(env, Keyword.fetch!(env_vars, field)),
          do: "#{key}=#{Map.fetch!(config, field)}\n"

    # The loop does not read MYDIA_TORRENT_API_PORT, so this is always written.
    ports = ports ++ ["API_PORT=#{config.api_port}\n"]

    tunnel = if config.tunnel_torrents?, do: "TUNNEL_TORRENTS=1\n", else: "TUNNEL_TORRENTS=0\n"
    content = IO.iodata_to_binary(["VPN_ENABLED=true\n", lines, ports, tunnel])

    if byte_size(content) > @max_bytes do
      raise ArgumentError,
            "VPN settings are #{byte_size(content)} bytes, over the #{@max_bytes} the VPN service reads"
    end

    content
  end

  def render(%Config{}, _env), do: "VPN_ENABLED=false\n"

  @doc """
  Writes the file for this config and returns the content hash. Skips the
  write when the file already holds identical bytes.
  """
  @spec write(Config.t(), %{String.t() => String.t()}) ::
          {:ok, String.t()} | {:error, {:vpn_settings_write_failed, atom()}}
  def write(%Config{} = config, env) do
    content = render(config, env)
    target = path(config)

    with :ok <- private_dir(Path.dirname(target)),
         :ok <- unless_unchanged(target, content),
         :ok <- atomic_write(target, content) do
      {:ok, hash(content)}
    else
      :unchanged -> {:ok, hash(content)}
      {:error, posix} -> {:error, {:vpn_settings_write_failed, posix}}
    end
  end

  defp unless_unchanged(target, content) do
    case File.read(target) do
      {:ok, ^content} -> :unchanged
      _ -> :ok
    end
  end

  # 0700 whatever the umask or an earlier mode, so no other account can reach
  # the file. The root-side loop reads it as mydia, the owner.
  defp private_dir(dir) do
    with :ok <- File.mkdir_p(dir), do: File.chmod(dir, 0o700)
  end

  # The temp file is narrowed to 0600 while still empty, so the secrets are
  # never in a file with the umask's wider mode.
  defp atomic_write(target, content) do
    tmp = "#{target}.#{System.unique_integer([:positive])}.tmp"

    with {:ok, io} <- File.open(tmp, [:write, :exclusive, :binary]),
         :ok <- write_private(io, tmp, content),
         :ok <- File.rename(tmp, target) do
      :ok
    else
      {:error, _} = error ->
        File.rm(tmp)
        error
    end
  end

  defp write_private(io, tmp, content) do
    with :ok <- File.chmod(tmp, 0o600) do
      IO.binwrite(io, content)
    end
  after
    File.close(io)
  end

  defp env_set?(env, name) do
    case Map.get(env, name) do
      value when is_binary(value) -> String.trim(value) != ""
      _ -> false
    end
  end

  defp value(:port_forwarding, true), do: "on"
  defp value(:port_forwarding, _), do: nil

  defp value(_field, value) when is_binary(value) do
    if String.trim(value) == "", do: nil, else: value
  end

  defp value(_field, _), do: nil
end
