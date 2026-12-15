# Pilsner tunnels

The host can offer Cloudflare Quick Tunnel and Tailscale Funnel profiles for
local HTTP services. Profiles are disabled by default. An operator enables
them in `data/tunnel-profiles.json` inside the host's Pilsner home:

```json
{
  "version": 1,
  "enabled": true,
  "profiles": [
    {
      "id": "preview",
      "provider": "cloudflared",
      "binary": "/usr/bin/cloudflared",
      "workspaceIds": ["w_example"],
      "localHost": "127.0.0.1",
      "localPort": 3000
    }
  ]
}
```

Use `tailscale-funnel` with an absolute path to the Tailscale executable to
select Funnel. The node must already be running Tailscale and have MagicDNS
and Funnel enabled. Pilsner chooses one of the supported HTTPS ports (443,
8443, or 10000) after checking current Serve and Funnel settings. If those
settings cannot be read, Pilsner does not open a Funnel. The status check and
CLI launch cannot reserve a port atomically against other Tailscale clients;
coordinate changes if the node is shared.

Only trusted workspaces explicitly listed in a profile can open it. The
client chooses a profile ID; the operator fixes the executable and loopback
address. Opening a tunnel makes that service publicly reachable. Use a
dedicated preview server with its own authentication if it handles private
data. Neither provider is installed or signed into by Pilsner.

Profiles load when the host creates the manager. Calls are explicit and
foreground only on Linux; profile loading never starts a process. The host
must close the workspace's tunnels when trust is revoked, and avoid
returning status URLs to callers that are no longer authorized. A normal
close terminates and reaps the foreground CLI. The foreground process is
also tied to the Linux host process, so a host crash does not leave a
Pilsner-managed detached tunnel. Pilsner never issues a global reset or
changes a persistent Funnel setting.

The Cloudflare URL is temporary. A Tailscale Funnel URL uses the node's
MagicDNS name and the allocated HTTPS port. Verification uses synthetic
executables and disposable homes; no tunnels or vendor accounts are used in
tests.
