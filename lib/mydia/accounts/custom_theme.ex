defmodule Mydia.Accounts.CustomTheme do
  @moduledoc """
  An imported daisyUI theme, shared by every user of the instance.

  `variables` holds the validated CSS variables keyed by full name
  (`--color-base-100`). `base` is `--color-base-100` as `#rrggbb`, kept for
  browser chrome and previews.
  """
  use Ecto.Schema
  import Ecto.Changeset

  @primary_key {:id, :binary_id, autogenerate: true}

  @schemes ~w(light dark)

  @type t :: %__MODULE__{
          id: binary() | nil,
          slug: String.t() | nil,
          label: String.t() | nil,
          scheme: String.t() | nil,
          variables: map() | nil,
          base: String.t() | nil,
          inserted_at: DateTime.t() | nil,
          updated_at: DateTime.t() | nil
        }

  schema "custom_themes" do
    field :slug, :string
    field :label, :string
    field :scheme, :string
    field :variables, :map
    field :base, :string

    timestamps(type: :utc_datetime)
  end

  @doc "The theme id stored in user preferences."
  @spec theme_id(t()) :: String.t()
  def theme_id(%__MODULE__{slug: slug}), do: "custom-" <> slug

  def changeset(theme, attrs) do
    theme
    |> cast(attrs, [:slug, :label, :scheme, :variables, :base])
    |> validate_required([:slug, :label, :scheme, :variables, :base])
    |> validate_format(:slug, ~r/^[a-z0-9]+(-[a-z0-9]+)*$/)
    |> validate_length(:slug, min: 1, max: 40)
    |> validate_length(:label, min: 1, max: 60)
    # The label is written back out as `name: "<label>";` on export, so these
    # would break the block. `"` is not here: export swaps it for `'`.
    |> validate_format(:label, ~r/\A[^;{}\\\x00-\x1f\x7f]*\z/u,
      message: ~S(can't contain ; { } \ or control characters)
    )
    |> validate_inclusion(:scheme, @schemes)
    |> validate_format(:base, ~r/^#[0-9a-f]{6}$/)
    |> unique_constraint(:slug)
  end
end
