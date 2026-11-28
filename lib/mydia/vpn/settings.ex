defmodule Mydia.Vpn.Settings do
  @moduledoc """
  The admin form's API for the built-in VPN.

  Values live in `config_settings` under `vpn.<field>`. They are layered by
  `Mydia.Config.Loader`: an environment variable wins over a saved row, which
  wins over the default. A field whose variable is set is read-only: it is
  skipped by validation and never written.

  `save/2` writes the rows and reloads the config in one transaction (see
  `Mydia.Config.FormSupport`), so a reload that fails leaves no row behind. It
  does not touch the running VPN; `Mydia.Vpn.Manager` applies the reloaded
  config.

  A blank text field deletes its row (back to the default), and a blank secret
  keeps the stored value.
  """

  import Ecto.Changeset

  alias Mydia.Config.FormSupport
  alias Mydia.Config.Loader
  alias Mydia.Config.Schema.Vpn
  alias Mydia.Vpn.Providers

  @env_vars Vpn.env_vars()
  @fields Keyword.keys(@env_vars)
  @secret_fields Vpn.secret_fields()
  @booleans [:enabled, :port_forwarding]
  @text_fields @fields -- @booleans
  @identifier_fields [:provider, :type]
  # Written to the VPN settings file, which the root-side loop reads only up
  # to 64 KiB (`SettingsFile.render/2`): eleven fields of 4096 bytes fit.
  @max_value_bytes 4096

  # Providers whose OpenVPN login is not a username and password
  # (gluetun's `isUserRequired` in settings/openvpn.go).
  @no_login_providers ["airvpn", "vpnsecure"]

  @types Map.new(@fields, fn field ->
           {field, if(field in @booleans, do: :boolean, else: :string)}
         end)

  @form %FormSupport{
    env_vars: @env_vars,
    secret_fields: @secret_fields,
    key: &__MODULE__.setting_key/1,
    category: :vpn
  }

  @type getenv :: (String.t() -> String.t() | nil)

  @doc "The form fields."
  @spec fields() :: [atom()]
  def fields, do: @fields

  @doc "The form fields holding credentials."
  @spec secret_fields() :: [atom()]
  def secret_fields, do: @secret_fields

  @doc "The environment variable that sets a form field."
  @spec env_var(atom()) :: String.t()
  def env_var(field), do: Keyword.fetch!(@env_vars, field)

  @doc false
  def setting_key(field), do: "vpn.#{field}"

  @doc """
  Validates form params against the current layered section.

  Returns a changeset with action `:validate`. `current` supplies the values
  of fields the params leave out. Options: `:getenv`. Secret values are
  removed from the returned changeset, so rendering or inspecting it never
  exposes them.
  """
  @spec form_changeset(map(), Vpn.t(), keyword()) :: Ecto.Changeset.t()
  def form_changeset(params, %Vpn{} = current, opts \\ []) do
    params |> build_changeset(current, opts) |> then(&FormSupport.redact_secrets(&1, @form))
  end

  defp build_changeset(params, current, opts) do
    getenv = Keyword.get(opts, :getenv, &System.get_env/1)
    locked = FormSupport.locked_fields(@form, getenv)
    params = FormSupport.take_params(@form, params, locked)

    {current_data(current), @types}
    |> cast(params, @fields -- locked)
    |> update_change_each(@identifier_fields, &normalize_identifier/1)
    |> FormSupport.validate_single_line(@text_fields -- locked)
    |> validate_lengths(@text_fields -- locked)
    |> validate_vpn(locked, kept_secrets(current))
    |> Map.put(:action, :validate)
  end

  @doc """
  Validates and saves form params, then reloads the runtime config.

  Options: `:getenv`, `:reload` (default `Loader.reload/0`), `:updated_by_id`
  and `:current` (the section to validate against, default the runtime
  config's).
  """
  @spec save(map(), keyword()) :: :ok | {:error, Ecto.Changeset.t()}
  def save(params, opts \\ []) do
    getenv = Keyword.get(opts, :getenv, &System.get_env/1)
    reload = Keyword.get(opts, :reload, &Loader.reload/0)
    current = Keyword.get_lazy(opts, :current, &current_section/0)
    changeset = build_changeset(params, current, getenv: getenv)

    if changeset.valid? do
      FormSupport.persist(
        @form,
        changeset,
        Map.take(current, @fields),
        opts[:updated_by_id],
        reload
      )
    else
      {:error, FormSupport.redact_secrets(changeset, @form)}
    end
  end

  @doc "Where each field's effective value comes from."
  @spec sources(getenv()) :: %{atom() => :env | :database | :default}
  def sources(getenv \\ &System.get_env/1), do: FormSupport.sources(@form, getenv)

  @doc "Whether a non-blank value is saved for a secret field."
  @spec secret_saved?(atom()) :: boolean()
  def secret_saved?(field) when field in @secret_fields,
    do: FormSupport.secret_saved?(@form, field)

  @doc """
  `:vpn_off` when saving `params` would turn a running VPN off, which exposes
  the server's own address to whatever used it, so the form asks first.

  Options (tests): `:vpn_on?` (default: whether `Mydia.Vpn.config/0` is enabled).
  """
  @spec disruptive_change(map(), keyword()) :: nil | :vpn_off
  def disruptive_change(params, opts \\ []) do
    params = Map.new(params, fn {k, v} -> {to_string(k), v} end)

    if params["enabled"] == "false" and vpn_on?(opts), do: :vpn_off
  end

  defp vpn_on?(opts) do
    Keyword.get_lazy(opts, :vpn_on?, fn ->
      match?(%Mydia.Vpn.Config{enabled?: true}, Mydia.Vpn.config())
    end)
  end

  ## Changeset

  defp current_section, do: Mydia.Settings.get_runtime_config().vpn

  # Stored secrets stay out of the changeset data; `require_value/4` asks
  # `kept_secrets/1` and `secret_saved?/1` instead.
  defp current_data(current) do
    current |> Map.take(@fields) |> Map.merge(Map.new(@secret_fields, &{&1, nil}))
  end

  # The secret fields the effective section already has a value for, from
  # whichever layer (YAML, database or environment). A blank secret keeps
  # that value, so it satisfies the requirement without entering the
  # changeset.
  defp kept_secrets(current) do
    for field <- @secret_fields, FormSupport.present?(Map.get(current, field)), do: field
  end

  defp update_change_each(changeset, fields, fun) do
    Enum.reduce(fields, changeset, &update_change(&2, &1, fun))
  end

  defp normalize_identifier(value) when is_binary(value),
    do: value |> String.trim() |> String.downcase()

  defp normalize_identifier(value), do: value

  defp validate_lengths(changeset, fields) do
    Enum.reduce(fields, changeset, fn field, acc ->
      validate_length(acc, field, max: @max_value_bytes, count: :bytes)
    end)
  end

  defp validate_vpn(changeset, locked, kept) do
    provider = get_field(changeset, :provider)
    vpn? = get_field(changeset, :enabled) == true

    if vpn? or FormSupport.present?(provider) do
      info = Providers.get(provider)

      changeset
      |> validate_provider(info, provider, locked)
      |> validate_type(info, locked)
      |> validate_port_forwarding(info, locked)
      |> validate_credentials(info, vpn?, locked, kept)
    else
      changeset
    end
  end

  defp validate_provider(changeset, nil, provider, locked) do
    message =
      if FormSupport.present?(provider), do: "is not a supported provider", else: "can't be blank"

    error_unless_locked(changeset, :provider, message, locked)
  end

  defp validate_provider(changeset, _info, _provider, _locked), do: changeset

  defp validate_type(changeset, nil, _locked), do: changeset

  defp validate_type(changeset, info, locked) do
    type = get_field(changeset, :type)

    if FormSupport.present?(type) and type not in info.types do
      error_unless_locked(
        changeset,
        :type,
        "is not available for #{info.label} (use #{Enum.join(info.types, " or ")})",
        locked
      )
    else
      changeset
    end
  end

  defp validate_port_forwarding(changeset, nil, _locked), do: changeset

  defp validate_port_forwarding(changeset, info, locked) do
    if get_field(changeset, :port_forwarding) == true and not info.port_forwarding? do
      error_unless_locked(
        changeset,
        :port_forwarding,
        "is not supported by #{info.label}",
        locked
      )
    else
      changeset
    end
  end

  defp validate_credentials(changeset, _info, false, _locked, _kept), do: changeset
  defp validate_credentials(changeset, nil, _vpn?, _locked, _kept), do: changeset

  defp validate_credentials(changeset, info, true, locked, kept) do
    type = get_field(changeset, :type)

    cond do
      type == "wireguard" ->
        changeset
        |> require_value(:wireguard_private_key, locked, kept)
        |> require_value(:wireguard_addresses, locked, kept)

      info.name in @no_login_providers ->
        changeset

      true ->
        changeset
        |> require_value(:openvpn_user, locked, kept)
        |> require_value(:openvpn_password, locked, kept)
    end
  end

  defp require_value(changeset, field, locked, kept) do
    if FormSupport.present?(get_field(changeset, field)) or field in kept or
         (field in @secret_fields and secret_saved?(field)) do
      changeset
    else
      error_unless_locked(changeset, field, "can't be blank", locked)
    end
  end

  defp error_unless_locked(changeset, field, message, locked) do
    if field in locked, do: changeset, else: add_error(changeset, field, message)
  end
end
