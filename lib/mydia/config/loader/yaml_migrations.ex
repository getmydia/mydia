defmodule Mydia.Config.Loader.YamlMigrations do
  @moduledoc """
  Shims that rewrite a YAML config written for an older release, so an operator
  who has not edited their file keeps working. They run on the already
  normalized (atom keyed) map, in `apply/1`, and each one logs a warning when it
  changes something.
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

  # The VPN settings moved from built_in_torrent.vpn_<field> to vpn.<field>.
  # The old YAML keys are ignored, once per load with one warning that names
  # each of them, rather than silently reconfiguring (or failing) a VPN setup.
  defp drop_moved_vpn_keys(%{built_in_torrent: section} = yaml) when is_map(section) do
    moved =
      section
      |> Map.keys()
      |> Enum.filter(&String.starts_with?(to_string(&1), "vpn_"))
      |> Enum.sort()

    case moved do
      [] ->
        yaml

      keys ->
        require Logger

        renames =
          Enum.map_join(keys, ", ", fn key ->
            "built_in_torrent.#{key} -> vpn.#{String.replace_prefix(to_string(key), "vpn_", "")}"
          end)

        Logger.warning(
          "config: the VPN settings moved to their own section and these YAML keys " <>
            "are ignored: #{renames}. Rename them in your YAML."
        )

        Map.put(yaml, :built_in_torrent, Map.drop(section, keys))
    end
  end

  defp drop_moved_vpn_keys(other), do: other
end
