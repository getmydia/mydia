# Elixir side of the release-parser differential test: parses a JSON array of
# release names with `Mydia.Library.ReleaseParser.parse/1` and writes the
# normalized dump `parity release-diff` compares against the Rust port.
#
# Run from the Elixir mydia checkout (scripts/release-parser-diff.sh does):
#
#   mix run --no-start parity/elixir/release-parser-dump.exs <inputs.json> <out.json>
#
# The result object drops `original_filename` (the input) and converts atoms
# to strings, matching `mydia_release_parser::ParsedFileInfo` in parity.

defmodule ReleaseParserDump do
  alias Mydia.Library.ReleaseParser
  alias Mydia.Library.Structs.ParsedFileInfo

  def parse(input) do
    normalize(ReleaseParser.parse(input))
  end

  defp normalize(%ParsedFileInfo{} = result) do
    %{
      "type" => to_string(result.type),
      "title" => result.title,
      "year" => result.year,
      "season" => result.season,
      "episodes" => result.episodes,
      "quality" => %{
        "resolution" => result.quality.resolution,
        "source" => result.quality.source,
        "codec" => result.quality.codec,
        "audio" => result.quality.audio,
        "hdr_format" => nullable_atom(result.quality.hdr_format),
        "dolby_vision" => result.quality.dolby_vision,
        "proper" => result.quality.proper,
        "repack" => result.quality.repack
      },
      "release_group" => result.release_group,
      "confidence" => result.confidence,
      "external_id" => result.external_id,
      "external_provider" => nullable_atom(result.external_provider),
      "is_sample" => result.is_sample,
      "is_trailer" => result.is_trailer,
      "is_extra" => result.is_extra,
      "detection_method" => nullable_atom(result.detection_method),
      "detected_folder" => result.detected_folder,
      "field_confidence" => normalize_map(result.field_confidence),
      "engine_flags" => normalize_map(result.engine_flags)
    }
  end

  defp nullable_atom(nil), do: nil
  defp nullable_atom(atom), do: to_string(atom)

  defp normalize_map(nil), do: nil

  defp normalize_map(map) when is_map(map) do
    if map_size(map) == 0 do
      nil
    else
      Map.new(map, fn {key, value} -> {to_string(key), value} end)
    end
  end
end

[inputs_path, out_path] = System.argv()

inputs = inputs_path |> File.read!() |> Jason.decode!()

entries =
  for input <- inputs do
    %{"input" => input, "result" => ReleaseParserDump.parse(input)}
  end

File.write!(out_path, Jason.encode_to_iodata!(entries))
IO.puts(:stderr, "release-parser-dump: #{length(entries)} inputs -> #{out_path}")
