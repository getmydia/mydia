defmodule MydiaWeb.Calendar.ICSTest do
  use ExUnit.Case, async: true

  alias Mydia.Media.Structs.CalendarEntry
  alias MydiaWeb.Calendar.ICS

  @now ~U[2026-12-13 10:20:30Z]
  @host "mydia.example.test"

  defp episode(attrs) do
    [
      id: 42,
      air_date: ~D[2026-12-14],
      title: "Seedfall",
      season_number: 1,
      episode_number: 2,
      media_item_id: 7,
      media_item_title: "The Copper Orchard",
      media_item_type: "tv_show",
      has_files: false,
      has_downloads: false,
      monitored: true,
      status: :upcoming
    ]
    |> Keyword.merge(attrs)
    |> CalendarEntry.new_episode()
  end

  defp movie(attrs) do
    [
      id: 9,
      air_date: ~D[2026-12-20],
      title: "Harbor of Quiet Lanterns",
      media_item_id: 9,
      media_item_title: "Harbor of Quiet Lanterns",
      media_item_type: "movie",
      has_files: true,
      has_downloads: false,
      monitored: true,
      status: :downloaded
    ]
    |> Keyword.merge(attrs)
    |> CalendarEntry.new_movie()
  end

  defp encode(entries) do
    entries
    |> ICS.encode(host: @host, now: @now, url_fun: &"https://#{@host}/media/#{&1.media_item_id}")
    |> IO.iodata_to_binary()
  end

  defp physical_lines(ics) do
    assert String.ends_with?(ics, "\r\n")
    ics |> String.trim_trailing("\r\n") |> String.split("\r\n")
  end

  defp unfold(ics), do: String.replace(ics, "\r\n ", "")

  defp assert_well_formed(ics) do
    for line <- physical_lines(ics) do
      assert byte_size(line) <= 75, "line over 75 octets: #{inspect(line)}"
      assert String.valid?(line), "line is not valid UTF-8: #{inspect(line)}"
      refute String.contains?(line, "\n")
    end
  end

  test "wraps events in a VCALENDAR with CRLF line endings" do
    ics = encode([episode([])])

    assert String.starts_with?(ics, "BEGIN:VCALENDAR\r\n")
    assert String.ends_with?(ics, "END:VCALENDAR\r\n")
    assert ics =~ "\r\nVERSION:2.0\r\n"
    assert ics =~ "\r\nPRODID:-//Mydia//Calendar//EN\r\n"
    assert ics =~ "\r\nX-WR-CALNAME:Mydia\r\n"
    refute ics |> String.replace("\r\n", "") |> String.contains?("\n")
  end

  test "an empty feed is still a valid calendar" do
    ics = encode([])
    assert String.starts_with?(ics, "BEGIN:VCALENDAR\r\n")
    assert String.ends_with?(ics, "END:VCALENDAR\r\n")
    refute ics =~ "BEGIN:VEVENT"
  end

  test "an episode event carries UID, all-day dates, DTSTAMP, URL and status" do
    ics = encode([episode([])]) |> unfold()

    assert ics =~ "\r\nBEGIN:VEVENT\r\n"
    assert ics =~ "\r\nUID:mydia-episode-42@mydia.example.test\r\n"
    assert ics =~ "\r\nDTSTAMP:20261213T102030Z\r\n"
    assert ics =~ "\r\nDTSTART;VALUE=DATE:20261214\r\n"
    assert ics =~ "\r\nDTEND;VALUE=DATE:20261215\r\n"
    assert ics =~ "\r\nSUMMARY:The Copper Orchard · S01E02 · Seedfall\r\n"
    assert ics =~ "\r\nURL:https://mydia.example.test/media/7\r\n"
    assert ics =~ "\r\nDESCRIPTION:Upcoming\r\n"
    assert ics =~ "\r\nEND:VEVENT\r\n"
  end

  test "an episode with a nil title drops the trailing part" do
    ics = encode([episode(title: nil)])
    assert ics =~ "\r\nSUMMARY:The Copper Orchard · S01E02\r\n"
  end

  test "a movie's summary is its title" do
    ics = encode([movie([])]) |> unfold()
    assert ics =~ "\r\nUID:mydia-movie-9@mydia.example.test\r\n"
    assert ics =~ "\r\nSUMMARY:Harbor of Quiet Lanterns\r\n"
    assert ics =~ "\r\nDESCRIPTION:Downloaded\r\n"
  end

  test "DTEND crosses a month boundary" do
    ics = encode([movie(air_date: ~D[2026-12-31])])
    assert ics =~ "\r\nDTEND;VALUE=DATE:20270101\r\n"
  end

  test "escapes backslash, semicolon, comma and newline" do
    ics = encode([movie(title: "A\\B;C,D\nE")])
    assert ics =~ "\r\n" <> ~S"SUMMARY:A\\B\;C\,D\nE" <> "\r\n"
  end

  test "folds a long accented summary at 75 octets without splitting a codepoint" do
    title = Enum.map_join(1..3, " ", fn _ -> "Le Cœur des Châtaigniers, partie 1; l'été" end)
    ics = encode([episode(title: title)])

    assert_well_formed(ics)

    escaped = title |> String.replace(",", ~S"\,") |> String.replace(";", ~S"\;")
    expected = "SUMMARY:The Copper Orchard · S01E02 · #{escaped}"

    assert byte_size(expected) > 75
    assert unfold(ics) =~ "\r\n#{expected}\r\n"
  end

  test "folds CJK and emoji past column 75 into valid lines" do
    title = String.duplicate("銅の果樹園🍐👩‍👩‍👧‍👦", 8)
    ics = encode([movie(title: title, media_item_title: title)])

    assert_well_formed(ics)
    assert unfold(ics) =~ "\r\nSUMMARY:#{title}\r\n"
  end

  test "each status maps to a description" do
    for {status, label} <- [
          downloaded: "Downloaded",
          upcoming: "Upcoming",
          downloading: "Downloading",
          missing: "Missing"
        ] do
      assert encode([episode(status: status)]) =~ "\r\nDESCRIPTION:#{label}\r\n"
    end
  end
end
