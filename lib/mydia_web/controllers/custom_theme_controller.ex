defmodule MydiaWeb.CustomThemeController do
  @moduledoc """
  Downloads an imported custom theme as daisyUI theme CSS.
  """

  use MydiaWeb, :controller

  alias Mydia.Accounts.CustomThemes

  def export(conn, %{"slug" => slug}) do
    case CustomThemes.get_by_slug(slug) do
      nil ->
        conn
        |> put_status(:not_found)
        |> put_view(html: MydiaWeb.ErrorHTML)
        |> render(:"404")

      theme ->
        send_download(conn, {:binary, CustomThemes.export(theme)},
          filename: theme.slug <> ".css",
          content_type: "text/css"
        )
    end
  end
end
