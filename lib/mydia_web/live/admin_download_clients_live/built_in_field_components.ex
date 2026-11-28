defmodule MydiaWeb.AdminDownloadClientsLive.BuiltInFieldComponents do
  @moduledoc """
  Field rows for the built-in client's settings modal
  (`MydiaWeb.AdminDownloadClientsLive.BuiltInFormComponents`) and the VPN's
  (`MydiaWeb.AdminSettingsLive.VpnComponents`), told apart by `ns`
  (`"built-in"` or `"vpn"`), which prefixes every DOM id. Each row shows where
  its value comes from. An environment-sourced field is disabled, so the
  browser leaves it out of the submit and the settings module treats it as
  unchanged.
  """
  use MydiaWeb, :html

  alias Mydia.Downloads.BuiltIn.Settings
  alias Mydia.Vpn.Settings, as: VpnSettings

  attr :field, :atom, required: true
  attr :label, :string, required: true
  attr :sources, :map, required: true
  attr :for, :string, default: nil
  attr :ns, :string, default: "built-in", values: ["built-in", "vpn"]
  slot :inner_block, required: true
  slot :hint

  def field_row(assigns) do
    assigns =
      assigns
      |> assign(:source, source(assigns.sources, assigns.field))
      |> assign(:env_var, env_var(assigns.ns, assigns.field))

    ~H"""
    <fieldset class="fieldset">
      <legend class="fieldset-legend flex-wrap gap-2">
        <label for={@for}>{@label}</label>
        <span
          id={"#{@ns}-source-#{@field}"}
          title={
            if(@source == :env,
              do:
                gettext("Set by %{variable}; change it in the container environment.",
                  variable: @env_var
                )
            )
          }
        >
          <.config_source_badge source={@source} size="xs" />
        </span>
        <span :if={@source == :env} class="text-xs font-normal opacity-60 font-mono break-all">
          {@env_var}
        </span>
      </legend>
      {render_slot(@inner_block)}
      <p :if={@hint != []} id={"#{@ns}-hint-#{@field}"} class="label whitespace-normal">
        {render_slot(@hint)}
      </p>
    </fieldset>
    """
  end

  attr :form, Phoenix.HTML.Form, required: true
  attr :field, :atom, required: true
  attr :label, :string, required: true
  attr :sources, :map, required: true
  attr :type, :string, default: "text"
  attr :ns, :string, default: "built-in", values: ["built-in", "vpn"]
  attr :rest, :global, include: ~w(placeholder autocomplete min)
  slot :hint, doc: "help text under the field"

  def text_field(assigns) do
    assigns = assign(assigns, :id, field_id(assigns.ns, assigns.field))

    ~H"""
    <.field_row field={@field} label={@label} sources={@sources} for={@id} ns={@ns}>
      <.input
        field={@form[@field]}
        id={@id}
        type={@type}
        container_class=""
        disabled={locked?(@sources, @field)}
        {@rest}
      />
      <:hint :if={@hint != []}>{render_slot(@hint)}</:hint>
    </.field_row>
    """
  end

  @doc """
  A segmented choice backed by a hidden input, so the value travels with the
  form on submit. A locked field renders its value as text and sends nothing.
  """
  attr :form, Phoenix.HTML.Form, required: true
  attr :field, :atom, required: true
  attr :label, :string, required: true
  attr :locked?, :boolean, required: true
  attr :options, :list, required: true

  def choice(assigns) do
    assigns = assign(assigns, :value, to_string(assigns.form[assigns.field].value))

    ~H"""
    <%= if @locked? do %>
      <p class="text-sm">{choice_label(@options, @value)}</p>
    <% else %>
      <.segmented_control
        id={"built-in-#{@field}"}
        value={@value}
        event="validate_built_in"
        param={Atom.to_string(@field)}
        label={@label}
      >
        <:option
          :for={{value, label} <- @options}
          id={"built-in-#{@field}-#{value}"}
          value={value}
          label={label}
        />
      </.segmented_control>
      <input type="hidden" name={@form[@field].name} value={@value} />
    <% end %>
    """
  end

  @doc "Whether the field's value comes from the environment, which makes it read-only."
  def locked?(sources, field), do: source(sources, field) == :env

  @doc "The DOM id of a field's input."
  def field_id(ns \\ "built-in", field), do: "#{ns}-field-#{field}"

  defp source(sources, field), do: Map.get(sources, field, :default)

  defp env_var("vpn", field), do: VpnSettings.env_var(field)
  defp env_var(_ns, field), do: Settings.env_var(field)

  defp choice_label(options, value) do
    Enum.find_value(options, value, fn {v, label} -> if v == value, do: label end)
  end
end
