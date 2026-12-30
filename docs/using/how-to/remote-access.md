# Remote Access

Remote access allows the Mydia mobile app to connect to your Mydia instance from anywhere, even when your server is behind NAT or a firewall.

It does not make the web interface reachable in a browser. For that, see [Use Mydia over Tailscale](tailscale.md) or [HTTPS with your own domain](https-certificate.md).

## Get the Mobile App

The Mydia player is distributed through TestFlight. Install the [TestFlight app](https://apps.apple.com/app/testflight/id899247664) on your iPhone or iPad, then use the link below. Each new release reaches you automatically.

[Install on iOS](https://testflight.apple.com/join/KFSYxaQP){ .md-button .md-button--primary }

Want betas and release candidates early? See [Try beta builds](beta-builds.md#ios).

## Configuration

### Enable Remote Access

Remote access is on by default. Switch it off or back on under **Admin ›
System › Remote Access**; the p2p node stops or starts right away, with no
restart.

To pin it from the environment instead, set `ENABLE_REMOTE_ACCESS=true` or
`ENABLE_REMOTE_ACCESS=false` on the container. The variable wins over the toggle,
which then shows an **ENV** badge and cannot be changed.

`ENABLE_PLAYER=false` turns off the whole player, remote access included.

Optionally set `P2P_BIND_PORT` to a fixed UDP port and forward it, which lets peers
hole-punch a direct connection instead of falling back to a relay. See
[Environment Variables](../reference/environment-variables.md) for all three.

### Running with the built-in VPN

The built-in VPN runs in its own network namespace inside the container, so it
no longer forces Mydia into a separate network. Use `network_mode: host`
together with the VPN and remote access keeps its direct paths (your host's
public IPv6 addresses and port mapping on your router). The VPN needs
`cap_add: [NET_ADMIN, SYS_ADMIN]` and `/dev/net/tun`; see
[Download Clients](../reference/download-clients.md#set-it-up-with-environment-variables)
for a compose example.

### Custom Relay

If you run your own [iroh relay](https://www.iroh.computer/docs/concepts/relay),
enter its URL under **Admin › System › Remote Access › Custom relay**. It
replaces Mydia's relays, the p2p node reconnects right away, and paired devices
follow without being re-paired. Clear the field to go back to Mydia's relays.

`IROH_RELAY_URL` does the same from the environment and locks the field. Either
way, iroh's public relays stay in the list as additional candidates. iroh uses
the lowest-latency relay as its home relay, so a public relay can carry traffic
when it is closer than yours.

### Direct URLs

Direct URLs are addresses where a player could reach the server without the relay.
Current versions of the player do not use them: a paired player always connects
peer-to-peer. To connect to an address instead, choose **Direct Server** on the
player's sign-in screen. The page lists:

- Its local addresses, written as `sslip.io` names that resolve to the address:
  `http://192-168-1-100.sslip.io:4000` and
  `https://192-168-1-100.sslip.io:4443`
- Its public IPv4 address in the same form, unless `PUBLIC_IP_ENABLED=false`
- `EXTERNAL_URL` and `ADDITIONAL_DIRECT_URLS` (comma-separated), if set
- URLs you add under **Admin › System › Remote Access › Direct URLs**

## Pairing a Device

Pairing uses a **claim code**: a short, single-use code (shown as a QR code or as
six characters) that you generate on your instance and enter in the player. It
stands in for your instance's cryptographic node identity, which is far too long
to type, and it is valid for **five minutes** and one use only. After pairing,
the device holds a long-lived device token and the code is no longer involved.

To generate one, open **Devices** from your account menu in the sidebar and use
**Pair a player**.
Your paired devices are listed on the same page, where you can revoke them
individually or clear the inactive ones.

See [How Remote Access Works](../explanation/remote-access.md#claim-codes) for
why the window is so short.

## Troubleshooting

### App won't connect

1. **Check remote access is on** - the toggle under Admin > System > Remote
   Access. If that page is missing from the sidebar, the whole player is off: `ENABLE_PLAYER=false`
2. **Verify p2p server is running** - check logs for startup messages
3. **Generate a fresh claim code** - codes expire five minutes after you create
   them and cannot be reused, so a code left on screen while you fetched your
   phone is likely already expired

### Slow performance

1. **Check connection type** - a connection that stayed on the relay is slower
   than one that hole-punched through to a direct path
2. **Network issues** - try from different network to isolate
3. **Firewall rules** - ensure outbound UDP is allowed for QUIC

### Connection drops

The p2p stack handles reconnection automatically:

1. **Transient failures** - automatic retry with backoff
2. **Network change** - reconnection after network switch
3. **Long disconnects** - may require re-pairing

The retry and path-selection logic lives in the player, not the server. See
[API Reference](../reference/api.md#connection-manager) for where to find it.

## Next Steps

- [How Remote Access Works](../explanation/remote-access.md) - The peer-to-peer design, what infrastructure it depends on, and why claim codes expire so quickly
