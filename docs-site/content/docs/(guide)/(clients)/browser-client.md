---
title: Browser client
description: Stream from a Punktfunk host in a browser tab. Turn on browser streaming, run the page on your network, pair once and play.
---

Stream in a browser tab, with nothing to install on the device you play on. You run one web page on a
computer in your network, and every device there can open it. The device needs a current version of
Chrome, Edge, Safari or Firefox.

The browser client is a preview. The [apps](/docs/clients) give a better picture and lower latency. On
a Samsung TV, the same page installs [as an app](/docs/samsung-tv).

## 1. Turn on browser streaming on the host

1. In the host's [web console](/docs/web-console), open **Host** and turn on **Browser
   streaming**.
2. Optional: click **Show advanced** and fill in **Browser origins**. This is the list of web pages
   that may connect to the host. Enter each address you will open the page at, for example
   `https://192.168.1.10:8443`, and the page's domain if you open it
   [from outside your network](#from-outside-your-network). For the
   [Samsung TV app](/docs/samsung-tv), add `file://`. While the list is empty, any page can connect,
   and each device still has to pair.
3. Click **Restart Punktfunk**.
4. Open UDP 9778 on the host. The video goes straight from the host to the browser through this port.
   The Linux `punktfunk-native` firewall profile includes it. On Windows, the host adds the firewall
   rule **Punktfunk Browser** when it restarts ([Ports](/docs/ports)). A profile with a desktop of its
   own uses another port, UDP 9783–9786 or 9791–9794.

## 2. Run the page

The page runs in a Docker container on a Linux computer in your network. That computer can be the
host. Install Docker, then download the compose file:

```sh
curl -O https://raw.githubusercontent.com/punktfunk/client-web/main/deploy/compose.yaml
```

In `compose.yaml`, set `TLS_NAMES` to the address of the computer the page runs on. Then start the
container:

```sh
docker compose up -d
```

The page finds the hosts on your network by itself. Its other settings are
[at the end of this page](#the-pages-settings).

## 3. Open it and pair

1. Open `https://<address>:8443` in a browser, with the address of the computer the page runs on.
   Accept the certificate warning once.
2. Click your host. If the page didn't find it, type its address and click **Connect**. When other
   hosts are listed, click **Add host** first.
3. Choose **Request access**. In the host's web console, open **Devices** and
   [approve the browser](/docs/pairing#approve-it-from-the-console-no-pin). You can use a
   [PIN](/docs/pairing#pair-with-a-pin) instead. A host you added by its address takes a PIN only.

Two kinds of request have no **Approve** button in the console. For those, click **Pair with PIN**
on the request's row and type that PIN into the page:

- **Through the web client**: the browser reaches the host through the computer the page runs on,
  because the browser is outside your network or UDP is blocked.
- **From an unknown website**: the page has a public name that isn't in **Browser origins** and that
  no paired device has used yet. You approve later devices from that page as usual.

The browser stays paired. Clearing the site's data unpairs it, and a private window is a new device
every time.

## 4. Stream

- **To start**, click a host's card to stream its desktop, or open **Library** and pick a game. A game
  you left running from this browser is at the top, under **Running**. Pick it to go back to it.
- **To leave**, open [quick actions](/docs/shortcuts#the-quick-action-dial): click **Menu** in the bar
  at the top, press **Ctrl+Alt+Shift+O**, or press **Select + A** on a controller. **End stream**
  closes the game too, if the host [is set to](/docs/when-a-game-ends). **Disconnect, keep the game
  running** leaves it open. All shortcuts are on
  [Shortcuts](/docs/shortcuts#getting-your-input-back).
- **To change the picture or the mouse**, open **Settings** with the gear button. The bitrate follows
  your connection unless you turn **Automatic bitrate** off.

What else works depends on the browser:

| | Works when |
|---|---|
| HEVC and AV1 | The browser can decode them |
| HDR | The display shows HDR and the browser has WebGPU. **Video renderer** must not be set to **WebGL2** |
| Rumble | The browser can drive the controller's motors |
| Microphone | The browser can encode Opus. Turn it on with **Microphone** in quick actions |

## From outside your network

### With Tailscale

For your own devices, Tailscale is the simplest way. It joins them in one private network, the tailnet.

1. Add your hosts to the tailnet, and the computer the page runs on.
2. On that computer, download two files from the
   [`deploy/` folder](https://github.com/punktfunk/client-web/tree/main/deploy):

   ```sh
   curl -O https://raw.githubusercontent.com/punktfunk/client-web/main/deploy/compose.tailscale.yaml
   curl -O https://raw.githubusercontent.com/punktfunk/client-web/main/deploy/tailscale-serve.json
   ```

3. In `compose.tailscale.yaml`, set `TLS_NAMES` to `punktfunk.<your tailnet>.ts.net`. In
   `PUNKTFUNK_HOSTS`, list your hosts by their tailnet addresses. The page can't find hosts by itself
   across a tailnet.
4. Start it with your Tailscale auth key:

   ```sh
   TS_AUTHKEY=<your auth key> docker compose -f compose.tailscale.yaml up -d
   ```

5. Open `https://punktfunk.<your tailnet>.ts.net` on any device in your tailnet.

### With your own domain

A browser that isn't in your tailnet, such as a friend's, needs a domain with a real certificate. This
setup runs the web server Caddy in front of the page, and Caddy gets the certificate and renews it:

1. Point the domain at your home's public address.
2. On your router, forward TCP 80 and 443 to the computer the page runs on. Keep your hosts' own ports
   closed. A browser outside your network streams through that computer, not straight from a host.
3. Start the page with your domain:

   ```sh
   curl -O https://raw.githubusercontent.com/punktfunk/client-web/main/deploy/compose.public.yaml
   DOMAIN=play.example.com docker compose -f compose.public.yaml up -d
   ```

Don't forward the port of the setup from step 2 instead. From the internet, that page only shows a
notice, because a browser can't check a certificate the page made itself.

Anyone who opens your domain in a browser that isn't paired sees your hosts' names and can ask for
access. They can't do anything else, and after too many requests the page turns them away for a while.

## Behind your own reverse proxy

If a reverse proxy with a certificate already runs on your network (Caddy, Traefik, nginx):

1. Start the page with `compose.proxy.yaml` from the
   [`deploy/` folder](https://github.com/punktfunk/client-web/tree/main/deploy).
2. Point the proxy at `http://<address>:8080`, with the address of the computer the page runs on.
3. Put the proxy's domain in `TLS_NAMES`, and add it to **Browser origins** on each host
   ([step 1](#1-turn-on-browser-streaming-on-the-host)).
4. Set the proxy to pass on two headers: the browser's `Host` header, unchanged and with its port, and
   `X-Forwarded-For`. In nginx:

   ```nginx
   proxy_set_header Host $http_host;
   proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
   ```

If the proxy changes `Host` (nginx's `$host` drops the port), the page refuses its own requests.
Without `X-Forwarded-For`, your hosts treat every visitor as coming from the internet.

## Networks that block UDP

Many office and guest networks block UDP, which the stream normally uses. After a few seconds without
UDP, the page switches by itself: the stream then goes through the computer the page runs on, over the
same HTTPS connection as the page. You don't need to set anything.

- This way adds latency. On a network that loses packets, the picture also stutters more.
- A browser that pairs this way appears in the console as
  [Through the web client](#3-open-it-and-pair).
- A profile on [someone's own account](/docs/own-account#who-can-open-it) can't be opened this way.

## Controller interface

**Controller interface** in the sidebar (on a phone, in **Settings**) switches the page to the
[full-screen interface](/docs/clients#the-controller-interface) for a TV and a controller. **Leave
console mode** switches back. To start in it, add `/?ui=console` to the page's address.

## Links, wake and power

- **Copy link** in a host card's menu copies a link that opens the page on that host. A link
  always asks before it connects.
- To wake a sleeping host, click its card or choose **Wake host** in its menu. The browser has to be
  paired with that host. The computer the page runs on sends the
  [Wake a sleeping host](/docs/wake-on-lan) signal, so it has to be on the host's network.
- **Host actions**, the server button at the top of the library, has the
  [power actions](/docs/host-power) this browser is allowed to use. It also sends the page's log to
  the host.

## The page's settings [#the-pages-settings]

These settings go under `environment:` in `compose.yaml`:

| Setting | Default | What it does |
|---|---|---|
| `TLS_NAMES` | — | The names and addresses you open the page at, separated by commas |
| `PUNKTFUNK_HOSTS` | — | Hosts the page can't find by itself: `name=address[:port][#fingerprint]`, separated by commas |
| `TLS` | `self-signed` | The page's certificate. `off` behind a reverse proxy, or `cert.pem,key.pem` for your own |
| `LISTEN` | `0.0.0.0:8443` | The address and port of the page |
| `DISCOVER` | on | `0` stops the page from looking for hosts |
| `ADD_HOSTS` | on | `0` stops the page from connecting to a host you typed in by its address |

- **`TLS_NAMES`:** the page only opens at a name in this list, at an IP address, or at a name that
  exists only in your network (`localhost`, a single word such as `desk`, or a name that ends in
  `.local`, `.home.arpa` or `.internal`). With your own certificate and an empty list, it opens at
  any name.
- **`PUNKTFUNK_HOSTS`:** if you list a host that runs on the same computer as the page, give its
  network address, not `127.0.0.1`. In a browser, `127.0.0.1` means the browser's own computer.

## Troubleshooting

### The page says it can't be opened from the internet

You opened the setup from step 2 from outside your network. Use
[Tailscale or a domain with a real certificate](#from-outside-your-network) instead.

### The page says to add a name to `TLS_NAMES`

You opened the page at a name it doesn't know. Add that name to [`TLS_NAMES`](#the-pages-settings),
then run `docker compose up -d` again.

### The page asks you to accept the host's certificate

The page reached the host directly, and the browser doesn't trust the host's own certificate yet.
Open the link it shows, accept the warning, and choose **I have accepted it**. If it keeps asking,
**Browser streaming** is off on that host ([step 1](#1-turn-on-browser-streaming-on-the-host)).

### The stream never starts, or drops as it starts

UDP 9778 is blocked between the browser and the host. Open it
[on the host](#1-turn-on-browser-streaming-on-the-host) and on any firewall between them. If you
filled in **Browser origins**, check that the page's address is in the list.

### Safari on a Mac never connects

**Auto proxy discovery** is on for the Mac's network connection, so Safari sends the stream to a
proxy. Turn it off in **System Settings → Network → your connection → Details → Proxies**.
