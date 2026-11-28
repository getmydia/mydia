defmodule Mydia.Config.FormSupport do
  @moduledoc """
  What the admin forms that save a config section (`Mydia.Downloads.BuiltIn.Settings`,
  `Mydia.Vpn.Settings`) have in common: reading params, locking fields set by an
  environment variable, redacting secrets, and writing `config_settings` rows
  and reloading the runtime config in one transaction.

  A form is described by a `%FormSupport{}`: its fields with their environment
  variables, the secret fields, how a field maps to its `config_settings` key,
  and the row category.

  Values are stored as the strings `Mydia.Config.Schema.Paths.cast_overlay/2`
  casts back: `"true"`/`"false"`, decimal integers and decimal floats. A blank
  text value deletes its row (back to the default).
  """

  import Ecto.Changeset

  alias Mydia.Repo
  alias Mydia.Settings

  @enforce_keys [:env_vars, :secret_fields, :key, :category]
  defstruct [:env_vars, :secret_fields, :key, :category]

  @type t :: %__MODULE__{
          env_vars: [{atom(), String.t()}],
          secret_fields: [atom()],
          key: (atom() -> String.t()),
          category: atom()
        }

  @doc "The form fields."
  @spec fields(t()) :: [atom()]
  def fields(%__MODULE__{env_vars: env_vars}), do: Keyword.keys(env_vars)

  @doc "Fields whose environment variable is set."
  @spec locked_fields(t(), (String.t() -> String.t() | nil)) :: [atom()]
  def locked_fields(%__MODULE__{env_vars: env_vars}, getenv) do
    for {field, var} <- env_vars, Settings.env_var_set?(var, getenv), do: field
  end

  @doc "Where each field's effective value comes from."
  @spec sources(t(), (String.t() -> String.t() | nil)) :: %{atom() => :env | :database | :default}
  def sources(%__MODULE__{} = form, getenv) do
    applied = Settings.applied_config_settings_by_key()

    Map.new(form.env_vars, fn {field, var} ->
      source =
        cond do
          Settings.env_var_set?(var, getenv) -> :env
          Map.has_key?(applied, form.key.(field)) -> :database
          true -> :default
        end

      {field, source}
    end)
  end

  @doc "Whether a non-blank value is saved for a secret field."
  @spec secret_saved?(t(), atom()) :: boolean()
  def secret_saved?(%__MODULE__{} = form, field) do
    case Settings.get_config_setting_by_key(form.key.(field)) do
      %{value: value} when is_binary(value) -> value != ""
      _ -> false
    end
  end

  @doc "Params with string keys, only the unlocked form fields, blank secrets dropped."
  @spec take_params(t(), map(), [atom()]) :: map()
  def take_params(%__MODULE__{} = form, params, locked) do
    params = Map.new(params, fn {k, v} -> {to_string(k), v} end)
    allowed = Enum.map(fields(form) -- locked, &Atom.to_string/1)

    params
    |> Map.take(allowed)
    |> drop_blank_secrets(form.secret_fields)
  end

  defp drop_blank_secrets(params, secret_fields) do
    Enum.reduce(secret_fields, params, fn field, acc ->
      key = Atom.to_string(field)
      if blank?(Map.get(acc, key)), do: Map.delete(acc, key), else: acc
    end)
  end

  @doc "Removes secrets from a changeset, so rendering or inspecting it never exposes them."
  @spec redact_secrets(Ecto.Changeset.t(), t()) :: Ecto.Changeset.t()
  def redact_secrets(changeset, %__MODULE__{secret_fields: secrets}) do
    keys = Enum.map(secrets, &Atom.to_string/1)

    %{
      changeset
      | changes: Map.drop(changeset.changes, secrets),
        params: changeset.params && Map.drop(changeset.params, keys)
    }
  end

  @doc "Adds an error to each listed text field holding a line break."
  @spec validate_single_line(Ecto.Changeset.t(), [atom()]) :: Ecto.Changeset.t()
  def validate_single_line(changeset, fields) do
    Enum.reduce(fields, changeset, fn field, acc ->
      if line_break?(get_field(acc, field)),
        do: add_error(acc, field, "cannot contain a line break"),
        else: acc
    end)
  end

  defp line_break?(value) when is_binary(value), do: String.contains?(value, ["\n", "\r"])
  defp line_break?(_), do: false

  @doc "True for nil, an empty string and whitespace."
  @spec blank?(term()) :: boolean()
  def blank?(value), do: value in [nil, ""] or (is_binary(value) and String.trim(value) == "")

  @doc "True for a non-blank string."
  @spec present?(term()) :: boolean()
  def present?(value), do: is_binary(value) and String.trim(value) != ""

  @doc """
  Writes the submitted fields' rows and runs `reload` in one transaction. On a
  failure nothing is kept and the changeset comes back with a base error that
  never carries the reason, which can hold a submitted secret.

  `current` is the layered value of every field, keyed by form field: a value
  with no row that equals it is not written.
  """
  @spec persist(t(), Ecto.Changeset.t(), map(), term(), (-> {:ok, term()} | {:error, term()})) ::
          :ok | {:error, Ecto.Changeset.t()}
  def persist(%__MODULE__{} = form, changeset, current, updated_by_id, reload) do
    ops = write_ops(form, changeset, current)

    result =
      Repo.transaction(fn ->
        with :ok <- apply_ops(form, ops, updated_by_id),
             {:ok, _config} <- reload.() do
          :ok
        else
          {:error, reason} -> Repo.rollback(reason)
        end
      end)

    case result do
      {:ok, :ok} ->
        :ok

      {:error, _reason} ->
        {:error,
         changeset
         |> add_error(:base, "The settings could not be saved. Nothing was changed.")
         |> redact_secrets(form)}
    end
  end

  # [{:put, key, value} | {:delete, key}] for changed fields only.
  defp write_ops(form, changeset, current) do
    existing = Settings.applied_config_settings_by_key()

    # Every submitted field, not only changed ones: a blank value must delete
    # a row even when the layered value it clears is already the default.
    submitted = Enum.filter(fields(form), &Map.has_key?(changeset.params, Atom.to_string(&1)))

    for field <- submitted,
        op = op_for(form, field, get_field(changeset, field), existing, current),
        do: op
  end

  defp op_for(form, field, value, existing, current) do
    key = form.key.(field)
    row = Map.get(existing, key)

    case encode(field, value) do
      nil -> if row, do: {:delete, key}
      encoded -> put_op(key, encoded, row, field, value, current)
    end
  end

  # No row: skip a value the layered config already has.
  defp put_op(key, encoded, nil, field, value, current) do
    if Map.get(current, field) == value, do: nil, else: {:put, key, encoded}
  end

  defp put_op(key, encoded, %{value: stored}, _field, _value, _current) do
    if stored == encoded, do: nil, else: {:put, key, encoded}
  end

  # `enabled` of the built-in client: "automatic" is the absence of a row.
  defp encode(:enabled, "automatic"), do: nil
  defp encode(_field, nil), do: nil
  defp encode(_field, value) when is_boolean(value), do: to_string(value)
  defp encode(_field, value) when is_integer(value), do: Integer.to_string(value)
  defp encode(_field, value) when is_float(value), do: Float.to_string(value)

  defp encode(_field, value) when is_binary(value) do
    if String.trim(value) == "", do: nil, else: value
  end

  defp apply_ops(form, ops, updated_by_id) do
    Enum.reduce_while(ops, :ok, fn op, :ok ->
      case apply_op(form, op, updated_by_id) do
        :ok -> {:cont, :ok}
        {:error, _} = error -> {:halt, error}
      end
    end)
  end

  defp apply_op(form, {:put, key, value}, updated_by_id) do
    attrs = %{key: key, value: value, category: form.category, updated_by_id: updated_by_id}

    case Settings.upsert_config_setting(attrs) do
      {:ok, _} -> :ok
      {:error, _} = error -> error
    end
  end

  defp apply_op(_form, {:delete, key}, _updated_by_id) do
    case Settings.get_config_setting_by_key(key) do
      nil ->
        :ok

      row ->
        case Settings.delete_config_setting(row) do
          {:ok, _} -> :ok
          {:error, _} = error -> error
        end
    end
  end
end
