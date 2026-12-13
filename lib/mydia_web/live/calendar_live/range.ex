defmodule MydiaWeb.CalendarLive.Range do
  @moduledoc """
  Pure date-range math for the calendar views (agenda, week, month).

  No I/O and no clock access: callers pass `today` or the focus date in, so
  the result always reflects the user's time zone rather than UTC.
  """

  @type week_start :: :monday | :sunday
  @type view :: :agenda | :week | :month

  @agenda_step_days 14
  @week_step_days 7

  @doc "The `days` days starting at `date` (inclusive)."
  @spec agenda(Date.t(), pos_integer()) :: Date.Range.t()
  def agenda(%Date{} = date, days) when is_integer(days) and days > 0 do
    Date.range(date, Date.add(date, days - 1))
  end

  @doc "The 7 days of the week containing `date`."
  @spec week(Date.t(), week_start()) :: Date.Range.t()
  def week(%Date{} = date, week_start) when week_start in [:monday, :sunday] do
    Date.range(
      Date.beginning_of_week(date, week_start),
      Date.end_of_week(date, week_start)
    )
  end

  @doc """
  The visible grid for the month containing `date`.

  `range` is padded out to whole weeks and `weeks` is that span chunked by 7.
  Padding never adds a fully empty row: it only extends to the nearest week
  boundary. Callers dim dates that fall outside `month`.
  """
  @spec month_grid(Date.t(), week_start()) :: %{
          range: Date.Range.t(),
          weeks: [[Date.t()]],
          month: {integer(), 1..12}
        }
  def month_grid(%Date{year: year, month: month} = date, week_start)
      when week_start in [:monday, :sunday] do
    first = Date.beginning_of_week(Date.beginning_of_month(date), week_start)
    last = Date.end_of_week(Date.end_of_month(date), week_start)
    range = Date.range(first, last)

    %{range: range, weeks: Enum.chunk_every(range, 7), month: {year, month}}
  end

  @doc """
  Moves the focus date one step in `direction`: agenda by 14 days, week by 7,
  month by one calendar month (the day is clamped, so Jan 31 becomes Feb 28/29).
  """
  @spec step(view(), Date.t(), :prev | :next) :: Date.t()
  def step(:agenda, date, direction), do: Date.add(date, sign(direction) * @agenda_step_days)
  def step(:week, date, direction), do: Date.add(date, sign(direction) * @week_step_days)
  def step(:month, date, direction), do: Date.shift(date, month: sign(direction))

  defp sign(:next), do: 1
  defp sign(:prev), do: -1
end
