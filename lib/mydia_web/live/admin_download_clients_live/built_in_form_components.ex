defmodule MydiaWeb.AdminDownloadClientsLive.BuiltInFormComponents do
  @moduledoc """
  The built-in torrent client's settings modal. The VPN has its own row and
  form on Admin, Settings (`MydiaWeb.AdminSettingsLive.VpnFormComponents`); here
  only the choice of whether torrent traffic uses it.

  The field rows, with their source badges and secret handling, are in
  `MydiaWeb.AdminDownloadClientsLive.BuiltInFieldComponents`.
  """
  use MydiaWeb, :html

  import MydiaWeb.AdminDownloadClientsLive.BuiltInFieldComponents
  import MydiaWeb.SettingsFieldComponents
  import MydiaWeb.AdminDownloadClientsLive.BuiltInSeedingComponents

  @form_id "built-in-settings-form"

  attr :form, Phoenix.HTML.Form, required: true
  attr :sources, :map, required: true, doc: "Settings.sources/1; a missing field reads :default"
  attr :confirm, :any, required: true, doc: "nil, {:disable, count} or :through_vpn_off"
  attr :vpn?, :boolean, required: true, doc: "the built-in VPN is configured"

  def built_in_settings_modal(assigns) do
    ~H"""
    <.admin_modal
      id="built-in-settings-modal"
      icon="hero-arrow-down-tray"
      title={gettext("Built-in torrent client")}
      subtitle={gettext("Torrent engine settings")}
      on_close="close_built_in_settings"
    >
      <.form
        for={@form}
        id={form_id()}
        phx-change="validate_built_in"
        phx-submit="save_built_in"
        class="space-y-5"
      >
        <div :for={msg <- base_errors(@form)} role="alert" class="alert alert-error alert-soft">
          <.icon name="hero-exclamation-circle" class="size-5 shrink-0" />
          <span class="text-sm">{msg}</span>
        </div>

        <.torrent_section form={@form} sources={@sources} vpn?={@vpn?} />

        <.confirmation confirm={@confirm} />

        <.admin_modal_actions>
          <button
            id="built-in-settings-cancel"
            type="button"
            class="btn"
            phx-click="close_built_in_settings"
          >
            {gettext("Cancel")}
          </button>
          <button
            id="built-in-settings-save"
            type="submit"
            class={["btn", if(@confirm, do: "btn-warning", else: "btn-primary")]}
            phx-disable-with={gettext("Saving...")}
          >
            {save_label(@confirm)}
          </button>
        </.admin_modal_actions>
      </.form>
    </.admin_modal>
    """
  end

  ## Sections

  attr :form, Phoenix.HTML.Form, required: true
  attr :sources, :map, required: true
  attr :vpn?, :boolean, required: true

  defp torrent_section(assigns) do
    ~H"""
    <section id="built-in-section-torrent" class="space-y-4">
      <.field_row field={:enabled} label={gettext("Run the built-in client")} sources={@sources}>
        <.choice
          form={@form}
          field={:enabled}
          locked?={locked?(@sources, :enabled)}
          label={gettext("Run the built-in client")}
          options={[
            {"automatic", gettext("Automatic")},
            {"true", gettext("On")},
            {"false", gettext("Off")}
          ]}
        />
        <:hint>
          {gettext("Automatic runs it when no other torrent client is configured.")}
        </:hint>
      </.field_row>

      <.text_field
        form={@form}
        field={:download_path}
        sources={@sources}
        label={gettext("Download path")}
      >
        <:hint>
          {gettext(
            "A new path applies to new grabs. Torrents already in the session finish in their original folder."
          )}
        </:hint>
      </.text_field>
      <.text_field
        form={@form}
        field={:min_free_space_gb}
        sources={@sources}
        type="number"
        label={gettext("Keep free (GB)")}
      >
        <:hint>
          {gettext(
            "Grabs that would leave less than this free are refused, and downloads pause below it. 0 turns this off."
          )}
        </:hint>
      </.text_field>
      <.text_field
        form={@form}
        field={:priority}
        sources={@sources}
        type="number"
        min="1"
        label={gettext("Priority")}
      >
        <:hint>
          {gettext(
            "When several download clients are enabled, grabs go to the one with the lowest number, and the built-in client wins a tie. External clients default to 1, so set this to 1 to make the built-in client the default."
          )}
        </:hint>
      </.text_field>
      <.text_field
        form={@form}
        field={:listen_port}
        sources={@sources}
        type="number"
        label={gettext("Listen port")}
      />

      <.field_row
        :if={@vpn?}
        field={:through_vpn}
        label={gettext("Route torrent traffic through the VPN")}
        sources={@sources}
      >
        <.input
          field={@form[:through_vpn]}
          id="built-in-through-vpn"
          type="checkbox"
          container_class=""
          class="toggle toggle-primary"
          label={gettext("Send torrent traffic through the built-in VPN")}
          disabled={locked?(@sources, :through_vpn)}
        />
        <:hint>
          {gettext("The VPN is set up on Admin, Settings.")}
          <.link id="built-in-vpn-link" navigate={~p"/admin/settings#vpn-settings-row"} class="link">
            {gettext("Open the VPN settings")}
          </.link>
        </:hint>
      </.field_row>
      <div class="grid gap-4 sm:grid-cols-2">
        <.text_field
          form={@form}
          field={:download_limit_kib}
          sources={@sources}
          type="number"
          min="16"
          placeholder={gettext("Unlimited")}
          label={gettext("Download limit (KiB/s)")}
        />
        <.text_field
          form={@form}
          field={:upload_limit_kib}
          sources={@sources}
          type="number"
          min="16"
          placeholder={gettext("Unlimited")}
          label={gettext("Upload limit (KiB/s)")}
        />
      </div>

      <.seeding_fields form={@form} sources={@sources} />

      <%!-- The server never renders `open`, so without the ignore every
           keypress's re-render folded the section shut (issue #1436). --%>
      <details
        id="built-in-advanced"
        class="collapse collapse-arrow bg-base-200 border border-base-300"
        phx-mounted={JS.ignore_attributes(["open"])}
      >
        <summary class="collapse-title text-sm font-medium">{gettext("Advanced")}</summary>
        <div class="collapse-content space-y-4">
          <.text_field
            form={@form}
            field={:state_path}
            sources={@sources}
            label={gettext("State path")}
          >
            <:hint>
              {gettext(
                "Changing this starts a new, empty torrent session. Torrents in the old session stop being tracked by the engine."
              )}
            </:hint>
          </.text_field>
          <.text_field
            form={@form}
            field={:api_port}
            sources={@sources}
            type="number"
            label={gettext("API port")}
          />
        </div>
      </details>
    </section>
    """
  end

  attr :confirm, :any, required: true

  defp confirmation(%{confirm: {:disable, count}} = assigns) do
    assigns = assign(assigns, :count, count)

    ~H"""
    <div id="built-in-confirm-disable" role="alert" class="alert alert-warning items-start">
      <.icon name="hero-exclamation-triangle" class="size-5 shrink-0" />
      <p class="text-sm">
        {ngettext(
          "Turning the built-in client off stops %{count} download that is still in progress. Save again to turn it off.",
          "Turning the built-in client off stops %{count} downloads that are still in progress. Save again to turn it off.",
          @count
        )}
      </p>
    </div>
    """
  end

  defp confirmation(%{confirm: :through_vpn_off} = assigns) do
    ~H"""
    <div id="built-in-confirm-through-vpn-off" role="alert" class="alert alert-warning items-start">
      <.icon name="hero-exclamation-triangle" class="size-5 shrink-0" />
      <p class="text-sm">
        {gettext(
          "Torrents will connect without the VPN, from this server's own address, and the VPN and the torrent client restart. Save again to stop routing torrents through the VPN."
        )}
      </p>
    </div>
    """
  end

  defp confirmation(assigns), do: ~H""

  ## Helpers

  defp form_id, do: @form_id

  defp base_errors(form) do
    for {:base, error} <- form.errors, do: translate_error(error)
  end

  defp save_label({:disable, _}), do: gettext("Turn off and save")
  defp save_label(:through_vpn_off), do: gettext("Stop routing through the VPN and save")
  defp save_label(_), do: gettext("Save")
end
