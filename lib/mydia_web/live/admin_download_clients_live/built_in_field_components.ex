defmodule MydiaWeb.AdminDownloadClientsLive.BuiltInFieldComponents do
  @moduledoc """
  The segmented choice of the built-in client's settings modal
  (`MydiaWeb.AdminDownloadClientsLive.BuiltInFormComponents`). The field rows
  are shared: `MydiaWeb.SettingsFieldComponents`.
  """
  use MydiaWeb, :html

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

  defp choice_label(options, value) do
    Enum.find_value(options, value, fn {v, label} -> if v == value, do: label end)
  end
end
