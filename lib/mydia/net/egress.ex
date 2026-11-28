defmodule Mydia.Net.Egress do
  @moduledoc """
  Tags an outbound Req request with the category of traffic it carries, which
  `Mydia.Net.ProxyAdapter` reads to decide whether the configured proxy applies.

    * `:indexers` - indexer and tracker searches, downloads of release files
    * `:metadata` - the metadata relay and other metadata sources
    * `:other` - everything else; also what an untagged request counts as
    * `:direct` - never proxied, whatever the proxy settings

  The category lives in the request's private map under `:mydia_egress`. Req
  rebuilds redirects and retries from the same request, so every hop keeps it.
  """

  @type category :: :indexers | :metadata | :other | :direct

  @categories [:indexers, :metadata, :other, :direct]
  @key :mydia_egress

  @doc "Tags `request` with `category`."
  @spec tag(Req.Request.t(), category()) :: Req.Request.t()
  def tag(%Req.Request{} = request, category) when category in @categories,
    do: Req.Request.put_private(request, @key, category)

  @doc """
  `Req.new/1` plus `tag/2`, for callers that build a request in one go. It sets
  no `:adapter`, so the global default (`Mydia.Net.ProxyAdapter`) still applies.
  """
  @spec new(category(), keyword()) :: Req.Request.t()
  def new(category, opts \\ []) when category in @categories,
    do: opts |> Req.new() |> tag(category)

  @doc "The category `request` was tagged with, `:other` when untagged."
  @spec category(Req.Request.t()) :: category()
  def category(%Req.Request{} = request), do: Req.Request.get_private(request, @key, :other)

  @doc """
  One-shot request helpers: build the request with `new/2` (so it is tagged) and
  send it. `get(:indexers, url, opts)` replaces `Req.get(url, opts)`.
  """
  @spec request(category(), atom(), String.t() | URI.t(), keyword()) ::
          {:ok, Req.Response.t()} | {:error, Exception.t()}
  def request(category, method, url, opts \\ []) when is_atom(method) do
    category |> new(Keyword.merge(opts, method: method, url: url)) |> Req.request()
  end

  for method <- [:get, :post, :put, :delete, :head] do
    @doc "`Req.#{method}(url, opts)` on a request tagged with `category`."
    @spec unquote(method)(category(), String.t() | URI.t(), keyword()) ::
            {:ok, Req.Response.t()} | {:error, Exception.t()}
    def unquote(method)(category, url, opts \\ []),
      do: request(category, unquote(method), url, opts)
  end
end
