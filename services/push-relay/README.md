# LabTether push relay

A Cloudflare Worker that lets self-hosted LabTether Hubs send push
notifications and Live Activity updates to the official iOS app
(`com.labtether.mobile`) without holding LabTether's APNs key.

- The iOS app registers its APNs token with the relay and receives an opaque
  `registration_id` (256 random bits). It gives that id to its Hub instead of
  the raw token.
- The Hub sends pushes to the relay with the id. The relay looks up the token,
  signs an APNs provider token with the LabTether key and forwards the push.
- The registration id is a bearer capability: whoever holds it can push to that
  one app install, nothing more. The app and its Hub(s) hold it; the relay
  stores only its SHA-256.

Pure-Rust core (`rust/crates/push-relay`) compiled to WebAssembly for Cloudflare
Workers (`rust/apps/labtether-push-relay-worker`) via
`cargo run --manifest-path ../../rust/Cargo.toml --locked -p xtask --features web -- build-push-relay --out-dir build`.
APNs is reached with `fetch` over HTTP/2. Requests from the custom domain use a
signed HTTP hop to this same Worker's `workers.dev` address before contacting Apple.

The calls the iOS app makes (relay and Hub) are in `IOS-CONTRACT.md`.

## What the Hub does

- `LABTETHER_PUSH_RELAY_URL` is `https://push.labtether.com` by default. `off`
  sends nothing to iPhones. Only `https` URLs without credentials, a query or a
  fragment are accepted.
- The Hub sends only through the relay. It has no Apple key of its own and
  refuses a raw APNs token when a phone signs up.
- The first time an iPhone signs up and the Hub has no channel for iPhones, it
  adds the channel `LabTether iOS app` for all alerts. Edits stay; after a
  deletion the channel comes back only when a new iPhone signs up. The settings
  of each phone still filter what it gets.
- When the relay answers `410 unregistered` or `404 unknown_registration`, the
  Hub deletes that registration. Any other error keeps it, also a `404` from
  something that is not the relay, and the Hub tries again.
- Phones are saved in the database. Live Activity sign-ups are kept in memory
  and are lost when the Hub restarts.

## API v1

All bodies are JSON. Requests with a body must send
`Content-Type: application/json` (UTF-8) and be at most 8 KiB, or they are
refused before parsing (`415`, `413`). Unknown fields are refused. There is no
CORS. Errors always look like `{"error": "<code>"}`, plus `"field"` for
validation errors and `"reason"` for APNs errors. Request content is never
echoed.

### `POST /v1/registrations` (iOS app)

```json
{ "token": "<hex APNs token>", "kind": "alert", "environment": "production" }
```

- `token`: the APNs device token (for `kind: "alert"`) or the ActivityKit
  per-activity push token (for `kind: "liveactivity"`), as hex, 1 to 100 bytes.
  Case is normalized to lowercase.
- `kind`: `"alert"` or `"liveactivity"`.
- `environment`: `"production"` or `"sandbox"` (DEBUG builds use sandbox).

`201 {"registration_id": "<43-char base64url>"}`. Every call creates a new id;
the app should keep its id and register again only when its token changes.
Rate limited per client IP (IPv6 per /64): 20 per minute.

Alert registrations expire after 400 days without a successful push (each
successful push extends this, at most once per 30 days). Live Activity
registrations expire after 24 hours.

### `DELETE /v1/registrations/:id` (iOS app)

`204` whether or not the id existed. `400` for a malformed id. Same per-IP
rate limit as registration.

### `POST /v1/push` (Hub)

```json
{
  "registration_id": "<id>",
  "push_type": "alert",
  "priority": 10,
  "expiration": 1800000000,
  "collapse_id": "al_42",
  "payload": { "aps": { "alert": { "title": "...", "body": "..." } } }
}
```

- `push_type`: `"alert"` or `"background"` for `alert` registrations,
  `"liveactivity"` for `liveactivity` registrations.
- `priority`: `5` or `10`; `background` requires `5`.
- `expiration` (optional): APNs expiry, Unix seconds, `0` allowed.
- `collapse_id` (optional): 1 to 64 printable ASCII characters.
- `payload`: the complete APNs payload object; it must contain an `aps`
  object. Serialized size at most 4096 bytes (5120 for `liveactivity`).

APNs topic is `APNS_TOPIC` (alert, background) or
`APNS_TOPIC.push-type.liveactivity`, and the host follows the registration's
environment. Rate limited per client IP (IPv6 per /64): 300 per minute,
checked before the body is read or any registration is looked up, so probing
random ids is bounded per caller. Then per registration: 60 per minute.

| Status | Body | Hub action |
|---|---|---|
| 200 | `{"ok": true, "apns_id": "<uuid or null>"}` | delivered to APNs |
| 400 | `invalid_request` + `field`, `invalid_json`, `push_type_mismatch` | bug; do not retry |
| 404 | `unknown_registration` | drop the registration |
| 410 | `unregistered` | drop the registration (APNs said the token is dead; the relay deleted it) |
| 413 | `body_too_large`, `payload_too_large` | do not retry |
| 415 | `unsupported_media_type` | bug; do not retry |
| 429 | `rate_limited` (`Retry-After: 60`) | retry later |
| 502 | `apns_error` + `reason` (Apple's code, e.g. `TooManyRequests`) | retry with backoff unless the reason is permanent, such as `PayloadTooLarge` or `BadTopic` |
| 502 | `apns_unreachable` | retry with backoff |
| 503 | `not_configured` | relay is not set up; retry later |

The relay deletes a registration when APNs answers `410`, or `400` with
`BadDeviceToken` or `DeviceTokenNotForTopic`.

### `GET /v1/health`

`200 {"ok": true}`. Unknown routes answer `404`, wrong methods `405`.

## Deploy

The owner runs these steps; they need the owner's Cloudflare login and Apple key.

- Cloudflare account: Watari business account
  (`62f3a7e24e93220b32c39058daf55cbf`, pinned as `account_id` in
  `wrangler.jsonc`). It already serves the labtether.com website Worker, so
  the `labtether.com` zone is on this account.
- Use a machine with Node 22 or newer (the lab Mac mini, not the MacBook Pro
  while it is short of memory). The `wrangler@4.151.2` dev dependency is
  pinned; nothing else is installed.

1. Install and log in:

   ```sh
   cd services/push-relay
   npm install
   npx wrangler login
   npx wrangler whoami   # must list account 62f3a7e24e93220b32c39058daf55cbf
   ```

2. The KV namespace already exists; its id is in `wrangler.jsonc`
   (`kv_namespaces[0].id`). Only on a new account, create one and put the
   printed `id` there:

   ```sh
   npx wrangler kv namespace create REGISTRATIONS
   ```

3. `APNS_TEAM_ID` is set in `wrangler.jsonc` `vars`. Set `APNS_KEY_ID` to the
   10-character Key ID of the APNs auth key. Both identify the key but are not
   secret. `APNS_TOPIC` stays `com.labtether.mobile`. Commit the Key ID.
   `APNS_EGRESS_ORIGIN` must be this same Worker's direct `workers.dev` origin,
   without a trailing slash. Keep `workers_dev` and
   `global_fetch_strictly_public` enabled.

4. Deploy. This also creates the `push.labtether.com` custom domain (DNS
   record and certificate) from the `routes` entry. Pushes answer
   `503 not_configured` until step 5 is done; registrations already work.

   ```sh
   npm run deploy
   ```

5. Upload the APNs `.p8` key as a secret. The owner does this personally; the key
   never goes into this folder (`*.p8` is git-ignored here), the repo, a
   shell history line or chat. Redirect the file so its line breaks survive:

   ```sh
   npx wrangler secret put APNS_PRIVATE_KEY < /path/to/AuthKey_KEYID.p8
   ```

   Create the separate internal-hop secret without printing or saving it:

   ```sh
   openssl rand -hex 32 | npx wrangler secret put APNS_EGRESS_SECRET
   ```

   Both secrets stay on the relay Worker. The second secret signs short-lived
   requests to the direct Worker address; it is not an Apple credential.

6. Check the deployment:

   ```sh
   curl -s https://push.labtether.com/v1/health          # {"ok":true}
   npx wrangler secret list                           # both secrets listed
   ```

   Then let a development build of the app register and send one test alert
   from a Hub on the lab VM. A `503 not_configured` answer means a variable or
   the secret is missing or the key does not parse.

Rotating the Apple key: create a new APNs key at Apple, update `APNS_KEY_ID`,
deploy, then repeat the `APNS_PRIVATE_KEY` upload. Registrations survive a key
rotation. Rotate `APNS_EGRESS_SECRET` separately with its generation command.

Leave `observability.logs.invocation_logs` off: invocation logs record request
URLs, and `DELETE /v1/registrations/:id` carries a registration id. The rate
limit `namespace_id` values (4801 to 4803) only need to be unique within the
account.

### Custom-domain Apple connection

The domain has global Authenticated Origin Pulls enabled for the demo server,
which requires Cloudflare's client certificate. The relay's direct Apple
connection returned Cloudflare `520` from the custom domain while the same
code and key succeeded through `workers.dev`. Loopback and private service
bindings also kept the failing connection context.

`rust/crates/push-relay` keeps registration lookup, payload validation, caller limits,
per-registration limits and dead-token cleanup in the normal API handler.
Only the resulting Apple request crosses the signed HTTP hop. The internal
`/_internal/apns` handler is accepted only on `APNS_EGRESS_ORIGIN`; unsigned,
modified and expired envelopes are refused before contacting Apple. A valid
signature expires after 30 seconds, with five seconds of allowance for a
sender clock ahead of the receiver. Destinations are limited to the two APNs
hosts and device paths; host overrides and redirects are refused.

This keeps the demo's client-certificate requirement in place. Do not disable
global Authenticated Origin Pulls to fix relay delivery.

## Privacy

- The relay stores APNs tokens only: KV key `reg:` + SHA-256(registration id)
  maps to `{token, kind, environment, created_at, refreshed_at}`. It never
  stores payloads and never stores registration ids.
- Payloads pass through to Apple and are not logged. The code logs only fixed
  messages (signing key unusable, registration refresh failed, unexpected
  error class), never tokens, ids, payloads or upstream error text.
- Workers invocation logs are disabled in `wrangler.jsonc` because they record
  request URLs, and `DELETE /v1/registrations/:id` carries an id.
- Internal envelopes contain the APNs request, its provider token and a short
  expiry, never a registration id. They are signed with HMAC-SHA-256 and sent
  over HTTPS to this same Worker. They are not stored or logged. Connection
  errors return a fixed response without native error text or device URLs.
- Rate limits are keyed by client IP and by the hash of the registration id.
  Bindings: `REGISTER_LIMIT` (register/delete per IP), `PUSH_IP_LIMIT`
  (push per IP), `PUSH_LIMIT` (push per registration). A missing binding
  fails closed with `503 not_configured`.

## Notes

- Provider tokens (ES256 JWTs) are signed with WebCrypto and cached in module
  scope. Every isolate derives `iat` from the same 50-minute epoch, so tokens
  are never refreshed more than once per 50 minutes per isolate and are never
  older than 50 minutes. Apple refuses refreshes more often than every 20
  minutes and tokens older than 60 minutes.
- Workers KV is eventually consistent. A deleted registration can still be
  served from another location's cache for up to about 60 seconds.
- Workers rate limits are per location and approximate, not exact quotas.

## Tests

```sh
cd ../../rust
cargo test --locked -p labtether-push-relay
cargo clippy --locked --no-deps --target wasm32-unknown-unknown \
  -p labtether-push-relay -p labtether-push-relay-worker -- -D warnings
cargo run --locked -p xtask --features web -- build-push-relay \
  --out-dir ../services/push-relay/build
```

Native tests run in milliseconds with in-memory fakes for KV, rate limiters,
APNs fetch, and P-256 ES256 signing (`rust/crates/push-relay/tests/`). They
never contact Apple.

License: Apache-2.0, see `LICENSE`.
