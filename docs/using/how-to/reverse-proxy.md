# Putting Mydia Behind a Reverse Proxy

This guide covers configuring Nginx, Traefik, or Caddy in front of Mydia, including the HTTPS and live-update settings a reverse proxy needs.

If Mydia is the only service on your domain, it can [get its own HTTPS certificate](https-certificate.md) and needs no proxy.

## Reverse Proxy Configuration

### Nginx

```nginx
server {
    listen 80;
    server_name mydia.example.com;

    location / {
        proxy_pass http://localhost:4000;
        proxy_http_version 1.1;
        proxy_set_header Host $http_host;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
    }
}
```

### Traefik

```yaml
labels:
  - "traefik.enable=true"
  - "traefik.http.routers.mydia.rule=Host(`mydia.example.com`)"
  - "traefik.http.routers.mydia.entrypoints=websecure"
  - "traefik.http.routers.mydia.tls.certresolver=letsencrypt"
  - "traefik.http.services.mydia.loadbalancer.server.port=4000"
```

### Caddy

```caddy
mydia.example.com {
    reverse_proxy localhost:4000
}
```

## HTTPS Configuration

Set your public hostname. SSL termination is handled by your reverse proxy.

```bash
URL_HOST=mydia.example.com
```

Links that Mydia hands out, such as the calendar feed and stream links, use the
address you opened Mydia at. For that your proxy has to pass on the `Host` header,
with the port when it is not the standard one,
and set `X-Forwarded-Proto`, as Traefik and Caddy do on their own and the Nginx
configuration above does.

If everyone reaches Mydia over https, also set `URL_SCHEME=https`. It marks the
sign-in cookies as secure, so browsers send them only over https. Leave it out if
you also open Mydia over plain http, for example by its IP address: signing in
there would stop working.

!!! warning "OIDC login expects https"
    The OIDC redirect URI is always `https://{URL_HOST}/auth/oidc/callback`, whatever
    `URL_SCHEME` says. If you serve Mydia over plain http, set `OIDC_REDIRECT_URI`: see
    [SSO / OIDC](sso-oidc.md#redirect-uri).

## Live Updates

The web UI receives download progress, scan results and other live updates as
Server-Sent Events, one long-lived response from `/api/v1/events`. Traefik and
Caddy pass it on as it is, and Mydia asks Nginx not to buffer it
(`X-Accel-Buffering: no`), so the configurations above need nothing more.

If the UI only updates after a page reload, check that your proxy does not
override this: in Nginx, remove `proxy_ignore_headers X-Accel-Buffering` or set
`proxy_buffering off`.

## Origin Checking

There is nothing to configure: Mydia works on any hostname or IP address that
reaches it. `PHX_CHECK_ORIGIN`, which 0.21 and earlier needed for that, no longer
has any effect.

## Troubleshooting

### Connection Issues

1. Verify port mapping
2. Check firewall rules
3. Test with `curl http://localhost:4000`

## A Note on Load Balancing

Put a reverse proxy in front of *one* Mydia instance. Running several instances
behind a load balancer is not supported: background work would be duplicated,
in-memory rate limiting would be split across processes, and real-time updates
would not reach pages served by a different instance. See
[How Mydia Runs](../explanation/how-mydia-runs.md#one-instance-on-purpose).

## Next Steps

- [Backing Up and Restoring Mydia](backup-restore.md) - Mydia's actual availability story
- [How Mydia Runs](../explanation/how-mydia-runs.md) - The single-instance design and how to size it
