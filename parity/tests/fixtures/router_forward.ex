defmodule Fixture.Router do
  scope "/api/graphql" do
    pipe_through [:api, :graphql]

    forward "/", Absinthe.Plug,
      schema: Fixture.Schema,
      json_codec: Jason
  end

  if Application.compile_env(:fixture, :dev_routes) do
    scope "/api" do
      forward "/graphiql", Absinthe.Plug.GraphiQL, schema: Fixture.Schema
    end
  end

  scope "/", Fixture do
    get "/player/*path", PlayerController, :index
    post("/hls/start", HlsController, :start)
  end
end
