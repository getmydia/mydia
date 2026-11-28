defmodule Mydia.Config.Env.ProxyEnv do
  @moduledoc """
  Reads the `proxy` section of `Mydia.Config.Schema` from the environment
  (`MYDIA_PROXY_URL`, `MYDIA_PROXY_BYPASS`, `MYDIA_PROXY_TARGET`,
  `MYDIA_PROXY_INDEXERS`, `MYDIA_PROXY_METADATA`, `MYDIA_PROXY_OTHER`). An
  unparseable toggle is dropped.
  """

  alias Mydia.Config.Loader

  @spec load((String.t() -> String.t() | nil)) :: map()
  def load(getenv \\ Mydia.Net.Proxy.getenv()) do
    %{}
    |> Loader.put_if_present(:url, getenv.("MYDIA_PROXY_URL"))
    |> Loader.put_if_present(:bypass, getenv.("MYDIA_PROXY_BYPASS"))
    |> Loader.put_if_present(:target, normalize(getenv.("MYDIA_PROXY_TARGET")))
    |> put_boolean(:indexers, getenv.("MYDIA_PROXY_INDEXERS"))
    |> put_boolean(:metadata, getenv.("MYDIA_PROXY_METADATA"))
    |> put_boolean(:other, getenv.("MYDIA_PROXY_OTHER"))
  end

  defp put_boolean(map, key, raw) do
    Loader.put_if_present(map, key, normalize(raw), &parse_boolean/1)
  end

  # Container environments often carry stray case or whitespace ("VPN ").
  defp normalize(nil), do: nil
  defp normalize(raw), do: raw |> String.trim() |> String.downcase()

  defp parse_boolean(v) when v in ["yes", "on"], do: {:ok, true}
  defp parse_boolean(v) when v in ["no", "off"], do: {:ok, false}
  defp parse_boolean(v), do: Loader.parse_boolean(v)
end
