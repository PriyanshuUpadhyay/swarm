---
status: accepted
date: 2026-12-10
deciders: [user]
amends: ["0101"]
related: ["0141"]
informed-by:
  - 'owner, 2026-12-10: multi-file dashboard behind Cloudflare Access broke twice in Brave because CSP sandbox omitted allow-same-origin'
  - 'owner, 2026-12-10: chose to add allow-same-origin to swarm pages CSP and amend ADR 0101 instead of bundling pages'
  - 'owner, 2026-12-10: accepted cookie trade-offs (enable HttpOnly on the Cloudflare Access app; accept host-scoped loopback cookies across ports)'
---

# 0188. `swarm pages` CSP includes `allow-same-origin`

## Context and Problem Statement

ADR 0101 set `Content-Security-Policy: sandbox allow-scripts allow-forms allow-popups allow-popups-to-escape-sandbox allow-downloads` on every `swarm pages` response without `allow-same-origin`, because at the time `/` listed every page and slugs were guessable. Giving each page an opaque (`null`) origin kept one shelf page from reading another.

When the shelf is exposed behind Cloudflare Access (for example `pages.example.com`), an opaque `null` origin makes every relative subresource (`styles.css`, `app.js`, `data.js`, `vendor/*`, `assets/*`) a cross-site request to the shelf host. Browsers that block third-party cookies (such as Brave and Incognito windows) strip the `CF_Authorization` cookie on those requests, so Cloudflare Access redirects every stylesheet, script, and image to its HTML login page and leaves multi-file pages broken.

ADR 0141 already removed the `/` index listing and moved every page under a random 122-bit UUID v4, and `swarm ui` stays isolated on its own port (`4747`).

## Decision Outcome

Chosen: add `allow-same-origin` to the `swarm pages` `Content-Security-Policy` header:

`sandbox allow-same-origin allow-scripts allow-forms allow-popups allow-popups-to-escape-sandbox allow-downloads`

- Multi-file pages keep their real origin (`http://127.0.0.1:4748` or the proxy hostname), so subresource requests stay first-party and carry `CF_Authorization` in Brave and Incognito.
- Remaining sandbox restrictions (no plugins, no `allow-modals`, no `allow-top-navigation`) bind the page document because the directive is delivered as an HTTP response header; they do not bind code started inside an escaped `about:blank` popup opened under `allow-popups-to-escape-sandbox`.
- `swarm ui`'s bearer token remains isolated on port `4747` (`localStorage` is per-port, `/api/` checks exact-port `Origin`, and `swarm ui` uses no cookies), `/` still returns `404`, and page IDs remain unguessable UUID v4s (ADR 0141).
- **Cloudflare Access requirement:** Because `allow-same-origin` enables `document.cookie` and Cloudflare Access sets `CF_Authorization` with `HttpOnly` off by default, any Cloudflare Access app fronting `swarm pages` must turn on `HttpOnly` (and optionally the binding cookie) on its Access cookie settings so page scripts cannot read the Access JWT.
- **Rollout:** An already-running `swarm pages` shelf (or `swarm pages --foreground --id`) keeps serving the old CSP until stopped and restarted (`swarm pages stop`, then republish or restart), because `publish` reuses any live PID without checking its version.

### Consequences

- Good: multi-file pages on `swarm pages` work behind Cloudflare Access without per-page single-file bundling.
- Good: `localStorage`, sibling `fetch()`, and ES module scripts work on published pages.
- Bad: pages served from the same shelf host share origin storage (`localStorage`, `IndexedDB`), and a page script that already knows another page's UUID could `fetch` it.
- Bad: browsers scope cookies by host rather than port (RFC 6265 §8.5), so a shelf page on `127.0.0.1:4748` or `localhost:4748` can read or set non-`HttpOnly` cookies for other loopback services on that host at any port (`swarm ui` on `4747` uses no cookies and stays unaffected).
- Bad: on a hosted shelf behind Cloudflare Access, forgetting to enable `HttpOnly` on `CF_Authorization` exposes the Access JWT to scripts on published pages.

## Links

- Amends: 0101. Related: 0141.
