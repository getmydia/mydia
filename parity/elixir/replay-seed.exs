# Elixir-side helper for scripts/replay.sh. Drives the Elixir mydia Repo
# directly, so everything it writes is in Elixir's own on-disk encodings.
#
#   cd ../mydia && MIX_ENV=prod mix run --no-start <abs>/parity/elixir/replay-seed.exs init
#       runs every migration on the configured (empty) database and seeds a
#       small library: one admin, two movies, one show with a season of
#       episodes. This is the "install" scripts/replay.sh copies.
#   cd ../mydia && MIX_ENV=prod mix run --no-start <abs>/parity/elixir/replay-seed.exs prepare
#       on a copy of an install: creates a replay API key for the first admin
#       (creating an admin if there is none) and prints, one per line,
#       API_KEY=..., MOVIE_ID=... and SHOW_ID=... (the first movie and show by
#       title). With REPLAY_MEDIA_FILE=<abs path of a video> it also makes a
#       library path of that file's directory and a media file row on that
#       file for the first movie and for the first episode of the first show
#       (season, then episode number), and prints EPISODE_ID=...,
#       MOVIE_FILE_ID=... and EPISODE_FILE_ID=....
#
# The database comes from the usual runtime.exs environment (DATABASE_PATH,
# or DATABASE_HOST/PORT/NAME/USER/PASSWORD with a DATABASE_TYPE=postgres
# build). `--no-start` keeps the :mydia supervision tree down; only the Repo
# is started.

import Ecto.Query

alias Mydia.Accounts.User
alias Mydia.Media.{Episode, MediaItem}
alias Mydia.Repo

[mode] = System.argv()

for app <- [:ecto_sql, :bcrypt_elixir, :argon2_elixir, :jason] do
  {:ok, _} = Application.ensure_all_started(app)
end

case Application.fetch_env!(:mydia, :database_adapter) do
  Ecto.Adapters.Postgres -> {:ok, _} = Application.ensure_all_started(:postgrex)
  _ -> {:ok, _} = Application.ensure_all_started(:exqlite)
end

{:ok, _} = Repo.start_link(pool_size: 2, log: false)

defmodule ReplaySeed do
  @password "replay-password-1234"

  def admin! do
    case Repo.one(from(u in User, where: u.role == "admin", order_by: u.inserted_at, limit: 1)) do
      nil ->
        {:ok, user} =
          Mydia.Accounts.create_user(%{
            username: "replay_admin",
            email: "replay_admin@example.com",
            password: @password,
            role: "admin"
          })

        user

      user ->
        user
    end
  end

  defp item!(attrs, metadata) do
    struct(MediaItem, attrs)
    |> Ecto.Changeset.cast(%{metadata: metadata}, [:metadata])
    |> Repo.insert!()
  end

  defp episode!(attrs, metadata) do
    struct(Episode, attrs)
    |> Ecto.Changeset.cast(%{metadata: metadata}, [:metadata])
    |> Repo.insert!()
  end

  def seed! do
    admin!()

    item!(
      %{type: "movie", title: "The Matrix", year: 1999, tmdb_id: 603, imdb_id: "tt0133093",
        monitored: true, category: "movie", content_rating_age: 17},
      %{
        overview: "A hacker learns the truth about his reality.",
        poster_path: "/f89U3ADr1oiB1s9GkdPOEpXUk5H.jpg",
        backdrop_path: "/fNG7i7RqMErkcqhohV2a6cV1Ehy.jpg",
        genres: ["Action", "Science Fiction"],
        runtime: 136,
        status: "Released",
        release_date: "1999-03-31",
        vote_average: 8.2
      }
    )

    item!(
      %{type: "movie", title: "Zulu Dawn", year: 1979, monitored: false},
      %{overview: "Isandlwana, 1879.", release_date: "1979-05-14"}
    )

    show =
      item!(
        %{type: "tv_show", title: "Breaking Bad", year: 2008, tmdb_id: 1396, tvdb_id: 81189,
          monitored: true, category: "tv_show", content_rating_age: 17},
        %{
          overview: "A chemistry teacher turns to crime.",
          poster_path: "/ggFHVNu6YYI5L9pCfOacjizRGt.jpg",
          backdrop_path: "http://example.com/backdrop.jpg",
          genres: ["Drama", "Crime"],
          status: "Ended"
        }
      )

    for {n, title, date} <- [
          {2, "Cat's in the Bag...", ~D[2008-01-27]},
          {1, "Pilot", ~D[2008-01-20]},
          {3, "...And the Bag's in the River", nil}
        ] do
      episode!(
        %{media_item_id: show.id, season_number: 1, episode_number: n, title: title,
          air_date: date, monitored: true},
        if(n == 3, do: %{}, else: %{overview: "Episode #{n}.", still_path: "/still#{n}.jpg"})
      )
    end

    :ok
  end

  def first_id(type) do
    Repo.one(
      from(m in MediaItem, where: m.type == ^type, order_by: [m.title, m.id], select: m.id, limit: 1)
    ) || raise "no #{type} in the database"
  end

  def first_episode_id(show_id) do
    Repo.one(
      from(e in Episode,
        where: e.media_item_id == ^show_id,
        order_by: [e.season_number, e.episode_number, e.id],
        select: e.id,
        limit: 1
      )
    ) || raise "no episode for show #{show_id}"
  end

  # One library path over the video's directory and two file rows on it.
  def media_files!(video, movie_id, episode_id) do
    dir = Path.dirname(video)
    rel = Path.basename(video)

    lib =
      Repo.insert!(%Mydia.Settings.LibraryPath{path: dir, name: "Replay", type: :mixed})

    file = fn rel, attrs ->
      Repo.insert!(
        struct(
          Mydia.Library.MediaFile,
          Map.merge(
            %{
              library_path_id: lib.id,
              relative_path: rel,
              size: File.stat!(Path.join(dir, rel)).size,
              resolution: "240p",
              codec: "h264",
              audio_codec: "aac",
              bitrate: 400_000
            },
            attrs
          )
        )
      )
    end

    # A 2 s clip of a 136 min movie is a "bonus extra" to Elixir's duration
    # classifier, which runs on a timer and would trash it mid-replay. An
    # operator decision outranks it (extra_source :operator, kind nil: a version).
    movie_file = file.(rel, %{media_item_id: movie_id, extra_source: :operator})
    episode_file = file.("episode-" <> rel, %{episode_id: episode_id})
    # Episode.media_files reads through media_file_episodes, as the importer writes it.
    Repo.insert!(%Mydia.Library.MediaFileEpisode{
      media_file_id: episode_file.id,
      episode_id: episode_id
    })

    # What Elixir's FileAnalysis worker would do in the background: ffprobe the
    # clip now, so both servers start from the same analyzed rows.
    for f <- [movie_file, episode_file] do
      {:ok, _} = Mydia.Library.Analysis.refresh_file_metadata_by_id(f.id)
    end

    {movie_file.id, episode_file.id}
  end
end

case mode do
  "init" ->
    Ecto.Migrator.run(Repo, :up, all: true, log: false)
    ReplaySeed.seed!()
    IO.puts("seeded")

  "prepare" ->
    admin = ReplaySeed.admin!()
    {:ok, _key, plain} = Mydia.Accounts.create_api_key(admin.id, %{name: "parity replay"})
    IO.puts("API_KEY=#{plain}")
    movie_id = ReplaySeed.first_id("movie")
    show_id = ReplaySeed.first_id("tv_show")
    episode_id = ReplaySeed.first_episode_id(show_id)
    IO.puts("MOVIE_ID=#{movie_id}")
    IO.puts("SHOW_ID=#{show_id}")
    IO.puts("EPISODE_ID=#{episode_id}")

    if video = System.get_env("REPLAY_MEDIA_FILE") do
      {movie_file, episode_file} = ReplaySeed.media_files!(video, movie_id, episode_id)
      IO.puts("MOVIE_FILE_ID=#{movie_file}")
      IO.puts("EPISODE_FILE_ID=#{episode_file}")
    end
end
