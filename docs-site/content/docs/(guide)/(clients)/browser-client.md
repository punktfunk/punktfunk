---
title: Browser Client
description: Stream from a Punktfunk host in a browser tab — turn on browser streaming, run the page on your network, pair once, and play.
---

Stream in a browser tab with nothing to install on the device. You run the page on one machine on
your network, and any browser there can open it. It needs a current Chrome, Edge, Safari or
Firefox, which have WebTransport and WebCodecs. The browser client is a preview: the
[native apps](/docs/clients) give a better picture and lower latency. On a Samsung TV the same page
installs as an app: [Samsung TV](/docs/samsung-tv).

## 1. Turn on browser streaming on the host

1. In the host's [web console](/docs/web-console), open **Host** and turn on **Browser
   streaming**.
2. Click **Show advanced** and set **Browser origins** to the addresses you will open the page at,
   for example `https://192.168.1.10:8443`, plus the page's domain if you open it
   [from outside your network](#from-outside-your-network). If you leave the list empty, a page in
   any browser on your network can reach the host. The list doesn't apply to the Samsung TV app.
3. Click **Restart Punktfunk**.
4. Open UDP 9778 on the host: the video goes straight from the host to the browser. The Linux
   `punktfunk-native` firewall profile includes it, and on Windows the host adds its **Punktfunk
   Browser** firewall rule when it restarts ([Ports](/docs/ports)). A profile with a desktop of its
   own streams from a port of its own, UDP 9783–9786 or 9791–9794.

## 2. Run the page

The page runs in a container on any Linux machine on your network, and the host itself works
fine. With Docker installed, download the compose file:

```sh
curl -O https://raw.githubusercontent.com/punktfunk/client-web/main/deploy/compose.yaml
```

Set `TLS_NAMES` in `compose.yaml` to that machine's address, then start the container:

```sh
docker compose up -d
```

The container finds the hosts that announce themselves on your network. Its settings go under
`environment:` in `compose.yaml`:

| Setting | Default | |
|---|---|---|
| `TLS_NAMES` | — | The names and addresses you open the page at. The page's own certificate covers them. The page answers only to these names, to IP addresses, and to names that no public DNS knows (`localhost`, a single word like `desk`, `.local`, `.home.arpa`, `.internal`). With your own certificate and no names listed, it answers to any name |
| `PUNKTFUNK_HOSTS` | — | Hosts it can't find on its own: `name=address[:port][#fingerprint]`, comma-separated. A host on the same machine is found like any other. To list it anyway, give its LAN address, not `127.0.0.1`, which a browser takes to mean the browser's own machine |
| `TLS` | `self-signed` | `off` behind a reverse proxy, or `cert.pem,key.pem` |
| `LISTEN` | `0.0.0.0:8443` | Address and port the page is served on |
| `DISCOVER` | on | `0` stops it looking for hosts |
| `ADD_HOSTS` | on | `0` stops it reaching a host you type in by address. Even when on, it only reaches a typed address after a Punktfunk host has answered there |

## 3. Open it and pair

1. Open `https://<that machine>:8443` and accept the certificate warning once.
2. Click your host. If the page didn't find it, type its address and click **Connect**. When
   other hosts are listed, click **Add host** first.
3. Choose **Request access**, then approve the browser in the console under **Devices → Waiting
   for approval** ([Pairing](/docs/pairing#approve-it-from-the-console-no-pin)). Or click **Pair a
   device** in the console and type the PIN into the page. A host you added by its address offers
   the PIN only.

Two kinds of request have no **Approve** button in the console. For those, click **Pair with PIN**
on the request's row and type that PIN into the page:

- **Through the web client**: the browser reaches the host through the page's machine, because it
  is outside your network or UDP is blocked. A browser on the host's network that connects
  directly pairs as above.
- **From an unknown website**: the page comes from a public name that isn't in **Browser origins**
  and that no paired device has used yet. Later devices from that page are approved as usual.

The browser stays paired. Clearing the site's data unpairs it, and a private window is a new device
every time.

## 4. Stream

- Click a host's card to stream its desktop, or open **Library** and pick a game. A game you left
  running from this browser stands at the top, under **Running**; pick it to go back into it.
- **Menu** in the bar at the top, **Ctrl+Alt+Shift+O**, or **Back+A** on a controller opens the
  quick menu. **End stream** closes the game if the host [is set to](/docs/when-a-game-ends);
  **Disconnect, keep the game running** leaves it running. The browser's other shortcuts are on
  [Shortcuts](/docs/shortcuts#getting-your-input-back).
- The gear button opens **Settings**: stream size, frame rate, the mouse and the statistics overlay.
  The bitrate follows your connection unless you turn **Automatic bitrate** off.

The page uses what the browser supports: HEVC and AV1 where it can decode them, HDR on an HDR
display where it has WebGPU (unless **Video renderer** is **WebGL2**), rumble where it can drive the
controller's motors, and the microphone from the quick menu where it can encode Opus.

## From outside your network

Tailscale is the simplest way for devices on your tailnet. Add the page's machine and your hosts to
the tailnet, and download two files from the
[`deploy/` folder](https://github.com/punktfunk/client-web/tree/main/deploy):

```sh
curl -O https://raw.githubusercontent.com/punktfunk/client-web/main/deploy/compose.tailscale.yaml
curl -O https://raw.githubusercontent.com/punktfunk/client-web/main/deploy/tailscale-serve.json
```

In `compose.tailscale.yaml`, set `TLS_NAMES` to the page's tailnet name. List your hosts in
`PUNKTFUNK_HOSTS` by their tailnet addresses, because hosts don't announce themselves across a
tailnet. Then start it with your Tailscale auth key:

```sh
TS_AUTHKEY=<your auth key> docker compose -f compose.tailscale.yaml up -d
```

The page then opens at `https://punktfunk.<your tailnet>.ts.net` on your tailnet devices, wherever
they are.

For a browser that isn't on your tailnet, such as a friend's, give the page a domain with a real
certificate. `compose.public.yaml` puts Caddy in front of the page, and Caddy gets and renews the
certificate:

```sh
curl -O https://raw.githubusercontent.com/punktfunk/client-web/main/deploy/compose.public.yaml
DOMAIN=play.example.com docker compose -f compose.public.yaml up -d
```

Point the domain at your home's public address, and forward TCP 80 and 443 on your router to the
machine that runs the page. Keep your hosts' own ports closed: a browser outside your network
streams through the page's machine, not straight from a host.

Forwarding the port of the setup from step 2 doesn't work from outside. A browser on the internet
can't tell a certificate the page made itself from an impostor's, so the page shows it a notice
instead of the client.

Someone outside your network who opens the page in a browser that isn't paired sees your hosts'
names and can ask for access, a few requests at a time. Nothing more: they can't wake a host, and
the page turns them away for a while when they send too many requests.

## Behind your own reverse proxy

If a reverse proxy with a certificate already runs on your network (Caddy, Traefik, nginx), use
`compose.proxy.yaml` from the `deploy/` folder and point the proxy at `http://<that machine>:8080`.

- Put the proxy's domain in `TLS_NAMES`, and add it to each host's **Browser origins** (step 1).
- Have the proxy pass the browser's `Host` header through unchanged, port included, and send
  `X-Forwarded-For`. In nginx (`$host` would drop the port):

  ```nginx
  proxy_set_header Host $http_host;
  proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
  ```

  If the proxy changes `Host`, the page refuses its own requests. Without `X-Forwarded-For`, your
  hosts treat every visitor as coming from the internet.

## Networks that block UDP

Many office and guest networks block UDP, which the stream uses. When the page can't reach the host
over UDP, it switches within a few seconds to a WebSocket connection through the machine that runs
the page, which passes the stream on to the host. You don't need to set anything. Only a profile on
[someone's own account](/docs/own-account#who-can-open-it) doesn't open this way. This route adds
latency, and on a network that loses packets the picture stutters more than over UDP. The machine
that runs the page has to be reachable over HTTPS from the network you are on. Streaming this way
is a preview, and a browser that pairs this way shows up in the console as
[Through the web client](#3-open-it-and-pair).

## Controller interface

**Controller interface** in the sidebar (on a phone, in **Settings**) switches the page to the
interface every Punktfunk app offers for a TV and a controller. **Leave console mode** switches
back. To start in it, open `https://<that machine>:8443/?ui=console`.

## Links, wake and power

- **Copy link** in a host card's menu copies a link that opens the page on that host. A link
  always asks before it connects.
- Clicking a sleeping host's card, or **Wake host** in its menu, sends a Wake-on-LAN packet from
  the page's machine. Only a browser paired with that host can wake it, and the page's machine has
  to be on the host's network ([Wake-on-LAN](/docs/wake-on-lan)).
- **Host actions**, the server button at the top of the library, runs the host's power actions this
  browser is allowed ([Host power](/docs/host-power)) and sends the page's log to the host.

## Troubleshooting

### The page says it can't be opened from the internet

You opened the setup from step 2 from outside your network. Use
[Tailscale or a domain with a real certificate](#from-outside-your-network) instead.

### The page says to add a name to `TLS_NAMES`

You opened the page at a name it doesn't know. Add that name to `TLS_NAMES`, then run
`docker compose up -d` again.

### The page asks you to accept the host's certificate

The page reached the host directly, and the browser doesn't trust the host's own certificate yet.
Open the link it shows, accept the warning, and choose **I have accepted it**. If it keeps asking,
**Browser streaming** is off on that host (step 1).

### The stream never starts, or drops as it starts

UDP 9778 is blocked between the browser and the host. Open it on the host (step 1) and on any
firewall between them.

### Safari on a Mac never connects

**Auto proxy discovery** is on for the Mac's network connection, so Safari sends the stream to a
proxy. Turn it off in **System Settings → Network → your connection → Details → Proxies**.
