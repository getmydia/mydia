defmodule MydiaWeb.Calendar.ICS do
  @moduledoc """
  Encodes calendar entries as an RFC 5545 iCalendar document.

  Hand-rolled because the feed only needs all-day `VEVENT`s, and the two parts
  that are easy to get wrong are covered here and in its tests:

    * TEXT values escape `\\`, `;`, `,` and newlines.
    * Content lines fold at 75 octets (RFC 5545 section 3.1), counting the
      leading space of a continuation line, and never split a UTF-8 codepoint.
      Folding walks codepoints rather than graphemes: a long emoji ZWJ sequence
      can be a single grapheme wider than a whole line.

  Every line ends in CRLF.
  """

  alias Mydia.Media.Structs.CalendarEntry
  alias MydiaWeb.CalendarLive.Components

  @max_octets 75

  @type opts :: [
          host: String.t(),
          url_fun: (CalendarEntry.t() -> String.t()),
          now: DateTime.t()
        ]

  @doc """
  Returns the document as iodata.

  ## Options

    * `:host` (required) - the right-hand side of every `UID`
    * `:url_fun` (required) - builds an entry's `URL` (its media page)
    * `:now` - the `DTSTAMP`, defaults to the current UTC time
  """
  @spec encode([CalendarEntry.t()], opts()) :: iodata()
  def encode(entries, opts) do
    host = Keyword.fetch!(opts, :host)
    url_fun = Keyword.fetch!(opts, :url_fun)
    stamp = opts |> Keyword.get_lazy(:now, &DateTime.utc_now/0) |> format_stamp()

    [
      line("BEGIN:VCALENDAR"),
      line("VERSION:2.0"),
      line("PRODID:-//Mydia//Calendar//EN"),
      line("CALSCALE:GREGORIAN"),
      line("METHOD:PUBLISH"),
      line("X-WR-CALNAME:Mydia"),
      Enum.map(entries, &event(&1, host, url_fun, stamp)),
      line("END:VCALENDAR")
    ]
  end

  defp event(%CalendarEntry{} = entry, host, url_fun, stamp) do
    [
      line("BEGIN:VEVENT"),
      line("UID:" <> escape("mydia-#{entry.type}-#{entry.id}@#{host}")),
      line("DTSTAMP:" <> stamp),
      line("DTSTART;VALUE=DATE:" <> format_date(entry.air_date)),
      line("DTEND;VALUE=DATE:" <> format_date(Date.add(entry.air_date, 1))),
      line("SUMMARY:" <> escape(summary(entry))),
      line("DESCRIPTION:" <> escape(Components.status_label(entry.status))),
      # URL is a URI value, not TEXT, so it is not backslash-escaped.
      line("URL:" <> url_fun.(entry)),
      # An air date is not a meeting: keep it out of free/busy.
      line("TRANSP:TRANSPARENT"),
      line("END:VEVENT")
    ]
  end

  defp summary(%CalendarEntry{type: "episode"} = entry) do
    code = "S#{pad(entry.season_number)}E#{pad(entry.episode_number)}"

    case entry.title do
      title when title in [nil, ""] -> "#{entry.media_item_title} · #{code}"
      title -> "#{entry.media_item_title} · #{code} · #{title}"
    end
  end

  defp summary(%CalendarEntry{} = entry), do: entry.title || entry.media_item_title || ""

  defp pad(nil), do: "00"
  defp pad(n), do: n |> Integer.to_string() |> String.pad_leading(2, "0")

  defp format_date(%Date{} = date), do: Calendar.strftime(date, "%Y%m%d")

  defp format_stamp(%DateTime{} = now) do
    now |> DateTime.shift_zone!("Etc/UTC") |> Calendar.strftime("%Y%m%dT%H%M%SZ")
  end

  defp escape(text) do
    text
    |> String.replace("\\", "\\\\")
    |> String.replace(";", "\\;")
    |> String.replace(",", "\\,")
    |> String.replace(["\r\n", "\n", "\r"], "\\n")
  end

  # Folds one content line and terminates it. The first physical line holds
  # up to 75 octets; each continuation is a space plus up to 74.
  defp line(content) when byte_size(content) <= @max_octets, do: [content, "\r\n"]

  defp line(content) do
    {head, rest} = split_at_octets(content, @max_octets)
    [head, "\r\n" | continuation(rest)]
  end

  defp continuation(""), do: []

  defp continuation(rest) do
    {head, rest} = split_at_octets(rest, @max_octets - 1)
    [" ", head, "\r\n" | continuation(rest)]
  end

  # Splits at the last codepoint boundary at or before `max` octets.
  defp split_at_octets(text, max) do
    offset = boundary(text, max, 0)
    {binary_part(text, 0, offset), binary_part(text, offset, byte_size(text) - offset)}
  end

  defp boundary(text, max, offset) do
    case String.next_codepoint(binary_part(text, offset, byte_size(text) - offset)) do
      {codepoint, _rest} when offset + byte_size(codepoint) <= max ->
        boundary(text, max, offset + byte_size(codepoint))

      _ ->
        offset
    end
  end
end
