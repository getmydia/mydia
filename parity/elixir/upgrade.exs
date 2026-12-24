# Runs the pending migrations of an Elixir release, one at a time.
#
# Run it inside a release image (0.2.0 or later), with the environment the
# server takes (DATABASE_PATH, or DATABASE_TYPE=postgres and DATABASE_*,
# SECRET_KEY_BASE, GUARDIAN_SECRET_KEY):
#
#     bin/mydia eval 'Code.eval_file("/config/upgrade.exs")'
#
# Environment:
#
#   ELIXIR_UPGRADE_CAPTURE  path of a file to write every statement to, one JSON
#                           object per line: {"version", "name", "query",
#                           "params"}. Unset or empty: capture nothing. A param
#                           that is not valid UTF-8 is {"base64": "..."}.
#   ELIXIR_UPGRADE_TO       last version to run. Unset or empty: run them all.
#
# Statements go to a file because some migrations print to stdout.

defmodule ElixirUpgrade do
  def run(repo) do
    capture = env("ELIXIR_UPGRADE_CAPTURE")
    file = capture && File.open!(capture, [:write])
    last = env("ELIXIR_UPGRADE_TO")
    last = last && String.to_integer(last)

    {:ok, count, _} =
      Ecto.Migrator.with_repo(repo, fn repo ->
        pending =
          for {:down, version, name} <- Ecto.Migrator.migrations(repo),
              last == nil or version <= last,
              do: {version, name}

        Enum.each(pending, &migrate(repo, file, &1))
        length(pending)
      end)

    if file, do: :ok = File.close(file)
    IO.puts("ran #{count} migrations")
  end

  defp env(name) do
    case System.get_env(name) do
      "" -> nil
      value -> value
    end
  end

  # `up, to:` runs everything pending up to the version, which is this one alone
  # because the versions before it have just run.
  defp migrate(repo, nil, {version, _name}) do
    Ecto.Migrator.run(repo, :up, to: version)
  end

  defp migrate(repo, file, {version, name}) do
    :ok =
      :telemetry.attach(
        __MODULE__,
        [:mydia, :repo, :query],
        &__MODULE__.record/4,
        {file, version, name}
      )

    Ecto.Migrator.run(repo, :up, to: version)

    # telemetry detaches a handler that raises, which would leave a gap.
    :ok = :telemetry.detach(__MODULE__)
  end

  def record(_event, _measurements, %{query: query, params: params}, {file, version, name}) do
    line = %{
      version: version,
      name: name,
      query: IO.iodata_to_binary(query),
      params: plain(params || [])
    }

    IO.binwrite(file, [Jason.encode!(line), ?\n])
  end

  defp plain(value) when is_binary(value) do
    if String.valid?(value), do: value, else: %{base64: Base.encode64(value)}
  end

  defp plain(values) when is_list(values), do: Enum.map(values, &plain/1)
  defp plain(value) when is_tuple(value), do: value |> Tuple.to_list() |> plain()
  defp plain(%_{} = struct), do: struct

  defp plain(map) when is_map(map),
    do: Map.new(map, fn {key, value} -> {key, plain(value)} end)

  defp plain(value), do: value
end

{:ok, _} = Application.ensure_all_started(:telemetry)
Application.load(:mydia)
ElixirUpgrade.run(Mydia.Repo)
