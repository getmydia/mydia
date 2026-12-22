# Writes crates/relay's Elixir-derived fixtures. Run by scripts/relay-fixtures.sh
# inside a worktree of the Elixir relay (metadata-relay/) at the pinned commit:
#
#   MIX_ENV=test SQLITE_DB_PATH=<db> RELAY_FIXTURE_TMP=<dir> mix run --no-start gen-relay-fixtures.exs <out>
#
# Output: <out>/sqlite.sql, <out>/elixir.db, <out>/etf/*.bin, <out>/etf/cases.json
Logger.configure(level: :warning)
[out] = System.argv()
db_path = System.fetch_env!("SQLITE_DB_PATH")
tmp = System.get_env("RELAY_FIXTURE_TMP") || System.tmp_dir!()
File.mkdir_p!(Path.join(out, "etf"))
File.rm(db_path)

# config/test.exs points the Repo at a sandboxed file under config/; this
# script wants a plain pool on its own file, and the file dirs in a temp dir.
repo_config =
  Application.get_env(:metadata_relay, MetadataRelay.Repo)
  |> Keyword.drop([:pool])
  |> Keyword.merge(database: db_path, pool_size: 1)

Application.put_env(:metadata_relay, MetadataRelay.Repo, repo_config)

Application.put_env(
  :metadata_relay,
  :player_logs,
  Application.get_env(:metadata_relay, :player_logs) |> Keyword.put(:dir, Path.join(tmp, "player_logs"))
)

Application.put_env(
  :metadata_relay,
  :backup,
  Application.get_env(:metadata_relay, :backup) |> Keyword.put(:dir, Path.join(tmp, "backup"))
)

{:ok, _} = Application.ensure_all_started(:ecto_sqlite3)
{:ok, _} = Application.ensure_all_started(:jason)
{:ok, _} = Application.ensure_all_started(:error_tracker)
{:ok, _} = MetadataRelay.Repo.start_link([])
{:ok, _} = MetadataRelay.RateLimiter.start_link([])

alias MetadataRelay.Repo

Ecto.Migrator.run(Repo, "priv/repo/migrations", :up, all: true, log: false)

# --- one row per table, through the contexts, every column non-null ---------

{:ok, _} =
  MetadataRelay.Feedback.create_submission(%{
    "type" => "bug",
    "message" => "Playback stalls after seeking. Ünïcödé ✓",
    "contact" => "user@example.com",
    "instance_id" => "instance-0001",
    "mydia_version" => "0.25.0",
    "source_ip" => "203.0.113.7",
    "state" => "read",
    "github_ref" => "getmydia/mydia#123"
  })

{:ok, _} =
  MetadataRelay.UpdateCheck.record(
    %{
      "install_id" => String.duplicate("ab", 32),
      "version" => "0.25.0",
      "arch" => "x86_64",
      "db" => "sqlite"
    },
    ~U[2026-12-14 10:30:00Z]
  )

alias MetadataRelay.PlayerLogs

now_ms = System.os_time(:millisecond)

lines =
  [
    %{
      "type" => "meta",
      "device_id" => "11111111-2222-4333-8444-555555555555",
      "kind" => "report",
      "device_name" => "Living room TV",
      "platform" => "android",
      "os_version" => "14",
      "app_version" => "1.2.3",
      "build" => "456",
      "note" => "Black screen on start"
    },
    %{"t" => now_ms - 2000, "l" => "info", "tag" => "player", "msg" => "start", "sid" => "s1", "src" => "dart"},
    %{"t" => now_ms - 1000, "l" => "error", "tag" => "net", "msg" => "timeout", "sid" => "s1", "src" => "rust"}
  ]
  |> Enum.map_join("\n", &Jason.encode!/1)

{:ok, batch} = PlayerLogs.Ingest.decode(:zlib.gzip(lines), 10_000_000)
{:ok, {:report, _code}} = PlayerLogs.ingest(batch)

alias MetadataRelay.Backup

b = fn n -> :binary.copy(<<n>>, 32) end
vault_id = String.duplicate("0a", 16)

{:ok, ^vault_id} =
  Backup.create_vault(%{
    vault_id: vault_id,
    signer: b.(1),
    slot_id: String.duplicate("11", 8),
    envelope: "envelope-one",
    box_pub: b.(2),
    recovery_signer: b.(3),
    recovery_slot_id: String.duplicate("22", 8),
    recovery_envelope: "envelope-recovery",
    recovery_box_pub: b.(4),
    lookup_hash: String.duplicate("cd", 32)
  })

{:ok, 1} = Backup.put_slot(vault_id, b.(1), String.duplicate("11", 8), "slot ciphertext", nil, 1)

ErrorTracker.add_breadcrumb("crash report received")

%ErrorTracker.Occurrence{} =
  ErrorTracker.report(
    {"RuntimeError", "boom: Ünïcödé"},
    [{nil, "Mydia.Downloads.import_download", 2, [file: ~c"lib/mydia/downloads.ex", line: 42]}],
    %{
      source: "player",
      version: "0.25.0",
      environment: "production",
      occurred_at: "2026-12-14T10:30:00Z",
      metadata: %{"module" => "Mydia.Downloads", "attempt" => 3}
    }
  )

# --- checks: a row in every table, no NULL in any column ---------------------

q = fn sql -> Ecto.Adapters.SQL.query!(Repo, sql, []).rows end

tables =
  q.("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name")
  |> List.flatten()

data_tables = tables -- ["schema_migrations"]

for t <- data_tables do
  [[n]] = q.("SELECT count(*) FROM #{t}")
  cols = q.("SELECT name FROM pragma_table_info('#{t}')") |> List.flatten()
  nulls = for c <- cols, [[k]] = q.("SELECT count(*) FROM #{t} WHERE #{c} IS NULL"), k > 0, do: c
  IO.puts("#{t}: #{n} row(s), null columns: #{inspect(nulls)}")
  if n == 0 or (nulls != [] and t != "error_tracker_meta"), do: raise("#{t}: empty or has NULLs")
end

[[1]] = q.("SELECT count(*) FROM feedback_submissions")

# --- baseline SQL: schema in creation order, then the bookkeeping rows ------

literal = fn
  nil -> "NULL"
  n when is_integer(n) -> Integer.to_string(n)
  s when is_binary(s) -> "'" <> String.replace(s, "'", "''") <> "'"
end

schema =
  q.("SELECT sql FROM sqlite_master WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite_%' ORDER BY rowid")
  |> Enum.map(fn [sql] -> sql <> ";\n" end)

inserts = fn table, cols ->
  q.("SELECT #{Enum.join(cols, ", ")} FROM #{table} ORDER BY 1")
  |> Enum.map(fn row ->
    "INSERT INTO #{table} (#{Enum.join(cols, ", ")}) VALUES (#{Enum.map_join(row, ", ", literal)});\n"
  end)
end

File.write!(
  Path.join(out, "sqlite.sql"),
  [
    "-- Generated by scripts/relay-fixtures.sh from the Elixir relay's migrations. Do not edit.\n",
    schema,
    inserts.("schema_migrations", ["version", "inserted_at"]),
    inserts.("error_tracker_meta", ["key", "value"])
  ]
)

# Fold the WAL into the main file so a plain copy is the whole database.
q.("PRAGMA wal_checkpoint(TRUNCATE)")
GenServer.stop(Repo)
File.cp!(db_path, Path.join(out, "elixir.db"))

# --- ETF cases: the cached-response map, as Cache.Redis stores it -----------

big = String.duplicate("0123456789abcdef", 300 * 1024 |> div(16))
true = byte_size(big) == 300 * 1024

cases = [
  {"empty_headers", 200, [], "{}"},
  {"empty_body", 204, [{"content-type", "application/json"}], ""},
  {"status_299", 299, [{"content-type", "text/plain"}], "ok"},
  {"large_body", 200, [{"content-type", "application/octet-stream"}], big},
  {"utf8_headers", 200, [{"x-título", "valor-ñ-✓"}, {"content-type", "text/plain; charset=utf-8"}], "héllo"},
  {"status_70000", 70_000, [{"x-a", "b"}], "big status"}
]

ttl_ms = 3_600_000
stored_at_ms = 1_700_000_000_000

entries =
  for {name, status, headers, body} <- cases do
    term = %{status: status, headers: headers, body: body, ttl_ms: ttl_ms, stored_at_ms: stored_at_ms}
    File.write!(Path.join([out, "etf", "#{name}.bin"]), :erlang.term_to_binary(term))

    %{
      "name" => name,
      "term" => %{
        "status" => status,
        "headers" => Enum.map(headers, fn {k, v} -> [k, v] end),
        "body_b64" => Base.encode64(body),
        "ttl_ms" => ttl_ms,
        "stored_at_ms" => stored_at_ms
      },
      "file" => "etf/#{name}.bin"
    }
  end

File.write!(Path.join([out, "etf", "cases.json"]), Jason.encode!(entries, pretty: true) <> "\n")
IO.puts("wrote #{length(entries)} ETF cases (OTP #{:erlang.system_info(:otp_release)})")
