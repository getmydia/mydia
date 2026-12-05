defmodule Mydia.Accounts.CustomThemes.CacheListener do
  @moduledoc """
  Erases the custom theme cache when another node reports a change.

  Never touches the Repo, so it is safe to run under the test sandbox.
  """
  use GenServer

  alias Mydia.Accounts.CustomThemes

  def start_link(opts \\ []), do: GenServer.start_link(__MODULE__, opts, name: __MODULE__)

  @impl true
  def init(_opts) do
    Phoenix.PubSub.subscribe(Mydia.PubSub, CustomThemes.topic())
    {:ok, nil}
  end

  @impl true
  def handle_info({:custom_themes_changed}, state) do
    CustomThemes.erase_cache()
    {:noreply, state}
  end

  def handle_info(_other, state), do: {:noreply, state}
end
