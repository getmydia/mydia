defmodule Mydia.Vpn.Config do
  @moduledoc """
  Builds the built-in VPN's settings from the layered runtime config: the
  `vpn` section (`Mydia.Config.Schema.Vpn`) and
  `built_in_torrent.through_vpn`.

  Pure: callers pass the sections and the environment, so tests never touch
  global env. Values come from the section; the environment is read only for
  the reserved-variable warnings, `MYDIA_VPN_VPN_INTERFACE` and
  `env_vpn_names`.

  The VPN runs whether or not the built-in torrent client does. `through_vpn`
  only decides whether torrents use it (`tunnel_torrents?`); gluetun's proxy is
  tunneled either way.
  """

  alias Mydia.Config.Schema.Vpn

  # Gluetun variables Mydia sets itself, so a `MYDIA_VPN_` copy of one in the
  # container environment would fight it.
  @reserved ~w(HTTP_CONTROL_SERVER_ADDRESS HTTP_CONTROL_SERVER_AUTH_DEFAULT_ROLE HTTP_CONTROL_SERVER_AUTH_CONFIG_FILEPATH DNS_ADDRESS DNS_SERVER HTTPPROXY HTTPPROXY_LISTENING_ADDRESS HTTPPROXY_STEALTH HTTPPROXY_USER HTTPPROXY_PASSWORD FIREWALL FIREWALL_ENABLED_DISABLING_IT_SHOOTS_YOU_IN_YOUR_FOOT OPENVPN_PROCESS_USER OPENVPN_ROOT)
  # The root loop drops every MYDIA_VPN_ variable with these prefixes too
  # (docker/vpn-preflight.sh, run_with_gluetun_env): gluetun's firewall is
  # forced on and its proxy is Mydia's. FIREWALL_VPN_INPUT_PORTS (a port
  # forwarded by hand at the provider) is the one the loop passes through.
  @reserved_prefixes ~w(FIREWALL_ HTTPPROXY_)
  @passed_through ~w(FIREWALL_VPN_INPUT_PORTS)
  @default_port 51413
  @default_control_port %Vpn{}.control_port
  @default_proxy_port %Vpn{}.proxy_port
  @default_api_port 3030
  @default_gluetun_dir "/config/gluetun"

  @type t :: %__MODULE__{
          enabled?: boolean(),
          provider: String.t() | nil,
          type: String.t() | nil,
          section: Vpn.t(),
          interface: String.t(),
          env_vpn_names: [String.t()],
          gluetun_dir: String.t(),
          tunnel_torrents?: boolean(),
          port: pos_integer(),
          control_port: pos_integer(),
          proxy_port: pos_integer(),
          api_port: pos_integer(),
          warnings: [term()]
        }

  defstruct enabled?: false,
            provider: nil,
            type: nil,
            section: %Vpn{},
            interface: "tun0",
            env_vpn_names: [],
            gluetun_dir: @default_gluetun_dir,
            tunnel_torrents?: true,
            port: @default_port,
            control_port: @default_control_port,
            proxy_port: @default_proxy_port,
            api_port: @default_api_port,
            warnings: []

  @doc """
  The VPN's config. `through_vpn` is `built_in_torrent.through_vpn`; only an
  explicit `false` keeps torrents off the tunnel.

  Options: `:api_port`, the built-in client's rqbit API port
  (`built_in_torrent.api_port`, default 3030), which the settings file hands to
  the root-side loop; `:port`, the built-in client's static listen port
  (`built_in_torrent.listen_port`, default 51413), which the gate falls back to
  when no port is forwarded; `:moved_keys`, the `{old, new}` pairs of
  `built_in_torrent.vpn_*` YAML keys the loader ignored
  (`Mydia.Config.Loader.YamlMigrations.moved_vpn_keys/0`), each a
  `{:moved_config_key, old, new}` warning.
  """
  @spec from_runtime(Vpn.t(), boolean() | nil, %{String.t() => String.t()}, keyword()) :: t()
  def from_runtime(%Vpn{} = section, through_vpn, env, opts \\ []) do
    %__MODULE__{
      enabled?: section.enabled == true,
      provider: blank_to_nil(section.provider),
      type: blank_to_nil(section.type),
      section: section,
      interface: interface(section, env),
      env_vpn_names: env_vpn_names(env),
      tunnel_torrents?: through_vpn != false,
      port: Keyword.get(opts, :port) || @default_port,
      control_port: section.control_port || @default_control_port,
      proxy_port: section.proxy_port || @default_proxy_port,
      api_port: Keyword.get(opts, :api_port) || @default_api_port,
      warnings: reserved_warnings(env) ++ moved_warnings(Keyword.get(opts, :moved_keys, []))
    }
  end

  @doc """
  What `Mydia.Vpn.Manager` compares to decide whether a reload replaces the
  VPN tree: the config minus `warnings`. With the VPN off nothing runs, so
  every off config has the same key, and the static port only matters while
  torrents are tunneled.
  """
  @spec restart_key(t()) :: map()
  def restart_key(%__MODULE__{enabled?: false}), do: %{enabled?: false}

  def restart_key(%__MODULE__{} = config) do
    key =
      config
      |> Map.from_struct()
      |> Map.delete(:warnings)
      |> Map.update!(:section, &Map.from_struct/1)

    if config.tunnel_torrents?, do: key, else: Map.delete(key, :port)
  end

  @doc "The base URL of gluetun's control server, on its loopback forward."
  @spec control_url(t()) :: String.t()
  def control_url(%__MODULE__{control_port: port}), do: "http://127.0.0.1:#{port}"

  @doc "gluetun's HTTP proxy as a Mint/Finch `:proxy` tuple."
  @spec proxy_tuple(t()) :: {:http, String.t(), pos_integer(), []}
  def proxy_tuple(%__MODULE__{proxy_port: port}), do: {:http, "127.0.0.1", port, []}

  @doc """
  The `proxy-authorization` header for gluetun's proxy, from
  `<gluetun_dir>/proxyauth` (`user:password`, written by the root loop at
  each boot), or `:error` when the file is missing, unreadable or malformed.
  """
  @spec proxy_auth_headers(Path.t()) :: {:ok, [{String.t(), String.t()}]} | :error
  def proxy_auth_headers(gluetun_dir) do
    with {:ok, body} <- File.read(Path.join(gluetun_dir, "proxyauth")),
         [user, password] when user != "" and password != "" <-
           String.split(String.trim(body), ":", parts: 2) do
      {:ok, [{"proxy-authorization", "Basic " <> Base.encode64(user <> ":" <> password)}]}
    else
      _ -> :error
    end
  end

  @doc "The gluetun variables Mydia reserves, without the `MYDIA_VPN_` prefix."
  @spec reserved() :: [String.t()]
  def reserved, do: @reserved

  # Gluetun names the tunnel wg0 for WireGuard and tun0 for OpenVPN.
  defp interface(section, env) do
    case blank_to_nil(env["MYDIA_VPN_VPN_INTERFACE"]) do
      nil -> if section.type == "wireguard", do: "wg0", else: "tun0"
      interface -> interface
    end
  end

  # MYDIA_VPN_* names set in the environment that the section has no field
  # for: handed to gluetun as they are and invisible to the settings form.
  defp env_vpn_names(env) do
    covered = for {_field, name} <- Vpn.env_vars(), do: name

    names =
      for {name, value} <- env,
          String.starts_with?(name, "MYDIA_VPN_"),
          name not in covered,
          blank_to_nil(value) != nil,
          do: name

    Enum.sort(names)
  end

  defp reserved_warnings(env) do
    exact = for name <- @reserved, Map.has_key?(env, "MYDIA_VPN_" <> name), do: name

    prefixed =
      for "MYDIA_VPN_" <> name <- Map.keys(env),
          name not in @reserved,
          name not in @passed_through,
          String.starts_with?(name, @reserved_prefixes),
          do: name

    for name <- exact ++ Enum.sort(prefixed), do: {:reserved_variable, name}
  end

  defp moved_warnings(pairs), do: for({old, new} <- pairs, do: {:moved_config_key, old, new})

  defp blank_to_nil(nil), do: nil
  defp blank_to_nil(value), do: if(String.trim(value) == "", do: nil, else: value)
end
