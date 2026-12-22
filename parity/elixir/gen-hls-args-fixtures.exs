# Generates the Elixir-side golden ffmpeg argument vectors for the `streaming`
# slice's HLS transcoder (crates/features/streaming/tests/fixtures/hls_args.json)
# by running the real `FfmpegHlsTranscoder.build_ffmpeg_args/3` (which builds
# its plan with `StreamPlan.for_hls/2` and `HardwareAccel.Args.build/2`) and
# `SegmentPlan.playlist/1` over fixed inputs.
#
# Run from the Elixir checkout (tracked commit 870a9ecb0), test config:
#
#   cd ../mydia && PATH=$PWD/.devenv/profile/bin:$PATH MIX_ENV=test mix run --no-start <abs>/parity/elixir/gen-hls-args-fixtures.exs
#
# Pure functions: the only environment read is the runtime config's
# `streaming.max_transcode_height` (and the operator audio list, left at its
# default), set per case through `Application.put_env(:mydia, :runtime_config, ..)`.

defmodule GenHlsArgsFixtures do
  alias Mydia.Library.MediaFile
  alias Mydia.Library.Structs.FileMetadata
  alias Mydia.Library.Structs.StreamInfo
  alias Mydia.Streaming.FfmpegHlsTranscoder
  alias Mydia.Streaming.HardwareAccel.Capabilities
  alias Mydia.Streaming.SegmentPlan
  alias Mydia.Streaming.Tonemap

  @out Path.expand("../../crates/features/streaming/tests/fixtures/hls_args.json", __DIR__)

  @software Capabilities.software("test")
  @vaapi %Capabilities{
    backend: :vaapi,
    device: "/dev/dri/renderD128",
    encoders: [:h264],
    decode_profiles: [:h264, :hevc]
  }

  defp file(codec, audio, opts \\ []) do
    width = Keyword.get(opts, :width, 1920)
    height = Keyword.get(opts, :height, 1080)

    %MediaFile{
      codec: codec,
      audio_codec: audio,
      hdr_format: Keyword.get(opts, :hdr),
      dolby_vision_profile: Keyword.get(opts, :dv),
      metadata: %FileMetadata{
        width: width,
        height: height,
        streams: [
          %StreamInfo{index: 0, type: :video, codec: codec, width: width, height: height},
          %StreamInfo{index: 1, type: :audio, codec: audio, language: "eng", channels: 6}
        ]
      }
    }
  end

  defp with_cap(cap, fun) do
    defaults = Mydia.Config.Schema.defaults()
    Application.put_env(:mydia, :runtime_config, %{defaults | streaming: %{defaults.streaming | max_transcode_height: cap}})

    try do
      fun.()
    after
      Application.delete_env(:mydia, :runtime_config)
    end
  end

  defp args(opts, cap \\ nil) do
    with_cap(cap, fn -> FfmpegHlsTranscoder.build_ffmpeg_args("/media/in.mkv", "/tmp/hls/s1", opts) end)
  end

  def cases do
    %{
      "software_transcode" =>
        args(media_file: file("hevc", "aac"), max_bitrate: 3000, max_height: 720,
          capabilities: @software, tonemap: Tonemap.none()),
      "software_crf_window_resume" =>
        args(media_file: file("hevc", "eac3"), start_position: 95, start_number: 0,
          capabilities: @software, tonemap: Tonemap.none()),
      "copy_video_aac_audio_full" =>
        args(media_file: file("h264", "aac"), start_position: 100, start_number: 25,
          absolute_timestamps: true, grid_aligned: false,
          capabilities: @software, tonemap: Tonemap.none()),
      "seek_pinned_keyframe_encode" =>
        args(media_file: file("hevc", "aac"), seek_keyframe: 27.5, start_position: 30,
          capabilities: @software, tonemap: Tonemap.none()),
      "seek_pinned_keyframe_copy" =>
        args(media_file: file("h264", "aac"), seek_keyframe: 20.0, start_position: 22,
          capabilities: @software, tonemap: Tonemap.none()),
      "seek_keyframe_zero" =>
        args(media_file: file("h264", "aac"), seek_keyframe: 0.0, start_position: 3,
          capabilities: @software, tonemap: Tonemap.none()),
      "vaapi_full" =>
        args(media_file: file("hevc", "aac"), max_bitrate: 3000, max_height: 720,
          start_position: 40, start_number: 10, absolute_timestamps: true, grid_aligned: true,
          capabilities: @vaapi, tonemap: Tonemap.none()),
      "vaapi_hybrid" =>
        args(media_file: file("av1", "eac3"), capabilities: @vaapi, tonemap: Tonemap.none()),
      "hdr10_zscale" =>
        args(media_file: file("hevc", "aac", hdr: :hdr10, width: 3840, height: 2160),
          max_height: 1080, capabilities: @software,
          tonemap: %Tonemap{zscale: true, libplacebo: true, vaapi: false}),
      "hlg_zscale_h264" =>
        args(media_file: file("h264", "aac", hdr: :hlg),
          capabilities: @software, tonemap: %Tonemap{zscale: true}),
      "dv5_libplacebo" =>
        args(media_file: file("hevc", "aac", dv: 5), max_bitrate: 8000,
          capabilities: @vaapi, tonemap: %Tonemap{zscale: true, libplacebo: true, vaapi: true}),
      "hdr10_vaapi_tonemap" =>
        args(media_file: file("hevc", "aac", hdr: :hdr10), capabilities: @vaapi,
          tonemap: %Tonemap{zscale: true, libplacebo: false, vaapi: true}),
      "hdr10_untonemappable_copies" =>
        args(media_file: file("h264", "aac", hdr: :hdr10), capabilities: @software,
          tonemap: Tonemap.none()),
      "cap_480_request_720" =>
        args([media_file: file("h264", "aac"), max_height: 720, capabilities: @software,
          tonemap: Tonemap.none()], 480),
      "cap_480_no_request" =>
        args([media_file: file("h264", "aac"), capabilities: @software,
          tonemap: Tonemap.none()], 480),
      "cap_2160_request_720" =>
        args([media_file: file("h264", "aac"), max_height: 720, capabilities: @software,
          tonemap: Tonemap.none()], 2160),
      "cap_1080_no_request_copies" =>
        args([media_file: file("h264", "aac"), capabilities: @software,
          tonemap: Tonemap.none()], 1080)
    }
  end

  def playlists do
    for duration <- [10.0, 12.0, 3.5, 4.0000001] do
      {:ok, plan} = SegmentPlan.build(duration)
      %{duration: duration, playlist: SegmentPlan.playlist(plan)}
    end
  end

  def run do
    File.write!(@out, Jason.encode!(%{args: cases(), playlists: playlists()}, pretty: true) <> "\n")
    IO.puts("wrote #{@out}")
  end
end

GenHlsArgsFixtures.run()
