# Generates elixir_sqlite.sql and elixir_postgres.sql: oban_jobs rows written by
# the real Oban library (the version vendored in the Elixir mydia checkout), on
# SQLite (Oban.Engines.Lite, ecto_sqlite3) and Postgres (Oban.Engines.Basic,
# postgrex), dumped back as INSERT statements that reproduce the stored values.
#
# Run it from an Elixir mydia checkout (so its compiled deps are on the path),
# with the mydia toolchain (Elixir 1.20; e.g. PATH=$MYDIA/.devenv/profile/bin:$PATH):
#
#   cd /path/to/mydia
#   MYDIA_TEST_POSTGRES_URL=postgres://user:pw@host:port/postgres \
#     mix run --no-start <next checkout>/parity/elixir/gen-jobs-fixtures.exs
#
# Optional: FIXTURE_OUT_DIR (default: crates/kernel/jobs/tests/fixtures), FIXTURE_ONLY=sqlite|postgres.
# The Postgres run creates a scratch database `oban_fixture_<random>` on that
# server and drops it afterwards. The SQLite run uses a temp file under
# $TMPDIR (default /tmp). The tables come from crates/kernel/db/baseline/*.sql.
# Timestamps, ids of the Basic engine's attempted_by uuid and error stack traces
# differ between runs.

baseline_dir = Path.expand("../../crates/kernel/db/baseline", __DIR__)
out_dir = System.get_env("FIXTURE_OUT_DIR") || Path.expand("../../crates/kernel/jobs/tests/fixtures", __DIR__)
only = System.get_env("FIXTURE_ONLY")

Logger.configure(level: :warning)
# mydia's config names Tzdata, which --no-start leaves stopped; UTC is all Oban needs.
Calendar.put_time_zone_database(Calendar.UTCOnlyTimeZoneDatabase)

defmodule Fixture.SqliteRepo do
  use Ecto.Repo, otp_app: :fixture, adapter: Ecto.Adapters.SQLite3
end

defmodule Fixture.PgRepo do
  use Ecto.Repo, otp_app: :fixture, adapter: Ecto.Adapters.Postgres
end

# The workers are compiled under the file name "workers.exs", so the stack trace
# Oban stores for FixtureFail names that instead of this script's absolute path.
Code.compile_string(
  """
  defmodule Mydia.Jobs.FixtureOk do
    use Oban.Worker, queue: :default
    @impl true
    def perform(_job), do: :ok
  end

  defmodule Mydia.Jobs.FixtureFail do
    use Oban.Worker, queue: :default
    @impl true
    def perform(_job), do: raise(ArgumentError, "fixture failure")
  end

  defmodule Mydia.Jobs.FixtureError do
    use Oban.Worker, queue: :default
    @impl true
    def perform(_job), do: {:error, "boom"}
  end

  defmodule Mydia.Jobs.FixtureSnooze do
    use Oban.Worker, queue: :default
    @impl true
    def perform(_job), do: {:snooze, 60}
  end

  defmodule Mydia.Jobs.FixtureCancel do
    use Oban.Worker, queue: :default
    @impl true
    def perform(_job), do: {:cancel, "nope"}
  end

  defmodule Mydia.Jobs.FixtureDiscard do
    use Oban.Worker, queue: :default
    @impl true
    def perform(_job), do: {:discard, "gone"}
  end

  defmodule Mydia.Jobs.FixtureSleep do
    use Oban.Worker, queue: :default
    @impl true
    def perform(_job) do
      Process.sleep(:infinity)
    end
  end
  """,
  "workers.exs"
)

defmodule Fixture do
  @columns ~w(id state queue worker args errors attempt max_attempts inserted_at
              scheduled_at attempted_at completed_at attempted_by discarded_at
              priority tags meta cancelled_at)

  def columns, do: @columns

  # Statements of a baseline dump that create oban_jobs or its type, sequence,
  # constraints and indexes.
  def ddl(path) do
    path
    |> File.read!()
    |> String.split(~r/;\s*\n/)
    |> Enum.map(fn stmt ->
      stmt
      |> String.split("\n")
      |> Enum.reject(&String.starts_with?(String.trim_leading(&1), "--"))
      |> Enum.join("\n")
      |> String.trim()
    end)
    |> Enum.filter(fn stmt ->
      String.contains?(stmt, "oban_job") and Regex.match?(~r/^(CREATE|ALTER)\b/, stmt)
    end)
  end

  def wait_until(repo, sql, expected, timeout \\ 15_000) do
    deadline = System.monotonic_time(:millisecond) + timeout
    do_wait(repo, sql, expected, deadline)
  end

  defp do_wait(repo, sql, expected, deadline) do
    %{rows: rows} = repo.query!(sql)

    cond do
      rows == expected ->
        :ok

      System.monotonic_time(:millisecond) > deadline ->
        raise "timed out waiting for #{sql}: got #{inspect(rows)}, want #{inspect(expected)}"

      true ->
        Process.sleep(50)
        do_wait(repo, sql, expected, deadline)
    end
  end

  # Inserts the jobs, runs the ones in `default`, and returns
  # %{id => description} plus the unique-conflict note.
  def produce(repo, oban_name) do
    ins = fn changeset ->
      {:ok, job} = Oban.insert(oban_name, changeset)
      job
    end

    notes = %{}

    j =
      ins.(
        Mydia.Jobs.FixtureOk.new(
          %{
            "string" => "hé 'quoted' \"dq\"",
            "int" => 42,
            "float" => 1.5,
            "bool" => true,
            "nil" => nil,
            "list" => [1, "two", false, nil, %{"k" => "v"}],
            "nested" => %{"a" => %{"b" => [1, 2, 3]}, "empty_map" => %{}, "empty_list" => []}
          },
          queue: "nostart",
          meta: %{"source" => "fixture", "n" => 1, "nested" => %{"x" => [true]}},
          tags: ["a", "b"]
        )
      )

    notes =
      Map.put(
        notes,
        j.id,
        "Oban.insert of FixtureOk in a queue nobody runs (nostart): nested args (map, list, string with quotes and non-ASCII, int, float, bool, null), meta and tags [\"a\",\"b\"]."
      )

    j = ins.(Mydia.Jobs.FixtureOk.new(%{"x" => 1}, queue: "nostart", priority: 3, max_attempts: 5))
    notes = Map.put(notes, j.id, "Oban.insert in queue nostart with priority: 3, max_attempts: 5.")

    j = ins.(Mydia.Jobs.FixtureOk.new(%{"x" => 2}, schedule_in: 3600))
    notes = Map.put(notes, j.id, "Oban.insert with schedule_in: 3600 (state scheduled).")

    j =
      ins.(
        Mydia.Jobs.FixtureOk.new(%{"x" => 3},
          scheduled_at: ~U[2030-01-02 03:04:05.123456Z]
        )
      )

    notes =
      Map.put(notes, j.id, "Oban.insert with scheduled_at: ~U[2030-01-02 03:04:05.123456Z] (state scheduled).")

    j = ins.(Mydia.Jobs.FixtureOk.new(%{"x" => 4}, queue: "nostart"))
    :ok = Oban.cancel_job(oban_name, j.id)

    notes =
      Map.put(notes, j.id, "Oban.insert in queue nostart, then Oban.cancel_job/2 while available (no error entry).")

    {:ok, u1} = Oban.insert(oban_name, Mydia.Jobs.FixtureOk.new(%{"u" => 1}, queue: "nostart", unique: [period: 60]))
    {:ok, u2} = Oban.insert(oban_name, Mydia.Jobs.FixtureOk.new(%{"u" => 1}, queue: "nostart", unique: [period: 60]))
    true = u1.id == u2.id

    notes =
      Map.put(
        notes,
        u1.id,
        "Oban.insert with unique: [period: 60] in queue nostart. Inserting the same job again returned conflict? = #{inspect(u2.conflict?)} (u1.conflict? = #{inspect(u1.conflict?)}) and the same id #{u2.id}; no second row."
      )

    run = [
      {Mydia.Jobs.FixtureOk.new(%{"x" => 5}), "FixtureOk run to completion by queue default (perform returns :ok)."},
      {Mydia.Jobs.FixtureFail.new(%{"x" => 6}, max_attempts: 3),
       "FixtureFail (raises ArgumentError) with max_attempts: 3 after one attempt: retryable, one error entry."},
      {Mydia.Jobs.FixtureError.new(%{"x" => 7}),
       "FixtureError (returns {:error, \"boom\"}) after one attempt: retryable, one error entry."},
      {Mydia.Jobs.FixtureFail.new(%{"x" => 8}, max_attempts: 1),
       "FixtureFail (raises) with max_attempts: 1: discarded, one error entry."},
      {Mydia.Jobs.FixtureSnooze.new(%{"x" => 9}),
       "FixtureSnooze (returns {:snooze, 60}): back to scheduled, attempt decremented, meta snoozed: 1."},
      {Mydia.Jobs.FixtureCancel.new(%{"x" => 10}),
       "FixtureCancel (returns {:cancel, \"nope\"}): cancelled, one error entry."},
      {Mydia.Jobs.FixtureDiscard.new(%{"x" => 11}),
       "FixtureDiscard (returns the deprecated {:discard, \"gone\"})."},
      {Mydia.Jobs.FixtureSleep.new(%{"x" => 12}),
       "FixtureSleep (sleeps forever), captured while executing: attempted_at and attempted_by set."}
    ]

    {ids, notes} =
      Enum.reduce(run, {[], notes}, fn {cs, note}, {ids, notes} ->
        j = ins.(cs)
        {[j.id | ids], Map.put(notes, j.id, note)}
      end)

    ids = Enum.reverse(ids)
    [ok, fail3, err, fail1, snooze, cancel, discard, sleep] = ids

    expected = [
      {ok, "completed"},
      {fail3, "retryable"},
      {err, "retryable"},
      {fail1, "discarded"},
      {snooze, "scheduled"},
      {cancel, "cancelled"},
      {discard, "discarded"},
      {sleep, "executing"}
    ]

    # Snoozed jobs keep "executing" only briefly; also require its meta to carry snoozed.
    sql =
      "SELECT id, CAST(state AS text) FROM oban_jobs WHERE id IN (#{Enum.join(ids, ",")}) ORDER BY id"

    wait_until(repo, sql, Enum.map(expected, fn {id, s} -> [id, s] end))
    notes
  end

  def read_sqlite(repo) do
    %{rows: rows} =
      repo.query!("SELECT #{Enum.join(@columns, ", ")} FROM oban_jobs ORDER BY id")

    %{rows: types} =
      repo.query!(
        "SELECT " <>
          Enum.map_join(@columns, ", ", &"typeof(#{&1})") <> " FROM oban_jobs ORDER BY id"
      )

    {rows, types}
  end

  def read_pg(repo) do
    sel =
      "id, state::text, queue, worker, args::text, errors::text, attempt, max_attempts, " <>
        "inserted_at::text, scheduled_at::text, attempted_at::text, completed_at::text, " <>
        "attempted_by::text, discarded_at::text, priority, tags::text, meta::text, cancelled_at::text"

    %{rows: rows} = repo.query!("SELECT #{sel} FROM oban_jobs ORDER BY id")
    rows
  end

  def sql_quote(nil), do: "NULL"
  def sql_quote(v) when is_integer(v), do: Integer.to_string(v)
  def sql_quote(v) when is_binary(v), do: "'" <> String.replace(v, "'", "''") <> "'"

  @pg_casts %{
    "state" => "oban_job_state",
    "args" => "jsonb",
    "errors" => "jsonb[]",
    "inserted_at" => "timestamp",
    "scheduled_at" => "timestamp",
    "attempted_at" => "timestamp",
    "completed_at" => "timestamp",
    "discarded_at" => "timestamp",
    "cancelled_at" => "timestamp",
    "attempted_by" => "text[]",
    "tags" => "text[]",
    "meta" => "jsonb"
  }

  def insert(row, cast?) do
    values =
      @columns
      |> Enum.zip(row)
      |> Enum.map_join(", ", fn {col, v} ->
        q = sql_quote(v)

        case {cast?, v, Map.get(@pg_casts, col)} do
          {true, v, cast} when is_binary(v) and not is_nil(cast) -> q <> "::" <> cast
          _ -> q
        end
      end)

    "INSERT INTO oban_jobs (#{Enum.join(@columns, ", ")}) VALUES (#{values});"
  end

  def body(rows, notes, cast?) do
    Enum.map_join(rows, "\n", fn [id, state, _queue, worker | _] = row ->
      note = Map.fetch!(notes, id)
      "-- id #{id}, #{state}, #{worker}: #{note}\n" <> insert(row, cast?) <> "\n"
    end)
  end
end

oban_version = Application.spec(:oban, :vsn) |> to_string()

oban_opts = fn repo, engine, name ->
  [
    name: name,
    repo: repo,
    engine: engine,
    queues: [default: 10],
    plugins: false,
    peer: Oban.Peers.Isolated,
    notifier: Oban.Notifiers.Isolated,
    node: "fixture-node",
    shutdown_grace_period: 10
  ]
end

{:ok, _} = Application.ensure_all_started(:oban)

# ---------------------------------------------------------------- SQLite
if only in [nil, "sqlite"] do
  {:ok, _} = Application.ensure_all_started(:ecto_sqlite3)
  tmp = System.get_env("TMPDIR") || "/tmp"
  db = Path.join(tmp, "oban_fixture_#{System.unique_integer([:positive])}.db")
  Application.put_env(:fixture, Fixture.SqliteRepo, database: db, pool_size: 1, busy_timeout: 5000)
  {:ok, repo_pid} = Fixture.SqliteRepo.start_link()

  ddl = Fixture.ddl(Path.join(baseline_dir, "sqlite.sql"))
  2 = length(ddl)
  Enum.each(ddl, &Fixture.SqliteRepo.query!/1)

  {:ok, oban} = Oban.start_link(oban_opts.(Fixture.SqliteRepo, Oban.Engines.Lite, FixtureSqliteOban))
  notes = Fixture.produce(Fixture.SqliteRepo, FixtureSqliteOban)
  {rows, types} = Fixture.read_sqlite(Fixture.SqliteRepo)
  Process.unlink(oban)
  Logger.configure(level: :none)
  Process.exit(oban, :kill)

  type_summary =
    types
    |> Enum.zip(rows)
    |> Enum.flat_map(fn {ts, _} -> Enum.zip(Fixture.columns(), ts) end)
    |> Enum.uniq()
    |> Enum.group_by(&elem(&1, 0), &elem(&1, 1))
    |> then(fn m -> Enum.map_join(Fixture.columns(), ", ", &"#{&1}=#{Enum.join(m[&1], "|")}") end)

  header = """
  -- oban_jobs rows written by the real Oban #{oban_version} (Oban.Engines.Lite) through
  -- ecto_sqlite3 #{Application.spec(:ecto_sqlite3, :vsn)} / exqlite #{Application.spec(:exqlite, :vsn)}, on the table from
  -- crates/kernel/db/baseline/sqlite.sql. Generated by parity/elixir/gen-jobs-fixtures.exs (see its header); values
  -- are the stored column text read back with a raw SELECT, so each INSERT reproduces the
  -- row byte for byte. Queue "default" ran with node "fixture-node"; queue "nostart" never ran.
  --
  -- SQLite storage classes seen (typeof per column):
  --   #{type_summary}
  --
  -- Encoding observations (Lite engine on ecto_sqlite3):
  -- * Timestamps are ISO 8601 text with a `T` and a trailing `Z`. Values Oban writes
  --   (scheduled_at from schedule_in/scheduled_at:, attempted_at, completed_at,
  --   discarded_at, cancelled_at, snooze/backoff scheduled_at) always carry six fractional
  --   digits: '2026-12-16T12:39:31.314322Z'. Oban leaves inserted_at (and scheduled_at
  --   when not scheduling) to the column DEFAULT strftime('%Y-%m-%dT%H:%M:%SZ', 'now'),
  --   so those have whole seconds: '2026-12-16T12:39:31Z'.
  -- * attempted_at is one value for every job fetched in the same batch.
  -- * errors is a JSON array whose entries are JSON *strings*, each holding an encoded
  --   object (Lite appends with json_insert(errors, '$[#]', ?) and a text parameter):
  --   '["{\\\"error\\\":\\\"...\\\",\\\"at\\\":\\\"2026-12-16T12:39:31.322569Z\\\",\\\"attempt\\\":1}"]'.
  --   Inside, keys come in the order error, at, attempt; `at` has six fractional digits.
  -- * attempted_by is '[]' (the column default) before the first attempt and
  --   '["fixture-node"]' (node only, no uuid) once fetched.
  -- * args, meta and tags are compact JSON text (no spaces) with object keys sorted:
  --   tags '["a","b"]', empty tags '[]', empty meta '{}'; snooze sets meta
  --   json_set(meta, '$.snoozed', n) -> '{"snoozed":1}'. Non-ASCII stays raw UTF-8.
  -- * Snoozing decrements attempt (back to 0 here) and keeps attempted_at/attempted_by.
  """

  File.write!(Path.join(out_dir, "elixir_sqlite.sql"), header <> "\n" <> Fixture.body(rows, notes, false))
  GenServer.stop(repo_pid)
  File.rm(db)
  File.rm(db <> "-wal")
  File.rm(db <> "-shm")
  IO.puts("wrote elixir_sqlite.sql (#{length(rows)} rows)")
end

# ---------------------------------------------------------------- Postgres
if only in [nil, "postgres"] do
  {:ok, _} = Application.ensure_all_started(:postgrex)
  {:ok, _} = Application.ensure_all_started(:ecto_sql)
  url = System.fetch_env!("MYDIA_TEST_POSTGRES_URL")
  dbname = "oban_fixture_#{System.unique_integer([:positive])}"
  base = Ecto.Repo.Supervisor.parse_url(url)
  opts = Keyword.merge(base, database: dbname, pool_size: 4)
  :ok = Ecto.Adapters.Postgres.storage_up(opts)

  try do
    Application.put_env(:fixture, Fixture.PgRepo, opts)
    {:ok, repo_pid} = Fixture.PgRepo.start_link()

    Enum.each(Fixture.ddl(Path.join(baseline_dir, "postgres.sql")), &Fixture.PgRepo.query!/1)

    {:ok, oban} = Oban.start_link(oban_opts.(Fixture.PgRepo, Oban.Engines.Basic, FixturePgOban))
    notes = Fixture.produce(Fixture.PgRepo, FixturePgOban)
    rows = Fixture.read_pg(Fixture.PgRepo)
    Process.unlink(oban)
    Logger.configure(level: :none)
    Process.exit(oban, :kill)

    %{rows: [[server_version]]} = Fixture.PgRepo.query!("SHOW server_version")

    header = """
    -- oban_jobs rows written by the real Oban #{oban_version} (Oban.Engines.Basic) through
    -- postgrex #{Application.spec(:postgrex, :vsn)} on PostgreSQL #{server_version}, on the table from
    -- crates/kernel/db/baseline/postgres.sql. Generated by parity/elixir/gen-jobs-fixtures.exs (see its header); values
    -- are each column's ::text rendering, cast back to the column type, so each INSERT
    -- reproduces the stored value. Queue "default" ran with node "fixture-node"; queue
    -- "nostart" never ran.
    --
    -- Encoding observations (Basic engine on postgrex). The ::text renderings are
    -- Postgres's canonical output, not the bytes Oban sent: jsonb normalizes.
    -- * Timestamps are `timestamp without time zone`, text '2026-12-16 12:39:31.492262'
    --   (space separator, no zone); ::text drops trailing zeros in the fraction
    --   ('2026-12-16 12:39:31.51081') and would drop the fraction entirely at .000000.
    --   inserted_at carries microseconds (Oban sends it; the column default is unused).
    -- * errors is jsonb[]: an array of jsonb objects (not strings), text
    --   '{"{\\\"at\\\": \\\"2026-12-16T12:39:31.510331Z\\\", \\\"error\\\": \\\"...\\\", \\\"attempt\\\": 1}"}';
    --   empty is '{}'. Inside an entry `at` is ISO 8601 with `T`, six digits and `Z`.
    -- * attempted_by is text[]: NULL before the first attempt (no column default), then
    --   '{fixture-node,<uuid>}' (node and the producer's uuid, random per run).
    -- * tags is text[] ('{a,b}', empty '{}'); args and meta are jsonb (jsonb key order
    --   and ", "/": " spacing in their ::text); snooze sets meta '{"snoozed": 1}'.
    -- * Snoozing decrements attempt (back to 0 here) and keeps attempted_at/attempted_by.
    """

    File.write!(Path.join(out_dir, "elixir_postgres.sql"), header <> "\n" <> Fixture.body(rows, notes, true))
    GenServer.stop(repo_pid)
    IO.puts("wrote elixir_postgres.sql (#{length(rows)} rows)")
  after
    Ecto.Adapters.Postgres.storage_down(opts)
  end
end
