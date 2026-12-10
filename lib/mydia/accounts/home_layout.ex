defmodule Mydia.Accounts.HomeLayout.Widget do
  @moduledoc """
  Represents a customizable widget definition on the home dashboard.
  """
  @enforce_keys [:key, :label, :description, :roles, :default?]
  # `span` is how much of a row the widget takes on wide screens. Two adjacent
  # `:half` widgets share a row (see `Mydia.Accounts.HomeLayout.rows/1`).
  defstruct [:key, :label, :description, :roles, :default?, span: :full]

  @type t :: %__MODULE__{
          key: atom(),
          label: String.t(),
          description: String.t(),
          roles: [String.t()] | :all,
          default?: boolean(),
          span: :full | :half
        }
end

defmodule Mydia.Accounts.HomeLayout do
  @moduledoc """
  Pure domain module defining dashboard home widgets, role-based availability,
  defaults, and layout resolution.
  """

  alias Mydia.Accounts.HomeLayout.Widget
  alias Mydia.Accounts.User

  @catalog [
    %Widget{
      key: :hero,
      label: "Trending hero",
      description: "Trending movies and TV shows with trailers",
      roles: :all,
      default?: true
    },
    %Widget{
      key: :library_stats,
      label: "Library stats",
      description: "Movies, TV shows, downloads, and storage counters",
      roles: :all,
      default?: true
    },
    %Widget{
      key: :system_health,
      label: "System health",
      description: "Health status for clients, indexers, media servers, duplicates, and trash",
      roles: ["admin"],
      default?: true,
      span: :half
    },
    %Widget{
      key: :quick_actions,
      label: "Quick actions",
      description: "Shortcuts to add, import, or request media",
      roles: :all,
      default?: true,
      span: :half
    },
    %Widget{
      key: :recently_added,
      label: "Recently added",
      description: "Recently added movies and TV shows",
      roles: :all,
      default?: true
    },
    %Widget{
      key: :shelves,
      label: "Picked for you",
      description: "Suggestions from your plugins, such as the Assistant",
      roles: :all,
      default?: true
    },
    %Widget{
      key: :recently_added_movies,
      label: "Recently added movies",
      description: "Recently added movies only",
      roles: :all,
      default?: false
    },
    %Widget{
      key: :recently_added_tv,
      label: "Recently added TV shows",
      description: "Recently added TV shows only",
      roles: :all,
      default?: false
    },
    %Widget{
      key: :trending_movies,
      label: "Trending movies",
      description: "Trending movies rail",
      roles: :all,
      default?: true
    },
    %Widget{
      key: :trending_tv,
      label: "Trending TV shows",
      description: "Trending TV shows rail",
      roles: :all,
      default?: true
    },
    %Widget{
      key: :regional,
      label: "In your country",
      description: "What's in cinemas and on your streaming services",
      roles: :all,
      default?: false
    },
    %Widget{
      key: :episodes,
      label: "Your activity",
      description: "Recently aired and coming soon episodes",
      roles: :all,
      default?: true
    }
  ]

  @key_map Map.new(@catalog, fn %Widget{key: k} = w -> {k, w} end)
  @string_key_map Map.new(@catalog, fn %Widget{key: k} = w -> {to_string(k), w} end)

  @doc "Returns the full widget catalog in display order."
  @spec catalog() :: [Widget.t()]
  def catalog, do: @catalog

  @doc "Returns all known widget keys as atoms."
  @spec valid_keys() :: [atom()]
  def valid_keys, do: Enum.map(@catalog, & &1.key)

  @doc "Returns all known widget keys as strings."
  @spec valid_key_strings() :: [String.t()]
  def valid_key_strings, do: Enum.map(@catalog, &to_string(&1.key))

  @doc "Finds a widget struct by atom or string key."
  @spec get_widget(atom() | String.t()) :: Widget.t() | nil
  def get_widget(key) when is_atom(key), do: Map.get(@key_map, key)
  def get_widget(key) when is_binary(key), do: Map.get(@string_key_map, key)
  def get_widget(_), do: nil

  @doc "Converts a string or atom to a valid widget key atom, or nil if unknown."
  @spec to_key(atom() | String.t()) :: atom() | nil
  def to_key(key) when is_atom(key) do
    if Map.has_key?(@key_map, key), do: key, else: nil
  end

  def to_key(key) when is_binary(key) do
    case Map.get(@string_key_map, key) do
      %Widget{key: k} -> k
      nil -> nil
    end
  end

  def to_key(_), do: nil

  @doc "Converts an atom or string key to its string form."
  @spec to_string_key(atom() | String.t()) :: String.t()
  def to_string_key(key) when is_atom(key), do: Atom.to_string(key)
  def to_string_key(key) when is_binary(key), do: key

  @doc "Returns catalog entries available to the given user or role."
  @spec available(User.t() | String.t() | nil) :: [Widget.t()]
  def available(%User{role: role}), do: available(role)
  def available(nil), do: available("guest")

  def available(role) when is_binary(role) do
    Enum.filter(@catalog, fn widget ->
      widget.roles == :all or role in widget.roles
    end)
  end

  @doc "Returns the default visible keys for the given user or role in order."
  @spec default_keys(User.t() | String.t() | nil) :: [atom()]
  def default_keys(user_or_role) do
    user_or_role
    |> available()
    |> Enum.filter(& &1.default?)
    |> Enum.map(& &1.key)
  end

  @doc """
  Resolves stored preference into an ordered list of visible widget key atoms.
  Nil or non-list returns default_keys/1.
  An empty list stays empty.
  List items are filtered to known, role-permitted, de-duplicated keys in stored order.
  """
  @spec resolve(User.t() | String.t() | nil, [String.t() | atom()] | term()) :: [atom()]
  def resolve(user_or_role, stored) do
    if is_nil(stored) or not is_list(stored) do
      default_keys(user_or_role)
    else
      allowed_keys = MapSet.new(Enum.map(available(user_or_role), & &1.key))

      stored
      |> Enum.reduce({[], MapSet.new()}, fn item, {acc, seen} ->
        key = to_key(item)

        if key && MapSet.member?(allowed_keys, key) && not MapSet.member?(seen, key) do
          {acc ++ [key], MapSet.put(seen, key)}
        else
          {acc, seen}
        end
      end)
      |> elem(0)
    end
  end

  @doc """
  Groups resolved, visible widget keys into rendered rows.

  Two adjacent `:half` widgets share one `{:half, [a, b]}` row, in stored
  order. A `:half` widget with no `:half` neighbour, and every `:full` widget,
  gets a `{:full, key}` row of its own. Takes the output of `resolve/2`, so role
  filtering has already happened: a guest never sees System Health, and its
  Quick Actions then stands alone.
  """
  @spec rows([atom()]) :: [{:full, atom()} | {:half, [atom()]}]
  def rows(keys), do: keys |> do_rows([]) |> Enum.reverse()

  @doc """
  `rows/1` flattened to one `{key, :full | :half}` per widget, in order: what a
  single CSS grid needs, where a `:full` cell spans both columns.
  """
  @spec cells([atom()]) :: [{atom(), :full | :half}]
  def cells(keys) do
    Enum.flat_map(rows(keys), fn
      {:full, key} -> [{key, :full}]
      {:half, pair} -> Enum.map(pair, &{&1, :half})
    end)
  end

  defp do_rows([a, b | rest], acc) do
    if half?(a) and half?(b),
      do: do_rows(rest, [{:half, [a, b]} | acc]),
      else: do_rows([b | rest], [{:full, a} | acc])
  end

  defp do_rows([a], acc), do: [{:full, a} | acc]
  defp do_rows([], acc), do: acc

  defp half?(key), do: match?(%Widget{span: :half}, get_widget(key))

  @doc "Returns available widget keys not currently in `visible_keys`, in catalog order."
  @spec hidden(User.t() | String.t() | nil, [atom() | String.t()]) :: [atom()]
  def hidden(user_or_role, visible_keys) do
    visible_set =
      visible_keys
      |> Enum.map(&to_key/1)
      |> Enum.reject(&is_nil/1)
      |> MapSet.new()

    user_or_role
    |> available()
    |> Enum.map(& &1.key)
    |> Enum.reject(&MapSet.member?(visible_set, &1))
  end

  @doc "Toggles a widget key in the visible list: removes if present, appends if absent."
  @spec toggle([atom()], atom() | String.t()) :: [atom()]
  def toggle(visible_keys, key) do
    case to_key(key) do
      nil ->
        visible_keys

      atom_key ->
        if atom_key in visible_keys do
          List.delete(visible_keys, atom_key)
        else
          visible_keys ++ [atom_key]
        end
    end
  end

  @doc "Moves a widget key up or down in the visible list. No-op at edges or if not visible."
  @spec move([atom()], atom() | String.t(), :up | :down) :: [atom()]
  def move(visible_keys, key, direction) when direction in [:up, :down] do
    case to_key(key) do
      nil ->
        visible_keys

      atom_key ->
        case Enum.find_index(visible_keys, &(&1 == atom_key)) do
          nil ->
            visible_keys

          0 when direction == :up ->
            visible_keys

          idx when direction == :up ->
            swap(visible_keys, idx, idx - 1)

          idx when direction == :down and idx >= length(visible_keys) - 1 ->
            visible_keys

          idx when direction == :down ->
            swap(visible_keys, idx, idx + 1)
        end
    end
  end

  @doc """
  Rearranges `visible_keys` to follow `requested`.

  Unknown keys, keys not in `visible_keys` and repeats are dropped, and any
  visible key the request leaves out keeps its relative place at the end, so
  the result is always a permutation of `visible_keys`: a stale or tampered
  request can reorder widgets but never hide or add one.
  """
  @spec reorder([atom()], term()) :: [atom()]
  def reorder(visible_keys, requested) when is_list(requested) do
    visible_set = MapSet.new(visible_keys)

    ordered =
      requested
      |> Enum.map(&to_key/1)
      |> Enum.filter(&MapSet.member?(visible_set, &1))
      |> Enum.uniq()

    ordered ++ (visible_keys -- ordered)
  end

  def reorder(visible_keys, _requested), do: visible_keys

  defp swap(list, i, j) do
    elem_i = Enum.at(list, i)
    elem_j = Enum.at(list, j)

    list
    |> List.replace_at(i, elem_j)
    |> List.replace_at(j, elem_i)
  end
end
