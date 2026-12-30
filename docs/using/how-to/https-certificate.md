# HTTPS With Your Own Domain

Mydia can get a free, trusted certificate from [Let's Encrypt](https://letsencrypt.org) and renew it by itself, so a server with its own domain needs no reverse proxy.

## Is this for you?

You need:

- A domain name that points at your server's public IP address. A dynamic DNS name works too.
- Port 443 reachable from the internet, and free on your router.

Use a [reverse proxy](reverse-proxy.md) instead if you already run one, if you host other services on port 443, or if your domain goes through Cloudflare's proxy. If your provider blocks port 443 or puts you behind carrier-grade NAT, Let's Encrypt cannot reach your server this way. To reach Mydia only from your own devices, use [Tailscale](tailscale.md), which needs no domain or open port.

The mobile player does not need any of this: a [paired device](remote-access.md) already connects securely.

## Set it up

1. Create a DNS record for the domain, such as `mydia.example.com`, with your public IP address. If you also add an IPv6 (`AAAA`) record, it has to reach the server too.

2. Forward public port **443** on your router to Mydia's HTTPS port, **4443** unless you changed `HTTPS_PORT`. With Docker, publish the port as well:

    ```yaml
    services:
      mydia:
        ports:
          - 4000:4000
          - 4443:4443
    ```

    On a server without a router in front, publish `443:4443`.

3. Tell Mydia the domain and restart it:

    ```yaml
        environment:
          ACME_DOMAIN: mydia.example.com
          URL_HOST: mydia.example.com
    ```

Setting `ACME_DOMAIN` means you accept the certificate authority's terms of service: [Let's Encrypt's](https://letsencrypt.org/repository/), unless you chose another one.

Open `https://mydia.example.com`. The certificate usually arrives within a minute, and the log says `HTTPS certificate issued`.

If nobody opens Mydia over plain http, also set `URL_SCHEME=https`. It marks the sign-in cookies as secure, so browsers send them only over https. Signing in at `http://192.168.1.10:4000` then stops working.

!!! warning "Your server is now on the internet"
    Anyone can open the sign-in page. Use strong passwords, and turn on two-factor authentication or passkeys under **Profile**. Do not forward port 4000, which is not encrypted.

## What Mydia does

- It renews the certificate when Let's Encrypt suggests it, without a restart.
- It keeps the certificate and its key in the `acme` folder of its data folder (`/config/acme` in Docker). Keep that folder: Let's Encrypt issues only five certificates per week for the same domain.
- It serves its self-signed certificate on every other name and address, so local HTTPS addresses work as before.
- It starts even when it cannot get a certificate, and tries again after 15 minutes, then less and less often.

## Troubleshooting

When Mydia cannot get a certificate, admins see an alert on the home page after about ten minutes, and the reason is in the log.

| The reason says | What to check |
|---|---|
| Timeout during connect, or connection refused | Port 443 does not reach Mydia. Check the port forward, the firewall and the published Docker port |
| A certificate or protocol error (`tls-alpn-01`) | Something else answers on port 443, such as a reverse proxy, Cloudflare or your router's own page |
| No valid A or AAAA records, or `NXDOMAIN` | The DNS record is missing or has not spread yet |
| Too many failed authorizations, or too many certificates | You reached a Let's Encrypt limit. Mydia tries again later |

Restart Mydia after you fix the cause to try again at once.

To experiment without using up the limits, set `ACME_DIRECTORY_URL=https://acme-staging-v02.api.letsencrypt.org/directory`. Browsers do not trust the certificates of this test service. Remove the variable to get a real one.
