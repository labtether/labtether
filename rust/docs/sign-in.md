# Passwords, two-factor sign-in and single sign-on

## Passwords and roles

On the Security page, choose **Change password** and enter the current one first. Your other sign-ins end. The one you use goes on.

An admin does this for other people, from the menu of a person on the Users page:

- **Set password**, when somebody forgot theirs. All their sign-ins end. Two-factor sign-in stays on, and has its own reset.
- **Change role**. It counts at once, also for open pages, terminals and API keys. The schedules and webhooks of a person who becomes a viewer stop.

The last active admin keeps the admin role. An only admin who forgot the password connects with `LABTETHER_API_TOKEN` and sets a new one on the Users page.

The password and the role of a person with single sign-on come from the provider. LabTether does not change them. The Audit Log records every change, without the password.

## Two-factor sign-in

On the Security page, choose **Set up** next to Two-factor sign-in. Enter your password, scan the QR code with an authenticator app (or type the key), then enter the code from the app. Two-factor sign-in is on only after a correct code.

The Hub then shows eight recovery codes once. Each one works once in place of a code from the app.

- Turning it off needs your password and a code.
- An admin can reset it for another person on the Users page. The Audit Log records who did it.
- API keys, the Hub's tokens and devices do not need a code.

## Single sign-on

LabTether signs in with any provider that has OpenID Connect discovery, such as Authentik, Authelia, Keycloak, Microsoft Entra ID or Google.

At the provider, add an application with the authorization code flow and these redirect addresses:

| App | Redirect address |
| --- | --- |
| Desktop app | `http://127.0.0.1:43821/oauth2redirect` |
| iPhone app | `com.labtether.mobile:/oauth2redirect` |
| Browser | `https://<address of the Hub>/auth/oidc/callback` |

On the Security page, an admin opens **Single sign-on** and enters the issuer, the client ID and the client secret. **Test** asks the provider without saving.

| Setting | What it does |
| --- | --- |
| Role claim | The claim with a person's groups or roles, for example `groups`. A dot goes into an object: `realm_access.roles`. |
| Admin and operator values | Values of the claim that give the role. A person with none of them gets the default role. |
| Accounts for unknown people | Off: only people who already signed in with this provider get in. |
| CA certificate | For a provider whose certificate comes from your own CA. |

The role follows the provider at each sign-in.

An account belongs to the issuer and the subject that the provider names. The email address never connects a sign-in to an account. Password sign-in stays on, so the owner can sign in while the provider is offline.

The connection to the provider uses post-quantum key exchange when the provider offers it, and TLS without it otherwise, like the Hub's other connections to outside services.

## For client apps

All bodies are JSON. Answers with a secret carry `Cache-Control: no-store`. A session has the field `token`, which goes in `Authorization: Bearer <token>`.

### Password and code

1. `POST /api/v2/auth/login` with `username` and `password`. The answer is a session, or `{"requires_2fa": true, "challenge_token": "...", "expires_unix": 0}`.
2. `POST /api/v2/auth/login/2fa` with `challenge_token` and `code` (from the app, or a recovery code). The answer is a session.

A wrong password gives 401 whether or not two-factor sign-in is on. A wrong code gives 403 with the code `wrong_code`; the same challenge takes four more tries. 400 with `start_again` means that the challenge is used up or older than five minutes. 429 means too many wrong passwords or codes, with the time to wait in the sentence.

### Sign-in with a provider

1. `GET /api/v2/auth/providers` tells whether single sign-on is on, and its name for the button.
2. The app makes a random verifier (43 to 128 characters, RFC 7636) and keeps it.
3. `POST /api/v2/auth/oidc/start` with `redirect_uri`, `code_challenge` and `code_challenge_method` (`S256`). The answer has `auth_url`, `state` and `expires_unix`.
4. The app opens `auth_url` in the system's browser.
5. The browser comes back to the redirect address with `code` and `state`. The app ignores an answer with another `state`.
6. `POST /api/v2/auth/oidc/callback` with `code`, `state`, `redirect_uri` and `code_verifier`. The answer is a session.

A state works once and for ten minutes. A program that catches the code cannot use it, because the verifier has never left the app before step 6. The Hub keeps the nonce and checks it in the ID token.

- **Desktop app:** listens on the loopback address while the browser is open. The port is fixed because providers compare the whole address.
- **iPhone app:** `ASWebAuthenticationSession` with the callback scheme `com.labtether.mobile`. The requests are those of LabTether 2.x under new paths.
- **Browser:** the page keeps the verifier and the state in `sessionStorage` while the person is at the provider and removes both before step 6. The Hub takes a redirect address only for the page that sent the request: `https://` plus its `Host`, or `LABTETHER_EXTERNAL_URL` behind a proxy.

The Hub's own page sends `X-LabTether-Browser: 1`. The Hub then puts the session in the cookie `__Host-labtether-session`, which no script can read, and leaves `token` out of the answer.

### Account and sessions

| Request | What it does |
| --- | --- |
| `POST /api/v2/auth/password` | `current_password` and `new_password`. Changes your own password and ends your other sign-ins. Needs a session: API keys and the Hub's token are refused. |
| `PUT /api/v2/users/{id}/password` | `password`. An admin sets it for another person and ends all their sign-ins. |
| `PUT /api/v2/users/{id}/role` | `role`: `viewer`, `operator` or `admin`. |
| `GET /api/v2/auth/2fa` | Whether it is on, since when, and how many recovery codes are left. |
| `POST /api/v2/auth/2fa/setup` | `password`. A new key: `secret` and `uri` for the QR code. |
| `POST /api/v2/auth/2fa/verify` | `code`. Turns it on and returns `recovery_codes`. |
| `POST /api/v2/auth/2fa/recovery-codes` | `code`. Replaces all recovery codes. |
| `DELETE /api/v2/auth/2fa` | `password` and `code`. Turns it off. |
| `DELETE /api/v2/users/{id}/2fa` | An admin resets it for another person. |
| `GET /api/v2/auth/sessions` | Your own sign-ins. |
| `DELETE /api/v2/auth/sessions/{id}` | Ends one. |
| `DELETE /api/v2/auth/sessions` | Ends all except the one that asks. |
| `DELETE /api/v2/users/{id}/sessions` | An admin ends all sign-ins of a person. |
| `GET` and `PUT /api/v2/settings/oidc` | The settings, for admins. The client secret is never in the answer. |
| `POST /api/v2/settings/oidc/test` | Asks the provider without saving. |
