# Use Mydia Over Tailscale

[Tailscale](https://tailscale.com) puts your devices on a private network, so you can open Mydia away from home without exposing it to the internet. Mydia needs no settings for this, or can [connect itself](#connect-mydia-itself-experimental).

## Which one do you need?

Tailscale and Mydia's [remote access](remote-access.md) both work away from home, but for different things:

| You want to | Use | Tailscale on the phone? |
|---|---|---|
| Open the web interface in a browser, to add movies, manage downloads or change settings | Tailscale | Yes |
| Watch in the Mydia Player app | Remote access: pair the app once | No |
| Watch in the app without peer-to-peer or relays | Tailscale, with the app's [**Direct Server** sign-in](#use-the-player-over-tailscale) | Yes |

**Admin › System › Remote Access** is only for the player app. Nothing on that page changes how a browser reaches Mydia.

## Open the web interface

1. Install Tailscale on the server that runs Mydia and on your phone or computer, and sign in to the same tailnet on both.
2. Find the server's name or address in the Tailscale app, or run `tailscale ip -4` on the server.
3. With Tailscale connected, open that address in a browser with Mydia's port:

    ```text
    http://server-name.tail1234.ts.net:4000
    ```

    The IP address works too, such as `http://100.101.102.103:4000`.

Type `http://` yourself. Port 4000 does not speak https, and Tailscale already encrypts the traffic between your devices.

With Docker, install Tailscale on the host and publish the port as usual (`4000:4000`). A port published as `127.0.0.1:4000:4000` is not reachable over Tailscale, unless you use Tailscale Serve as below.

!!! note "Mydia 0.21 and earlier"
    These versions refuse live connections from addresses they do not know, so pages open but keep reconnecting, and buttons do nothing. Set `PHX_CHECK_ORIGIN` to every address you use, separated by commas, and restart Mydia:

    ```yaml
        environment:
          PHX_CHECK_ORIGIN: http://server-name.tail1234.ts.net:4000,http://192.168.1.10:4000
    ```

    Later versions accept any address and ignore this variable.

## Add HTTPS

You only need this for features that browsers limit to https, such as passkeys, or to drop the port from the address. Tailscale can provide the certificate:

1. In the Tailscale admin console, open **DNS** and enable MagicDNS and **HTTPS Certificates**. Your server's name then appears in a [public certificate log](https://tailscale.com/docs/how-to/set-up-https-certificates), though the server itself stays private.
2. On the server, run:

    ```bash
    tailscale serve --bg 4000
    ```

3. Open `https://server-name.tail1234.ts.net`, without a port.

`http://…:4000` keeps working next to it. Leave `URL_SCHEME` at `http` if you use both, because `https` stops sign-in over plain http.

Do not use `tailscale funnel` for this: it puts Mydia on the public internet.

If you sign in with SSO, set `OIDC_REDIRECT_URI` to the address you use. See [SSO / OIDC](sso-oidc.md#redirect-uri).

## Connect Mydia itself (experimental)

Instead of installing Tailscale on the server, you can let Mydia join your tailnet as a device of its own. It then has its own name, needs no published port, and gets its HTTPS certificate by itself.

1. In Mydia, open **Admin › System › Settings** and turn on **Connect Tailscale**.
2. Select **Approve this server in Tailscale** and sign in to your tailnet.
3. For HTTPS, open **DNS** in the Tailscale admin console and enable MagicDNS and **HTTPS Certificates**. Mydia asks [Let's Encrypt](https://letsencrypt.org/repository/) for the certificate, usually within a minute.
4. Open the address that the setting shows, such as `https://mydia.tail1234.ts.net`, from a device with Tailscale.

Good to know:

- Mydia asks for the name `mydia`. If your tailnet already has a device with that name, Tailscale adds a number, such as `mydia-1`. The setting always shows the address your server got, and the certificate is for that name.
- It is only for the web interface. Paired players keep their own connection.
- A single download or video in the browser is slower than with Tailscale on the server, above all over long distances.
- Mydia's proxy and VPN settings do not apply to this connection.
- Mydia keeps its place in your tailnet in the `tailscale` folder of its data folder (`/config/tailscale` in Docker). To disconnect it for good, turn the setting off and remove the device in the Tailscale admin console.
- In access rules, allow ports 80 and 443 of the device.
- If you sign in with SSO, add `https://mydia.tail1234.ts.net/auth/oidc/callback`, with your own address, to the redirect URIs your identity provider allows. Keep `OIDC_REDIRECT_URI` as it is: Mydia uses the Tailscale one by itself when you sign in at the `https://` address. SSO does not return to the `http://` address or the IP address, so turn on HTTPS Certificates first.

For Headscale, set `MYDIA_TAILSCALE_CONTROL_URL` to your server's address. Headscale has to give devices both an IPv4 and an IPv6 address, so set both `prefixes.v4` and `prefixes.v6` in its configuration.

## Use the player over Tailscale

A player paired with a code or QR code connects peer-to-peer and does not need Tailscale. It finds the server by its identity, not by an address.

To connect over Tailscale instead, choose **Direct Server** on the player's sign-in screen. Enter the same address as in the browser, such as `http://server-name.tail1234.ts.net:4000`, with your Mydia username and password. The player then talks only to that address, so Tailscale has to be connected whenever you watch away from home. This works with remote access turned off.

If the player is already paired with this server, remove the server from the player first. Otherwise it keeps connecting peer-to-peer.

You can also watch in the browser, at the same address as the web interface.

## Troubleshooting

| What happens | What to check |
|---|---|
| The page does not open | Tailscale is connected on both devices, and the address has `http://` and `:4000`. If other services on the same server open, check that Mydia's port is published and that your tailnet's access rules allow port 4000 |
| The address from **Connect Tailscale** does not open | Use it without a port, as the setting shows it. The setting shows the server as connected, and your tailnet's access rules allow ports 80 and 443 of the device. The checks for port 4000 do not apply here |
| The IP address works but the name does not | MagicDNS is on in the Tailscale admin console, and the device accepts Tailscale's DNS settings |
| `https://…:4000` fails | Use `http://` with port 4000, or set up [HTTPS](#add-https) and leave the port out |
| Pages open, but keep reconnecting or ignore clicks | On 0.21 and earlier, set `PHX_CHECK_ORIGIN` as above |
| Signing in returns to the sign-in page | `URL_SCHEME` is `https` but you opened Mydia over `http://` |
| The browser works but the player app does not | A paired player does not use your Tailscale address. See [remote access troubleshooting](remote-access.md#troubleshooting) |
