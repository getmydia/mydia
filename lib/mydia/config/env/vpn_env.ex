defmodule Mydia.Config.Env.VpnEnv do
  @moduledoc """
  Reads the `vpn` section of `Mydia.Config.Schema` from the environment
  (`MYDIA_VPN_*`).

  Takes a one-argument getenv function so tests can inject values. Blank values
  count as unset. A bad `MYDIA_VPN_VPN_PORT_FORWARDING` is dropped silently.
  """

  alias Mydia.Config.Schema.Vpn

  @boolean_fields [:port_forwarding]
  @downcased_fields [:provider, :type]

  @spec load((String.t() -> String.t() | nil)) :: map()
  def load(getenv \\ &System.get_env/1) do
    Enum.reduce(Vpn.env_vars(), %{}, fn {field, var}, acc ->
      case blank_to_nil(getenv.(var)) do
        nil -> acc
        raw -> put_field(acc, field, raw)
      end
    end)
  end

  # enabled is implied by a non-blank provider variable, whatever its value.
  defp put_field(acc, :enabled, _raw), do: Map.put(acc, :enabled, true)

  defp put_field(acc, field, raw) when field in @boolean_fields do
    case parse_boolean(raw) do
      {:ok, bool} -> Map.put(acc, field, bool)
      :error -> acc
    end
  end

  defp put_field(acc, field, raw) when field in @downcased_fields,
    do: Map.put(acc, field, String.downcase(raw))

  defp put_field(acc, field, raw), do: Map.put(acc, field, raw)

  defp parse_boolean(raw) do
    case String.downcase(raw) do
      v when v in ["true", "1", "yes", "on"] -> {:ok, true}
      v when v in ["false", "0", "no", "off"] -> {:ok, false}
      _ -> :error
    end
  end

  defp blank_to_nil(nil), do: nil

  defp blank_to_nil(value) when is_binary(value) do
    case String.trim(value) do
      "" -> nil
      trimmed -> trimmed
    end
  end
end
