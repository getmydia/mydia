defmodule Fixture.Router do
  use Fixture, :router

  # live "/commented-out", Nope, :index
  pipeline :api do
    plug :accepts, ["json"]
  end

  scope "/api/v1", Fixture.Api do
    pipe_through :api

    get "/indexers", IndexerController, :index

    scope "/admin" do
      live_session :admin,
        on_mount: [
          {Fixture.Auth, :admin}
        ] do
        live "/users", UsersLive.Index, :index
      end
    end
  end

  scope "/", Fixture do
    live "/", DashboardLive.Index, :index
    get "/media/:id/poster/*path",
        PosterController,
        :show
  end
end
