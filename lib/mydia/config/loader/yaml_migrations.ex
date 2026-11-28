defmodule Mydia.Config.Loader.YamlMigrations do
  @moduledoc """
  Shims that rewrite a YAML config written for an older release, so an operator
  who has not edited their file keeps working. They run on the already
  normalized (atom keyed) map, in `apply/1`, and each one logs when it changes
  something.
  """

  @doc "Runs every shim over a normalized YAML map."
  @spec apply(map()) :: map()
  def apply(yaml) do
    yaml
    |> migrate_legacy_subtitle_language()
    |> drop_moved_vpn_keys()
  end

  # A YAML file written before this key moved has streaming.subtitle_language
  # meaning acquisition, which is the only meaning it has ever had. Move it,
  # so an operator who has not edited their file keeps the subtitle languages
  # they asked for instead of silently losing them.
  #
  # Presence of downloads.subtitle_language is the signal that the operator
  # has migrated: from then on streaming.subtitle_language is taken at face
  # value as the playback setting. Retire this shim one minor release after
  # the one that introduces downloads.subtitle_language.
  #
  # The shape is checked rather than assumed: a `streaming:` entry that is not
  # a map is left exactly as written, so schema validation reports it as an
  # invalid embed instead of this shim raising on it, and an absent
  # `downloads:` section means the move applies.
  defp migrate_legacy_subtitle_language(%{streaming: streaming} = yaml) when is_map(streaming) do
    downloads = Map.get(yaml, :downloads, %{})
    legacy = Map.get(streaming, :subtitle_language)

    if is_map(downloads) and is_list(legacy) and
         not Map.has_key?(downloads, :subtitle_language) do
      require Logger

      Logger.warning(
        "config: streaming.subtitle_language now selects the subtitle that plays. " <>
          "Your value was read as downloads.subtitle_language, which is what it " <>
          "meant before. Rename it in your YAML to silence this."
      )

      yaml
      |> Map.put(:downloads, Map.put(downloads, :subtitle_language, legacy))
      |> Map.put(:streaming, Map.delete(streaming, :subtitle_language))
    else
      yaml
    end
  end

  defp migrate_legacy_subtitle_language(other), do: other

  @moved_vpn_keys_key {__MODULE__, :moved_vpn_keys}

  @doc """
  The `built_in_torrent.vpn_<field>` keys the last YAML load ignored, as
  `{old, new}` pairs (`{"vpn_provider", "provider"}`), sorted. `Mydia.Vpn.Manager`
  hands them to `Mydia.Vpn.Config`, whose warnings the VPN row and the health
  alerts show. Empty before any YAML load.
  """
  @spec moved_vpn_keys() :: [{String.t(), String.t()}]
  def moved_vpn_keys, do: :persistent_term.get(@moved_vpn_keys_key, [])

  @doc false
  # Written by every YAML load; tests reset it. Only a change is written, since
  # every write costs a global GC scan, and only a change is logged, since the
  # config is reloaded after every settings save.
  @spec put_moved_vpn_keys([{String.t(), String.t()}]) :: :ok
  def put_moved_vpn_keys(pairs) do
    if moved_vpn_keys() != pairs, do: :persistent_term.put(@moved_vpn_keys_key, pairs)
    :ok
  end

  # The VPN settings moved from built_in_torrent.vpn_<field> to vpn.<field>.
  # The old YAML keys are ignored rather than silently reconfiguring (or
  # failing) a VPN setup: logged at error when the set changes, and recorded
  # for `moved_vpn_keys/0`.
  defp drop_moved_vpn_keys(%{built_in_torrent: section} = yaml) when is_map(section) do
    keys =
      section
      |> Map.keys()
      |> Enum.filter(&String.starts_with?(to_string(&1), "vpn_"))
      |> Enum.sort()

    record_moved_vpn_keys(keys)
    Map.put(yaml, :built_in_torrent, Map.drop(section, keys))
  end

  defp drop_moved_vpn_keys(other) do
    record_moved_vpn_keys([])
    other
  end

  defp record_moved_vpn_keys(keys) do
    pairs =
      Enum.map(keys, fn key ->
        old = to_string(key)
        {old, String.replace_prefix(old, "vpn_", "")}
      end)

    if pairs != [] and pairs != moved_vpn_keys() do
      require Logger

      renames =
        Enum.map_join(pairs, ", ", fn {old, new} -> "built_in_torrent.#{old} -> vpn.#{new}" end)

      Logger.error(
        "config: the VPN settings moved to their own section and these YAML keys " <>
          "are ignored: #{renames}. Rename them in your YAML."
      )
    end

    put_moved_vpn_keys(pairs)
  end
end
