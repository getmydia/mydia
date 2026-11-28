defmodule MydiaWeb.AdminSettingsLive.ProxySettings do
  @moduledoc """
  What the Outbound proxy row of Admin Settings shows, and what its edit modal
  writes.

  The URL shown is `Mydia.Net.Proxy.current/0`, the proxy requests actually
  use, never a `config_settings` row: a second reader is how a row comes to
  contradict the client behind it (see `flaresolverr_values_and_sources` in
  `MydiaWeb.AdminIndexersLive.Index`). Its password is always masked
  (`http://user:****@host:port`), so the modal is prefilled with the masked
  form and `save/3` puts the stored password back when it is submitted
  unchanged.

  A source is `:env` (`MYDIA_PROXY_*`), `:database`, `:default` (YAML or the
  schema default, as `Mydia.Settings.config_source/3` reports it), or
  `:standard_env` when the value falls back to `HTTPS_PROXY` / `HTTP_PROXY` /
  `NO_PROXY`. A database row outranks that fallback, so it reads as
  `:database` even while the fallback variables are set.

  `target` (`:url` or `:vpn`) and the three category switches (`indexers`,
  `metadata`, `other`) are layered config values with their own sources. While
  the target is the built-in VPN, `url` still shows the URL the `:url` target
  would use, so the modal can be saved back to it.
  """

  use Gettext, backend: MydiaWeb.Gettext

  alias Mydia.Config.Schema.Proxy, as: ProxyConfig
  alias Mydia.Net.Proxy
  alias Mydia.Settings
  alias Mydia.Vpn.Status, as: VpnStatus

  @url_key "proxy.url"
  @bypass_key "proxy.bypass"
  @url_env "MYDIA_PROXY_URL"
  @bypass_env "MYDIA_PROXY_BYPASS"
  @target_env "MYDIA_PROXY_TARGET"
  @categories [:indexers, :metadata, :other]
  @category_envs %{
    indexers: "MYDIA_PROXY_INDEXERS",
    metadata: "MYDIA_PROXY_METADATA",
    other: "MYDIA_PROXY_OTHER"
  }
  @standard_url_vars ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"]
  @standard_bypass_vars ["NO_PROXY", "no_proxy"]
  @mask "****"

  defstruct url: nil,
            bypass: nil,
            url_source: :default,
            bypass_source: :default,
            target: :url,
            target_source: :default,
            categories: %{indexers: true, metadata: true, other: true},
            category_sources: %{indexers: :default, metadata: :default, other: :default},
            vpn_configured?: false,
            vpn_paused: nil,
            configured?: false,
            config_error: nil

  @type source :: :env | :database | :default | :standard_env
  @type t :: %__MODULE__{
          url: String.t() | nil,
          bypass: String.t() | nil,
          url_source: source(),
          bypass_source: source(),
          target: :url | :vpn,
          target_source: source(),
          categories: %{indexers: boolean(), metadata: boolean(), other: boolean()},
          category_sources: %{indexers: source(), metadata: source(), other: source()},
          vpn_configured?: boolean(),
          vpn_paused: term() | nil,
          configured?: boolean(),
          config_error: {String.t(), String.t()} | nil
        }

  @doc "The effective proxy, masked, and where each value came from."
  @spec current((String.t() -> String.t() | nil)) :: t()
  def current(getenv \\ Proxy.getenv()) do
    proxy = Proxy.current()
    config_error = Proxy.config_error()
    db = Settings.applied_config_settings_by_key()
    url_proxy = url_proxy(proxy, getenv)
    config = layered_config()

    settings = %__MODULE__{
      url: url_proxy && url_proxy.display_url,
      bypass: bypass_string(proxy, getenv),
      url_source: source(@url_env, @url_key, db, getenv, url_from(url_proxy, config_error)),
      bypass_source: source(@bypass_env, @bypass_key, db, getenv, proxy && proxy.bypass_from),
      target: config.target,
      target_source: layered_source(@target_env, "proxy.target", db, getenv),
      categories: Map.new(@categories, &{&1, Map.fetch!(config, &1)}),
      category_sources:
        Map.new(@categories, fn category ->
          {category,
           layered_source(Map.fetch!(@category_envs, category), "proxy.#{category}", db, getenv)}
        end),
      vpn_configured?: vpn_configured?(),
      configured?: not is_nil(proxy),
      config_error: config_error
    }

    put_vpn_status(settings, Mydia.Vpn.status())
  end

  @doc """
  Records why requests that use the built-in VPN are paused, from a VPN status
  (or nil when none can be read): set only while the target is the VPN and the
  VPN is configured, and nil once the proxy may carry requests.
  """
  @spec put_vpn_status(t(), VpnStatus.t() | nil) :: t()
  def put_vpn_status(%__MODULE__{target: :vpn, vpn_configured?: true} = settings, status) do
    paused =
      case status do
        nil -> :vpn_down
        %VpnStatus{} = status -> if VpnStatus.proxy_ready?(status), do: nil, else: reason(status)
      end

    %{settings | vpn_paused: paused}
  end

  def put_vpn_status(%__MODULE__{} = settings, _status), do: %{settings | vpn_paused: nil}

  defp reason(status), do: VpnStatus.proxy_blocking_reason(status) || :vpn_down

  # The proxy the `:url` target resolves to, so the modal can show the URL
  # while the target is the VPN.
  defp url_proxy(%Proxy{target: :vpn}, getenv) do
    case Proxy.effective(%{layered_config() | target: :url}, getenv) do
      {:ok, proxy} -> proxy
      {:error, _message} -> nil
    end
  end

  defp url_proxy(proxy, _getenv), do: proxy

  defp layered_source(env_var, key, db, getenv) do
    cond do
      Settings.env_var_set?(env_var, getenv) -> :env
      Settings.config_source(nil, key, db) == :database -> :database
      true -> :default
    end
  end

  defp vpn_configured?, do: match?(%{enabled: true}, Settings.get_runtime_config().vpn)

  # An ignored standard variable still names where the URL came from.
  defp url_from(%Proxy{url_from: from}, _config_error), do: from
  defp url_from(nil, {var, _reason}) when var in @standard_url_vars, do: :standard_env
  defp url_from(nil, _config_error), do: nil

  defp source(env_var, key, db, getenv, from) do
    cond do
      Settings.env_var_set?(env_var, getenv) -> :env
      # Checked before the database: an empty row (the modal's "clear to fall
      # back") still exists, but the value really comes from the standard
      # variable. A row with a value makes `from` :config, so it reads DB.
      from == :standard_env -> :standard_env
      Settings.config_source(nil, key, db) == :database -> :database
      true -> :default
    end
  end

  defp bypass_string(%Proxy{bypass_from: :standard_env}, getenv),
    do: first_present(@standard_bypass_vars, getenv)

  defp bypass_string(_proxy, _getenv), do: layered_config().bypass

  @doc "The modal's validation, shared with config loading."
  @spec changeset(map()) :: Ecto.Changeset.t()
  def changeset(params), do: ProxyConfig.changeset(%ProxyConfig{}, params)

  @doc "The params the modal opens with."
  @spec form_params(t()) :: map()
  def form_params(%__MODULE__{} = settings) do
    categories =
      Map.new(settings.categories, fn {category, on?} -> {to_string(category), to_string(on?)} end)

    Map.merge(categories, %{
      "url" => settings.url || "",
      "bypass" => settings.bypass || "",
      "target" => to_string(settings.target)
    })
  end

  @doc """
  Whether the form offers the Built-in VPN target: when the VPN is configured,
  or when the saved target already is the VPN, so it stays selected (with the
  row's error) and can be saved back to the URL.
  """
  @spec vpn_target_offered?(t()) :: boolean()
  def vpn_target_offered?(%__MODULE__{} = settings),
    do: settings.vpn_configured? or settings.target == :vpn

  @doc """
  Sends the Test proxy request through the selected target. The VPN target is
  refused with the VPN's own reason while it cannot carry requests, never sent
  direct.
  """
  @spec run_test(String.t()) :: {:ok, Mydia.Net.Proxy.TestResult.t()} | {:error, String.t()}
  def run_test(url \\ test_target()) do
    case Proxy.current() do
      %Proxy{target: :vpn, unavailable: reason} when not is_nil(reason) ->
        {:error, VpnStatus.describe(reason)}

      %Proxy{target: :vpn} ->
        if Mydia.Vpn.proxy_ready?(),
          do: Proxy.test_connection(url),
          else: {:error, VpnStatus.describe(Mydia.Vpn.proxy_blocking_reason())}

      _ ->
        Proxy.test_connection(url)
    end
  end

  @doc "Where the Test proxy button sends its request."
  @spec test_target() :: String.t()
  def test_target, do: String.trim_trailing(Mydia.Metadata.metadata_relay_url(), "/") <> "/health"

  @doc """
  Writes the fields the modal changed, as `proxy` rows.

  A field set by its `MYDIA_PROXY_*` variable is never written (it renders
  disabled, so it is not even submitted), and a field equal to what the row
  shows is skipped, so opening and saving the modal never pins a YAML,
  default or fallback value into the database. Both writes happen in one
  transaction. Returns the keys written.
  """
  @spec save(map(), binary() | nil, (String.t() -> String.t() | nil)) ::
          {:ok, [String.t()]} | {:error, Ecto.Changeset.t()} | {:error, String.t(), term()}
  def save(params, user_id, getenv \\ Proxy.getenv()) do
    settings = current(getenv)
    changeset = changeset(params)

    with {:ok, data} <- Ecto.Changeset.apply_action(changeset, :insert),
         changes =
           Enum.reject(
             [
               {@url_key, settings.url_source, settings.url, data.url},
               {@bypass_key, settings.bypass_source, settings.bypass, data.bypass}
             ] ++ layered_changes(settings, data, params),
             fn {_key, source, shown, submitted} ->
               source == :env or (shown || "") == (submitted || "")
             end
           ),
         {:ok, changes} <- unmask_all(changes, changeset, getenv) do
      write(changes, user_id)
    end
  end

  # The target and category switches, for the fields the form submitted only:
  # an absent field is not a request to reset it to its default.
  defp layered_changes(settings, data, params) do
    submitted = Map.new(params, fn {key, value} -> {to_string(key), value} end)

    target =
      if Map.has_key?(submitted, "target"),
        do: [
          {"proxy.target", settings.target_source, to_string(settings.target),
           to_string(data.target)}
        ],
        else: []

    categories =
      for category <- @categories, Map.has_key?(submitted, to_string(category)) do
        {"proxy.#{category}", Map.fetch!(settings.category_sources, category),
         to_string(Map.fetch!(settings.categories, category)),
         to_string(Map.fetch!(data, category))}
      end

    target ++ categories
  end

  defp unmask_all(changes, changeset, getenv) do
    Enum.reduce_while(changes, {:ok, []}, fn {key, _source, _shown, value}, {:ok, acc} ->
      case unmask(key, value, getenv) do
        {:ok, value} ->
          {:cont, {:ok, acc ++ [{key, value}]}}

        :unrestorable ->
          error =
            changeset
            |> Ecto.Changeset.add_error(
              :url,
              gettext("enter the password for the new user")
            )
            |> Map.put(:action, :insert)

          {:halt, {:error, error}}
      end
    end)
  end

  defp write(changes, user_id) do
    fn ->
      Enum.reduce(changes, [], fn {key, value}, written ->
        [upsert_setting!(key, value, user_id) | written]
      end)
    end
    |> Mydia.Repo.transaction()
    |> case do
      {:ok, written} -> {:ok, Enum.reverse(written)}
      {:error, {key, reason}} -> {:error, key, reason}
    end
  end

  defp upsert_setting!(key, value, user_id) do
    attrs = %{key: key, value: value || "", category: :proxy, updated_by_id: user_id}

    case Settings.upsert_config_setting(attrs) do
      {:ok, _setting} -> key
      {:error, reason} -> Mydia.Repo.rollback({key, reason})
    end
  end

  # The modal shows `user:****@`, so an edit that keeps that placeholder means
  # "keep the stored password", taken from the raw URL behind the current
  # proxy. When it cannot be restored (a different user name, a stored URL with
  # no password, or none at all) the mask would otherwise be saved as the
  # literal password, so the edit is refused instead. A URL without the mask
  # (a bare `user@` included) is kept as typed.
  defp unmask(@url_key, url, getenv) when is_binary(url) do
    uri = URI.parse(url)

    case masked_user(uri) do
      nil ->
        {:ok, url}

      user ->
        case stored_password(user, getenv) do
          nil -> :unrestorable
          password -> {:ok, URI.to_string(%{uri | userinfo: user <> ":" <> password})}
        end
    end
  end

  defp unmask(_key, value, _getenv), do: {:ok, value}

  defp masked_user(%URI{userinfo: userinfo}) when is_binary(userinfo) do
    case String.split(userinfo, ":", parts: 2) do
      [user, @mask] -> user
      _ -> nil
    end
  end

  defp masked_user(_uri), do: nil

  defp stored_password(user, getenv) do
    with %URI{userinfo: raw} when is_binary(raw) <- URI.parse(raw_url(getenv) || ""),
         [^user, password] when password != "" <- String.split(raw, ":", parts: 2) do
      password
    else
      _ -> nil
    end
  end

  # Resolved like the URL the modal shows (`url_proxy/2`), so under the VPN
  # target a URL from HTTPS_PROXY and friends still restores its password.
  defp raw_url(getenv) do
    case url_proxy(Proxy.current(), getenv) do
      %Proxy{url_from: :standard_env} -> first_present(@standard_url_vars, getenv)
      %Proxy{} -> layered_config().url
      nil -> nil
    end
  end

  defp layered_config, do: Settings.get_runtime_config().proxy || %ProxyConfig{}

  defp first_present(vars, getenv) do
    Enum.find_value(vars, fn var ->
      case getenv.(var) do
        value when is_binary(value) and value != "" -> value
        _ -> nil
      end
    end)
  end
end
