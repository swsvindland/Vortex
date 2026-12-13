# Spec: Nexus Mods API, authentication, nxm links and the download manager

Scope: everything Vortex does between "the user is logged in / clicks an nxm link" and "the archive is
on disk with its metadata recorded", as needed to install a Cyberpunk 2077 collection from
nexusmods.com. Collection *installation* logic (collection.json, rules, install order) is out of scope
here except where it calls into the pieces below.

## 0. Sources and citation conventions

* Paths are relative to the Vortex checkout root (`Vortex-master/`). Abbreviations:
  * `NI/` = `src/renderer/src/extensions/nexus_integration/`
  * `DM/` = `src/renderer/src/extensions/download_management/`
  * `MAIN/` = `src/main/src/`
* A large part of the wire protocol (REST v1 URLs, default headers, GraphQL text generation, the
  client-side quota) is NOT in the Vortex tree. It lives in the npm dependency
  `@nexusmods/nexus-api`, pinned to `github:Nexus-Mods/node-nexus-api#f3f9728b409dd2b6eb6c81ba5d0fbe76a0a2c914`
  (`pnpm-workspace.yaml:38,184`), package version **1.7.3**. `node_modules` is not part of the
  checkout, so those files were read from the public GitHub repository at that exact commit.
  Citations to it are marked **[DEP]** followed by `src/<file>` and the function name (line numbers in
  that repo were not available verbatim; function names are exact).
* "not found in source" = neither the Vortex tree nor [DEP] contains it.

---

## 1. Hosts and base URLs

| Name | Value | Source |
|---|---|---|
| Nexus domain | `nexusmods.com` (overridable by env `NEXUS_DOMAIN`) | `NI/constants.ts:1`; [DEP] `src/parameters.ts:17` |
| Website | `https://www.nexusmods.com` | `NI/constants.ts:8-11` |
| API host | `https://api.nexusmods.com` | `NI/constants.ts:8-11`; [DEP] `parameters.ts:22` (`https://${API_SUBDOMAIN}.${NEXUS_DOMAIN}`, env `API_SUBDOMAIN` default `api`) |
| REST v1 base | `https://api.nexusmods.com/v1` | [DEP] `parameters.ts:23` |
| GraphQL v2 | `https://api.nexusmods.com/v2/graphql` | [DEP] `parameters.ts:24` |
| REST v3 (OpenAPI client; not used in production download path, see 4.8) | `https://api.nexusmods.com/v3` | `NI/util/nexusV3Client.ts:19`; `packages/nexus-api-v3/schema/openapi.yaml:48` |
| Users / OAuth service | `https://users.nexusmods.com` (env `USERS_SUBDOMAIN`) | [DEP] `parameters.ts:20,31`; `NI/constants.ts:3-6` |
| OAuth base | `https://users.nexusmods.com/oauth` | `NI/constants.ts:19` |
| OAuth userinfo | `https://users.nexusmods.com/oauth/userinfo` | `NI/constants.ts:20`; [DEP] `Nexus.ts getUserInfo` |
| Games list (static JSON) | `https://data.nexusmods.com/file/nexus-data/games.json` | `NI/util.ts:99` |

---

## 2. Authentication

### 2.1 Which flow is the default

**OAuth 2.0 Authorization Code + PKCE with a loopback redirect is the only active login.** The
personal API-key flow is deprecated:

* Migration `forceLogoutForOauth_1_9` (min version 1.9.0, "forcing logout for anything pre-oauth, and
  deprecating apikey logins") clears `APIKey`, `OAuthCredentials`, userInfo and sets `ForcedLogout=true`
  for anybody logged in (`src/renderer/src/util/migrate.ts:125-150, 401-408`).
* At startup, if OAuth credentials are present they are used; the API-key branch is commented out:
  `//updateKey(api, nexus, apiKey);` (`NI/index.tsx:1081-1093`).
* If `ForcedLogout` is set, a "You have been logged out" dialog offers "Login" (`NI/index.tsx:1043-1078`).

`isLoggedIn` = `confidential.account.nexus.APIKey` truthy OR `...OAuthCredentials` truthy
(`NI/selectors.ts:49-55`).

### 2.2 OAuth constants

| Item | Value | Source |
|---|---|---|
| client_id | `vortex_loopback` | `NI/constants.ts:27` |
| authorize URL | `https://users.nexusmods.com/oauth/authorize` | `NI/util/oauth.ts:321-334` (`${baseUrl}/authorize?...`) |
| token URL | `https://users.nexusmods.com/oauth/token` | `NI/util/oauth.ts:144-151, 336-349` |
| redirect_uri | `http://127.0.0.1:<port>` (no path, no trailing slash) | `NI/constants.ts:22-23` (`getOAuthRedirectUrl(port)`) |
| scope | `openid profile email` | `NI/util/oauth.ts:324` |
| PKCE method | `S256` | `NI/util/oauth.ts:325` |
| client_secret | none (public client) | `NI/util/oauth.ts:336-349` (not sent) |
| Nexus public key (RSA PEM, embedded) | `NI/constants.ts:28-34` (usage for signature verification not found; tokens are only `jwt.decode`d, see 2.5) |

A commented-out alternative redirect `nxm://oauth/callback` exists (`NI/constants.ts:21`); the nxm
parser still accepts `nxm://oauth/callback?code=..&state=..` (section 5.1) and routes it to the same
code handler (`NI/nxmProtocol.ts:213-214`).

### 2.3 OAuth flow, step by step

Entry: `requestLogin` (`NI/util.ts:295-345`), started from the login dialog's "Login" button via
event `request-nexus-login` (`NI/views/LoginDialog.tsx:394-407`). Any feature needing a login calls
`ensureLoggedIn`, which shows `login-dialog` and waits for event `did-login` (`NI/util.ts:352-368`).

1. `state = uuidv1()` (time-based UUID string with dashes) (`NI/util/oauth.ts:176`).
2. `code_verifier = base64( ascii( uuidv1() with "-" removed ) )` – i.e. the standard base64 (with `+`,
   `/`, `=` padding) of a 32-character hex string, giving 44 characters ending in `=`
   (`NI/util/oauth.ts:180`). It is sent **unsanitised** in the token request.
   Note: the verifier is a single field on the OAuth object, so two concurrent logins overwrite each
   other's verifier (`NI/util/oauth.ts:157,180`).
3. `code_challenge = base64url_nopad( SHA-256( code_verifier ) )`: standard base64 of the digest, then
   `+`→`-`, `/`→`_`, trailing `=` stripped (`NI/util/oauth.ts:182, 313-319, 331`).
4. Start (or reuse) an HTTP server listening on `127.0.0.1`, port chosen by the OS (`listen(undefined,
   "127.0.0.1")`) (`NI/util/oauth.ts:224-263`). The port is reused while any login is outstanding; the
   server is closed when no states remain (`NI/util/oauth.ts:236-246`).
5. Build the authorize URL with Node `querystring.stringify` of, in this order:
   `response_type=code`, `scope=openid profile email`, `code_challenge_method=S256`,
   `client_id=vortex_loopback`, `redirect_uri=http://127.0.0.1:<port>`, `state=<state>`,
   `code_challenge=<challenge>` (`NI/util/oauth.ts:321-334`). Example shape:
   `https://users.nexusmods.com/oauth/authorize?response_type=code&scope=openid%20profile%20email&code_challenge_method=S256&client_id=vortex_loopback&redirect_uri=http%3A%2F%2F127.0.0.1%3A53123&state=<uuid>&code_challenge=<b64url>`
6. Open it in the system browser (`window.api.shell.openUrl`) and store it as `session.nexus.oauthPending`
   so the dialog can show it with a "copy" button (`NI/util.ts:331-338`; `NI/views/LoginDialog.tsx:200-227`).
7. Loopback request handling (any path is accepted; only the query is read) (`NI/util/oauth.ts:265-310`):
   * If `code` and `state` are present: exchange the code (step 8) asynchronously, immediately write the
     success HTML page (`makeResultPage(true)`; page title "Authentication Status", "Vortex sign in
     successful!", meta refresh to `http://www.nexusmods.com/` – `NI/util/oauth.ts:48-91`,
     `NI/util/oauth_success.html`), then `resp.end()`. No explicit status code / content-type is set
     (Node default 200).
   * Else if `error` present: build `Error(error_description ?? "Description missing")` with
     `code = error`, invoke that state's callback, write failure page.
   * Otherwise just `resp.end()`.
   * A code whose `state` is unknown is silently ignored (`NI/util/oauth.ts:204-212`). If a code arrives
     with no state (manual token path), it is tried against every outstanding state (`:199-202`).
8. Token exchange: `POST https://users.nexusmods.com/oauth/token`
   * headers: `Content-Type: application/x-www-form-urlencoded; charset=UTF-8`, `Content-Length`
     (`NI/util/oauth.ts:93-141`).
   * body (urlencoded): `grant_type=authorization_code`, `client_id=vortex_loopback`,
     `redirect_uri=http://127.0.0.1:<same port>`, `code=<code>`, `code_verifier=<verifier>`
     (`NI/util/oauth.ts:336-349`).
   * Non-200 → body parsed as JSON `{error, error_description}` → `Error(error_description)` with
     `code = error`; an HTML body produces a generic message (`NI/util/oauth.ts:93-141`).
   * 200 body (`ITokenReply`, `NI/util/oauth.ts:33-39`):
     `{ access_token, token_type: "Bearer", expires_in, refresh_token, scope }`.
9. On success (`NI/util.ts:300-330`): bring window to front, clear `loginId` / dialog / `oauthPending`;
   `jwt.decode(access_token)` and validate it against the access-token schema (2.5); if invalid →
   `ProcessCanceled("Received an invalid access token from Nexus Mods, please try logging in again.")`.
   Otherwise store `OAuthCredentials = { token: access_token, refreshToken: refresh_token,
   fingerprint: <JWT claim fingerprint> }` (`NI/actions/account.ts:12-19`; `NI/reducers/account.ts:5-18`).
10. The state change triggers `onOAuthTokenChanged` (`NI/eventHandlers.ts:1303-1327`) → `updateToken`
    (`NI/util.ts:2018-2059`): install a token provider into the API client, then fetch user info (2.6).

Manual fallback ("Log in with token", `NI/views/LoginDialog.tsx:233-312`): the user opens the same
authorize URL, the website shows a token; the pasted text is whitespace-stripped, base64-decoded,
parsed as JSON `{ "authorization_code": ..., "state": ... }` and fed to the same `receiveCode(code,
state)` (`:300-312`). The website side of this is not in source.

### 2.4 Token storage, refresh and use

* Persisted at `confidential.account.nexus.OAuthCredentials = {token, refreshToken, fingerprint}`
  (`NI/reducers/account.ts:5-18`). (Storage encryption of the `confidential` hive: not traced here.)
* Session logic: `NI/util/oauthSession.ts`.
  * `REFRESH_LEEWAY_MS = 30_000`; a token "expires soon" if `JWT.exp*1000 - now < 30 s`
    (`oauthSession.ts:26, 37-45`). [DEP] uses the same 30 s (`parameters.ts:46`).
  * Refresh request: `POST https://users.nexusmods.com/oauth/token`, form body
    `grant_type=refresh_token&client_id=vortex_loopback&refresh_token=<refreshToken>`
    (`NI/util/oauth.ts:143-151`). Reply has the same shape as 2.3 step 8; new `access_token`,
    `refresh_token` and the new token's `fingerprint` claim replace the stored credentials.
  * Only one refresh in flight at a time; concurrent callers share it (`oauthSession.ts:93-100`).
  * If the stored session changed while a refresh ran (logout / re-login), the result is discarded
    (`oauthSession.ts:74-79`).
  * Error `code === "invalid_grant"` → login refused: clear credentials, `setUserInfo(undefined)`,
    emit `did-login` (`oauthSession.ts:29, 48-58, 66-72`).
  * Any other (transient) refresh failure → keep using the current token (`oauthSession.ts:109-138`).
  * `getAccessToken(api, rejectedToken?)`: returns the stored token, refreshing first if it expires
    soon, or if `rejectedToken` equals the stored token (i.e. the server just returned 401 for it)
    (`oauthSession.ts:109-138`).
* The API client calls the provider per request and sets `Authorization: Bearer <token>`
  ([DEP] `Nexus.ts request()`); on HTTP 401 with a token it asks for a new token and retries if the new
  token differs, up to `MAX_JWT_REFRESH_TRIES = 3` ([DEP] `Nexus.ts request()`, `parameters.ts:40`).
  The v3 client does the same with a single retry (`NI/util/nexusV3Client.ts:26-63`).
* A login is "refused" (session over) only on HTTP 401/403 or OAuth error `invalid_grant`
  (`NI/util.ts:1977-1990`). Offline/timeouts/5xx keep the last known account; if none, user info is
  synthesised from the token (`NI/util.ts:2036-2058, 1998-2011`).
* After a background refresh, membership flags are re-derived from the new JWT locally without a
  network request (`NI/util.ts:1855-1884`).

### 2.5 JWT access-token claims used

`NI/types/IJWTAccessToken.ts:9-28` (schema used with `jwt.decode`, signature not verified):

```
application_id, exp (seconds), fingerprint?, iat, iss, jti, sub,
user: { group_id, id (number), joined, membership_roles: string[], other_group_ids (string),
        permissions: Record<string,string[]>, premium_expiry, age_verified, username }
```

### 2.6 User info and premium status

* Request: `GET https://users.nexusmods.com/oauth/userinfo` with the common headers (section 3) and
  `Authorization: Bearer <access token>` ([DEP] `Nexus.ts getUserInfo`), run in parallel with a GraphQL
  `preferences` query selecting `adult` and `adultBlurImages` (no cache); result
  `{ ...userinfo, preferences }` ([DEP] `Nexus.ts getUserInfo/getPreferences`).
* userinfo response fields (`NI/util.ts:108-116`; [DEP] `types.ts IUserInfo`):
  `sub` (string user id), `name`, `email`, `avatar` (URL), `group_id`, `membership_roles: string[]`,
  `premium_expiry` (number).
* Mapping to Vortex user info (`NI/util.ts:1827-1840`): `userId = parseInt(sub)`, `name`, `email`,
  `profileUrl = avatar`, flags from roles, plus preference fields.
* Membership (`NI/util.ts:1808-1825`): `isPremium = membership_roles.includes("premium")`,
  `isSupporter = includes("supporter")`, `isLifetime = includes("lifetimepremium")`. The same derivation
  is applied to the JWT's `user.membership_roles` (`NI/util.ts:1873, 2009`).
* Selector: `isPremium(state) = persistent.nexus.userInfo.isPremium` (`NI/selectors.ts:25-30`).
* Membership refresh policy (`NI/membership.ts`): debounce 3 s (`:16`), failure cooldown 30 s (`:19`),
  success / rate-limited cooldown `REVALIDATION_FREQUENCY = 5 min` (`:36-38`, `NI/constants.ts:17`),
  in-flight sharing (`:72-77`). `ensureFreshMembership` runs before `getCollectionGraph`,
  `getCollectionDownloadLink`, `getModInfo`, `getFileInfo` calls (`NI/index.tsx:165-170, 217-303`).
  The link `nxm://premium` schedules a refresh (`NI/nxmProtocol.ts:215-218`). The free-user dialog
  re-reads user info when the window regains focus (`NI/views/FreeUserDLDialog.tsx:115-116`).

### 2.7 Legacy personal API key (deprecated, still in code)

* Header: `APIKEY: <key>` ([DEP] `Nexus.ts setKey`: `this.mBaseData.headers.APIKEY = apiKey`). The v3
  client sends lowercase `apikey` (`packages/nexus-api-v3/src/client.ts:36-50`; OpenAPI security scheme
  `ApiKeyAuth` header `apikey`, keys from `https://www.nexusmods.com/settings/api-keys`,
  `openapi.yaml:2352-2370`). HTTP header names are case-insensitive.
* Validation: `GET https://api.nexusmods.com/v1/users/validate` ([DEP] `Nexus.ts validateKey`;
  `validateKey` skips the client quota). Response (`IValidateKeyResponse`, [DEP] `types.ts`):
  `user_id, key, name, is_premium, is_supporter, email, profile_url`.
* Vortex's `updateKey` (`NI/util.ts:2061-2151`) maps 401 to "Login was refused, please review your API
  key." It is not called at startup (2.1). The old "manage API key" page URL is
  `https://www.nexusmods.com/users/myaccount?tab=api+access` (`NI/views/LoginDialog.tsx:29`).
* Legacy SSO page `https://www.nexusmods.com/sso?application=vortex&id=<loginId>` is still referenced
  for display only (`NI/util/sso.ts:3-5`); the websocket SSO flow itself is not present.
* Recommendation for the rewrite: implement OAuth only; API key optional.

---

## 3. HTTP headers

### 3.1 Every REST v1 / GraphQL v2 / userinfo request (made via `@nexusmods/nexus-api`)

Default headers built in the client constructor ([DEP] `Nexus.ts constructor`):

| Header | Value |
|---|---|
| `Content-Type` | `application/json` (sent on GETs too) |
| `Protocol-Version` | `1.7.3` (= nexus-api package version with any `-suffix` removed, [DEP] `parameters.ts:35`, `package.json` version `1.7.3`) |
| `Application-Name` | `Vortex` (`NI/index.tsx:1029`: `new Nexus("Vortex", getApplication().version, <default game domain>, 30000)`) |
| `Application-Version` | Vortex app version string (`getApplication().version`, `NI/index.tsx:1029`) |
| `User-Agent` | `NexusApiClient/1.7.3 (<os.type()> <os.release()>; <process.arch>)`, e.g. `NexusApiClient/1.7.3 (Windows_NT 10.0.26100; x64)` |
| `Authorization` | `Bearer <OAuth access token>` (per request, [DEP] `Nexus.ts request()/args()`) |
| `APIKEY` | only in legacy API-key mode ([DEP] `Nexus.ts setKey`; removed when undefined, `restGet`) |

* Request timeout: 30000 ms (`NI/index.tsx:1029`; [DEP] `DEFAULT_TIMEOUT_MS = 30000`, `parameters.ts:11`).
* Cookies: the client extracts a `jwt_fingerprint` cookie from responses ([DEP] `Nexus.ts handleRestResult`);
  usage beyond that: not found in source.
* `restGet` requires an `application/json` response content type ([DEP] `Nexus.ts restGet`).

### 3.2 Other in-tree request header sets

* Category fetch: `GET https://api.nexusmods.com/v1/games/{domain}.json` with `Accept: application/json`,
  `Application-Name: Vortex`, `Application-Version: <version>`, `Authorization: Bearer <token>`
  (`src/renderer/src/extensions/category_management/util/getCategoriesFromNexusMods.ts:7-21`). Shows the
  server accepts the `.json` suffix; [DEP] never appends `.json` ([DEP] `Nexus.ts`, no `.json` literal).
* v3 client: `User-Agent: Vortex/<version>` (`NI/util/nexusV3Client.ts:81`), `Authorization: Bearer`
  or `apikey` (`packages/nexus-api-v3/src/client.ts:36-50`), optional `Application-Name` /
  `Application-Version` (`openapi.yaml:310-422`).
* CDN file downloads: see 7.5 (no auth headers).

---

## 4. Endpoints

`{gameId}` below is the **Nexus game domain** (for Cyberpunk 2077: `cyberpunk2077`). Vortex game ids are
mapped to domains by `nexusGameId()` (`NI/util/convertGameId.ts:20-58`; e.g. `skyrimse` →
`skyrimspecialedition`; Cyberpunk needs no mapping – the same id `cyberpunk2077` is used on both sides,
e.g. `src/renderer/src/extensions/extension_manager/extensionInfo.test.ts:29`). The client's default
`{gameId}` is set from the active game (`NI/index.tsx:1029, 1143-1145`; [DEP] `setGame`).
Path templating is `string-template` substitution; there is **no** URL-encoding of `key`/`expires`
([DEP] `Nexus.ts restGet/getDownloadURLs`).

### 4.1 REST v1 endpoints (all `GET`, base `https://api.nexusmods.com/v1`)

| Purpose | Path ([DEP] `Nexus.ts`) | Vortex caller |
|---|---|---|
| Validate API key | `/users/validate` | legacy only (2.7) |
| Games list | `/games` | — (Vortex uses games.json, 4.6) |
| Game info | `/games/{gameId}` | — |
| Mod info | `/games/{gameId}/mods/{modId}` | `onChangeDownloads` enrichment (7.9), version checks |
| Mod file list | `/games/{gameId}/mods/{modId}/files` | free-user "skip" update chain (`NI/nxmProtocol.ts:425-437`), `onGetModFiles` (`NI/eventHandlers.ts:846-863`) |
| File info | `/games/{gameId}/mods/{modId}/files/{fileId}` | enrichment (7.9) |
| **Download link** | `/games/{gameId}/mods/{modId}/files/{fileId}/download_link` + optional query (4.2) | `NI/nxmProtocol.ts:513-525` |
| MD5 search | `/games/{gameId}/mods/md5_search/{hash}` | exposed via proxy (`NI/index.tsx:195, 248-259`); no production caller found in tree (4.7) |
| Recently updated | `/games/{gameId}/mods/updated?period={period}` | update checks (not in scope) |

Response shapes ([DEP] `src/types.ts`):

* **IModInfo** (`/mods/{modId}`): `mod_id, game_id, domain_name, category_id, contains_adult_content,
  name?, summary?, description?, version, author, user{...}, uploaded_by, uploaded_users_profile_url,
  status, available, picture_url?, created_timestamp, created_time, updated_timestamp, updated_time,
  allow_rating, endorsement_count, mod_downloads, mod_unique_downloads, endorsement?{endorse_status,
  timestamp, version}, requirements?`.
* **IFileInfo** (`/files/{fileId}` and entries of `files`): `file_id, category_id, category_name,
  changelog_html, content_preview_link, name, description, version, size, size_kb, file_name,
  uploaded_timestamp, uploaded_time, mod_version, external_virus_scan_url, is_primary`.
* **IModFiles** (`/files`): `{ files: IFileInfo[], file_updates: IFileUpdate[] }`, where
  `IFileUpdate = { new_file_id, new_file_name, old_file_id, old_file_name, uploaded_time,
  uploaded_timestamp }`.
* **IMD5Result[]**: `{ mod: IModInfoEx, file_details: IFileInfo }`.
* **IDownloadURL[]** (download_link): `{ URI, name, short_name }`.

### 4.2 `download_link` (the core call)

`GET https://api.nexusmods.com/v1/games/{gameId}/mods/{modId}/files/{fileId}/download_link[?query]`
([DEP] `Nexus.ts getDownloadURLs`; Vortex call `nexus.getDownloadURLs(modId, fileId, key, expires,
pageId, source)` at `NI/nxmProtocol.ts:513-525`).

Query string construction ([DEP]): a list is built and joined as `?` + `&`-joined:
1. if **both** `key` and `expires` are defined: `key={key}`, `expires={expires}` (values inserted raw);
2. if `source.placement` defined: `placement=<encodeURIComponent(placement)>`;
3. if `source.position` defined: `position=<position>`.
No query → bare path.

* Premium users (and files with `directDownloadEnabled`, and the `site` pseudo-game): call **without**
  key/expires.
* Free users: must pass the `key` and `expires` values taken from the nxm link the website generated
  for this file (section 6). The server returns 403 for a keyless request from a non-premium account
  (stated in code comment `NI/nxmProtocol.ts:340-352`; v3 OpenAPI: missing pair 403, invalid key 400,
  expired 410, `openapi.yaml:310-422`).
* Known error text: `"Provided key and expire time isn't correct for this user/file."` → Vortex tells
  the user the link was created for a different account (`NI/util.ts:866-887`).
* Response: JSON array of `{ URI, name, short_name }` – one entry per CDN location; (v3 OpenAPI says
  "user's preferred CDN location first" and links expire after four hours, `openapi.yaml:3505-3535,
  310-422`; v1 ordering/expiry: not found in source).
* **Vortex uses only `urls[0]`** (`src/renderer/src/IPCDownloadAdapter.ts:1150`); there is no mirror
  fallback or CDN selection logic.
* Vortex caches resolved URL lists for 5 minutes keyed `mod_{modId}_{fileId}_{domain}` (or
  `collection_{slug}_{revisionNumber|"latest"}`), and clears the whole cache when premium status changes
  (`NI/nxmProtocol.ts:47, 101-103, 132-142, 472-511`).

### 4.3 Collection archive download link

1. GraphQL `collectionRevision` (4.5) to get `downloadLink` (a server-relative path) – Vortex never
   builds this path itself.
2. `GET https://api.nexusmods.com` + `downloadLink` (string concatenation with [DEP] `BASE_URL`, i.e.
   **without** `/v1` prefix added; the path returned by the server is used as-is) with the common
   headers ([DEP] `Nexus.ts getCollectionDownloadLink`).
3. Response: object; Vortex uses `res.download_links ?? [res.download_link]`, each an
   `IDownloadURL {URI, name, short_name}` ([DEP]). A repo helper script reads it the same way:
   `links.download_links ?? links`, then `[0].URI`; the archive is a `.7z` containing `collection.json`
   (`.claude/skills/_shared/scripts/collection-manifest.mjs:101-108`).
4. The exact format of `downloadLink` and whether free users get a different response: not found in
   source. Collections are downloadable by free users without the website round trip
   (`NI/nxmProtocol.ts:78-85`: only `type === "mod"` needs an authorised link).

### 4.4 GraphQL v2 transport

* `POST https://api.nexusmods.com/v2/graphql`, JSON body `{ "query": "<text>", "variables": {...} }`,
  common headers + Bearer ([DEP] `Nexus.ts requestGraph`).
* Response: `res.data[<root>]` on success; otherwise an error is built from `res.errors`
  ([DEP] `requestGraph/genError`). Error `code`s Vortex checks: `NOT_FOUND`,
  `COLLECTION_REVISION_DISCARDED`, `COLLECTION_UNDER_MODERATION` (`NI/eventHandlers.ts:724-775`;
  `NI/util.ts:481-487`).
* Query text generation ([DEP] `makeQuery/makeParameters/makeFilter/makeQueryImpl`):
  `query <root>(<$name: Type[!], ...>) { <root>(<name: $name, ...>) { <selection> } }`. Selection
  objects become field lists: `true` → bare field name, nested object → `field { ... }`, keys set to
  `false` or starting with `$` are skipped. Variable type gets `!` when `optional: false`. Whitespace
  differs from below; semantics are identical.
* Batching: `modFilesByUid` splits uid lists into chunks of `MAX_BATCH_SIZE = 500`
  ([DEP] `parameters.ts:48`).
* Each GraphQL call first awaits the client quota (section 8).

### 4.5 GraphQL queries Vortex issues in this slice

**(a) File + mod info by UID** – `getInfoGraphQL` (`NI/util.ts:532-626`), cached 10 min per
`{domain}_{modId}_{fileId}`. Variables: `{ "uids": ["<fileUID>"] }` (UID: 4.6).

```graphql
query modFilesByUid($uids: [ID!]!) {
  modFilesByUid(uids: $uids) {
    nodes {
      categoryId count date description fileId
      mod {
        author category directDownloadEnabled
        game { id domainName }
        gameId id
        modCategory { id name }
        name pictureUrl status uid
      }
      modId name primary size uid uri version
    }
  }
}
```

(root/params: [DEP] `Nexus.ts modFilesByUid` – root `modFilesByUid`, param `uids: {type: '[ID!]',
optional: false}`, selection wrapped as `{ nodes: query }`; fields: `NI/util.ts:547-579`).

Mapping used by Vortex (`NI/util.ts:629-695`):
* `file_id = fileId`, `name`, `version`, `category_id = categoryId || 1`, `category_name = mod.category`,
  `is_primary = (primary === fileId)`, `size = sizeInBytes ?? size` (only `size` is queried; its unit
  is not stated in source), `file_name = uri` (comment: "CDN storage path"), `description`.
* `mod_id`, `name`, `version`, `author`, `game_id = mod.gameId || mod.game.id`,
  `domain_name = mod.game.domainName`, `status` (default `"published"`), `uid`,
  `direct_download_enabled = mod.directDownloadEnabled`.
* Empty result → error `File not found on Nexus: game "<domain>", mod <m>, file <f>`.

**(b) Collection revision, minimal (used when resolving a collection nxm link for download)** –
`NI/nxmProtocol.ts:38-45, 527-555`:

```graphql
query collectionRevision($slug: String!, $viewAdultContent: Boolean, $revision: Int!) {
  collectionRevision(slug: $slug, viewAdultContent: $viewAdultContent, revision: $revision) {
    id revisionNumber downloadLink collection { id }
  }
}
```

Variables: `{ "slug": "<slug>", "viewAdultContent": true, "revision": <n> }`. `revision` (and its
`$revision` declaration) is **omitted** when the revision number is falsy (Vortex passes `undefined`
for `latest`/-1; note `0` is also omitted) – then the server picks the revision (which one: not found
in source; presumably latest published). `viewAdultContent` defaults to `true` ([DEP] `Nexus.ts
getCollectionRevisionGraph`).

**(c) Collection revision, full** – `startDownloadCollection` (`NI/util.ts:418-495`) uses
`FULL_REVISION_INFO` (`NI/util/graphQueries.ts:8-115`) with the same root/variables. Selection:
`id revisionNumber adultContent collectionChangelog{createdAt description id} createdAt updatedAt
downloadLink fileSize gameVersions{id reference} rating{average total} metadata{ratingValue} status
modFiles{ file{ mod{ adultContent author category modCategory{id name} name pictureUrl status summary
uploader{name avatar memberId} version } modId fileId size name version description uri
game{domainName} owner{name avatar memberId} } }
collection{ id slug name endorsements user{name avatar memberId} game{domainName} createdAt updatedAt
tileImage{url} latestPublishedRevision{id revisionNumber} description summary forumTopic{postsCount}
commentLink overallRating overallRatingCount viewerIsBlocked permissions{global key} recentRating
recentRatingCount }`.

**(d) Free-user dialog file card** – `NI/views/FreeUserDLDialog.tsx:37-55`: `modFilesByUid` with
`modId mod{summary name pictureUrl uploader{name avatar}} game{domainName} name owner{memberId}`.

**(e) Preferences** – part of getUserInfo (2.6): root `preferences`, fields `adult adultBlurImages`.

### 4.6 Game list and UIDs

* `games.json` (`https://data.nexusmods.com/file/nexus-data/games.json`) is fetched with the client's
  JSON helper, sorted by `name`, cached at `<temp>/nexus_gamelist.json` (`NI/util.ts:99, 2162-2194`),
  where `<temp>` = `<userData>/temp` (`MAIN/Application.ts:155`). Entry fields ([DEP] `IGameListEntry`):
  `id (number), domain_name, name, name_lower, forum_url, nexusmods_url, genre, mods, file_count,
  downloads, approved_date, collections`. Vortex uses `id`, `domain_name`, `name`
  (`NI/util.ts:2204-2214`).
* File UID = `((BigInt(numericGameId) << 32n) | BigInt(fileId)).toString()` (decimal string), where
  `numericGameId` is looked up in games.json by `domain_name` (`NI/util/UIDs.ts:10-50`). Mod UID is
  built the same way from modId (`UIDs.ts:68-84`); `decodeUID` reverses it (`UIDs.ts:131-138`).
  Cyberpunk 2077's numeric id is `3333` in a test fixture
  (`src/renderer/src/extensions/extension_manager/extensionInfo.test.ts:29`); production code reads it
  from games.json.
* If the UID can't be built (game missing from games.json) the lookup fails (`NI/util.ts:592-598`);
  Vortex awaits the games list before building UIDs (`NI/util.ts:583`).

### 4.7 MD5

* Endpoint exists: `GET /v1/games/{gameId}/mods/md5_search/{hash}` ([DEP] `getFileByMD5`; a 422 maps to
  `ParameterInvalid`). Vortex wraps it to map `skyrimse`→`skyrimspecialedition`
  (`NI/index.tsx:248-259`) but no production call site was found in the tree.
* Reverse lookups go through the external `modmeta-db` library with a meta server
  `{ id: "nexus_api", url: "https://api.nexusmods.com", cacheDurationSec: 86400 }`
  (`NI/index.tsx:1163-1167`; `src/renderer/src/ExtensionManager.ts:1704-1740`, DB at
  `<userData>/metadb`). The requests modmeta-db makes: not found in source (separate package).
* Vortex computes the archive's MD5 itself after download (7.8).

### 4.8 REST v3 (present, not on the production path)

`GET /v3/games/{game_domain}/mod-file-versions/{game_scoped_id}/download-link?key=&expires=&collection_id=`
(`packages/nexus-api-v3/src/client.ts:245-271`; spec `openapi.yaml:310-422`; response
`ModFileVersionDownloadLinks { links: [{name, short_name, url}], expires_at }`, `:3505-3535`). Only used
by `mutations/mod_file_download_link/modFileDownloadLink.mutation.ts:24-32`, which is referenced only by
its test. The rewrite should use v1 `download_link` to match Vortex.

### 4.9 Error mapping relevant to downloads

* 429 → `RateLimitError` ([DEP] `handleRestResult`, `restGet`); Vortex shows notification id
  `nexus-rate-limited` for 10 s (`NI/rateLimit.ts:17-35`).
* 202 → `TimeoutError("Not processed in time")`; 521 or body `Bad Gateway` → "API currently offline";
  HTML body → "API currently not reachable"; other non-2xx → `NexusError` with the JSON `message` or
  `error` field ([DEP] `handleRestResult`).
* In the download resolver, a final 401 becomes `ProcessCanceled("You are not logged in to Nexus
  Mods!")` (`NI/nxmProtocol.ts:558-587`).
* While the network is marked disconnected, all API calls reject with `ProcessCanceled`
  (`NI/index.tsx:217-303`).
* Every API request/response is appended to `<userData>/network.log` (`NI/index.tsx:328-394`,
  `setKey` args redacted); the file is deleted at startup if last modified on a different UTC day
  (`MAIN/extensions/nexusIntegration.ts:16-32`).

---

## 5. nxm:// links

### 5.1 Grammar (`NI/NXMUrl.ts:10-116`)

Parsed with WHATWG `URL`; scheme must be `nxm:` else `DataInvalid` (`:46-48`). `gameId = URL.hostname`
(`:50`).

```
nxm://<gameDomain>/mods/<modId>/files/<fileId>[?query]          -> type "mod"
nxm://<gameDomain>/collections/<slug>/revisions/<n|latest>[?query] -> type "collection"
nxm://oauth/callback?code=<code>&state=<state>                  -> type "oauth"
nxm://premium[...]                                              -> type "premium"
```

* Mod regex (case-insensitive, matched anywhere in the path): `/\/mods\/(\d+)\/files\/(\d+)/i` (`:10`).
* Collection regex: `/\/collections\/(\w+)\/revisions\/(\d+|latest)/i` (`:11`). `latest` →
  `revisionNumber = -1` (`:72-73`). Legacy: if the slug is numeric and shorter than 6 chars it is a
  numeric collection id and the second number is a revision **id** (`:65-69`).
* Anything else → `DataInvalid` (`:83-85`).
* Query parameters (all types; `:86-103`):

| Param | Parsing | Meaning |
|---|---|---|
| `key` | string, empty → undefined | download key issued by the website (free users) |
| `expires` | `parseInt` | unix time the key expires (passed through unchanged) |
| `user_id` | `parseInt` | account the link was generated for; must equal logged-in `userId` or the download is refused with "The link was not created for this account..." (`NI/nxmProtocol.ts:152-161`) |
| `view` | default `"0"`; true if `"true"` (case-insens.) or int > 0 | for `vortex`/`site` links: show the extension page instead of downloading (`NI/util.ts:389-397`) |
| `placement`, `position` | string / int | forwarded to `download_link` as `placement`/`position` (4.2) |
| `source` | string | analytics download source (`SOURCE_PARAM = "source"`, `src/renderer/src/extensions/analytics/mixpanel/download_source/downloadSource.ts:27`) |
| `campaign` | string | read by the free-user dialog (`NI/views/FreeUserDLDialog.tsx:139`) |
| any other | kept in `extraParams` (`getParam`) | — |

* Builders: `nxm://{domain}/mods/{modId}/files/{fileId}` and
  `nxm://{domain}/collections/{slug}/revisions/{revisionNumber}` (`NI/NXMUrl.ts:224-241`);
  reconstruction from a download record (`:261-282`).
* Game id mapping: the host is a Nexus domain; `convertNXMIdReverse` maps it to a Vortex game id and
  `nxmPageId` to the API domain (`NI/util/convertGameId.ts:101-130`). Special id `SITE_ID` (`site`) is
  used for Vortex extensions/tools.
* Example (free user, website-generated):
  `nxm://cyberpunk2077/mods/107/files/12345?key=<opaque>&expires=1765650000&user_id=1234567`
  (values illustrative; parameter names from source).

### 5.2 OS registration

Triggered at startup by `registerFunc(settings.nexus.associateNXM)`; if the setting is unset it is set
to `true` and Vortex registers itself as default (`NI/index.tsx:966-1007, 1096`). A notification
"Vortex will now handle Nexus Download links" is shown only when the default handler actually changed
(`:975-1006`).

**Windows** (`src/renderer/src/util/protocolRegistration/index.ts:31-47`; `MAIN/ipcHandlers.ts:124-199`):
`app.setAsDefaultProtocolClient("nxm", process.execPath, ["-d"])` (dev builds:
`[execPath, [abs(appPath), "-d"]]`). No `--user-data` is baked in (`ipcHandlers.ts:112-135`). The
browser therefore launches `"<Vortex.exe>" -d "nxm://..."`, parsed as `--download <url>`
(`MAIN/cli.ts:11-32, 208-214`). Registry layout written by Electron's implementation (Electron
behaviour, not in Vortex source): `HKCU\Software\Classes\nxm` with a `URL Protocol` value and
`shell\open\command` = `"<exe>" "-d" "%1"`. `isDefaultProtocolClient` / `removeAsDefaultProtocolClient`
are used to check/undo (`ipcHandlers.ts:185-199`).

**Linux** (`src/renderer/src/util/protocolRegistration/linux/{index,nxm,common}.ts`):
* Desktop ids: `com.nexusmods.vortex.desktop` (packaged) / `com.nexusmods.vortex.dev.desktop` (dev).
* Packaged builds ship the desktop entry (`flatpak/com.nexusmods.vortex.desktop`: `Exec=run.sh %u`,
  `MimeType=x-scheme-handler/nxm`; `electron-builder.config.json:45` mime types). `flatpak/run.sh:1-9`
  execs `vortex --download "$@"` only when an argument is present.
* Dev builds write `<XDG_DATA_HOME or ~/.local/share>/applications/<wrapper>` (a shell script
  `exec <exe> <appPath> --download "$@"`, mode 755) and a `.desktop` file containing
  `Type=Application`, `Name=Vortex (dev build)`, `GenericName=Mod Manager`, `NoDisplay=true`,
  `Exec=<wrapper> %u`, `TryExec=<wrapper>`, `MimeType=x-scheme-handler/nxm;` (`linux/nxm.ts:215-252`),
  then run `update-desktop-database <dir>` (`linux/common.ts:59-65`).
* Default handler: `xdg-settings get/set default-url-scheme-handler nxm <desktopId>`; inside Flatpak
  via `flatpak-spawn --host --directory=/ xdg-settings ...` (`linux/common.ts:86-150`;
  `linux/nxm.ts:53-75`). Deregistration is a no-op on Linux.

**macOS**: Electron's `setAsDefaultProtocolClient` is called (same facade), but no `open-url` app
event handler exists in `src/main` (searched), and the electron-builder config has no mac protocol
declaration. How a macOS nxm link reaches the app: not found in source.

### 5.3 Single instance and forwarding

* `app.requestSingleInstanceLock()`; if it fails the process quits (skipped when `VORTEX_E2E=1`)
  (`MAIN/main.ts:339-345`).
* The running instance handles Electron's `second-instance` event:
  `applyArguments(parseCommandline(secondaryArgv, true))` (`MAIN/Application.ts:250-255`). Argument
  re-ordering works around Chromium switch sorting (`MAIN/cli.ts:47-76`).
* `applyArguments` (`MAIN/Application.ts:1243-1282`): no `--download`/`--install` → just show the main
  window. Otherwise, if the main window does not exist yet wait 2 s, then if still missing show
  "Vortex unresponsive"; else `mainWindow.sendExternalURL(url, install = (args.install !== undefined))`,
  which sends IPC `external-url` with args `(url, undefined, install)` to the renderer
  (`MAIN/MainWindow.ts:380-391`).
* Renderer: `startDownloadFromURL` waits for startup to finish, takes the scheme as
  `url.split(":")[0]`, looks up the registered protocol handler and calls `handler(url, install)` – for
  `nxm` that is `NxmProtocol.handleLink`; unknown scheme → info notification "Vortex isn't set up to
  handle this protocol" (`src/renderer/src/renderer.tsx:718-756`;
  `src/renderer/src/ExtensionManager.ts:1585-1587, 1999-2012`).
* First launch with a link: `--download`/`--install` on the initial command line is replayed as
  `start-download-url` (`DM/index.ts:929-947`).
* Rust equivalent: a named mutex / local socket (Windows: named pipe) to detect the primary instance
  and pass argv; the exact Electron mechanism is internal to Electron.

### 5.4 Link dispatch (`NxmProtocol.handleLink`, `NI/nxmProtocol.ts:206-234`)

1. Parse; on parse error show "Invalid URL".
2. `oauth` → `oauthCallback(code, state)` (2.3 step 7).
3. `premium` → schedule membership refresh; stop.
4. `site` game id → if it names an available Vortex extension, install it / show its page
   (`:237-256`); else continue as a normal download.
5. If setting `interface.foregroundDL` → bring window to front.
6. If a parked free-user download is **awaiting** a link with the same `gameId`, `modId`, `fileId`, hand
   this link to it (`deliverAwaitedLink`, `:590-605`) and stop (section 6).
7. Else `startLinkDownload` (`:607-656`): `ensureLoggedIn` (shows login dialog if needed), then
   `startDownload(url)` (`NI/util.ts:370-416`):
   * **mod**: `getInfoGraphQL` (4.5a) → emit `start-download([nxmUrl], modInfo, fileName = fileInfo.name,
     cb, redownload, {allowInstall})` with `modInfo = { game: <vortexGameId>, source: "nexus",
     name: fileInfo.name, referenceTag, nexus: { ids: {gameId: <domain>, modId, fileId}, modInfo,
     fileInfo } }` (`NI/util.ts:758-845`). The nxm URL itself is the download URL; it is resolved in 6/7.
   * **collection**: GraphQL (4.5c) → download link (4.3) → emit `start-download(<CDN https URLs>,
     { game, source: "nexus", name: collection.name, referenceTag, nexus: { ids: {gameId: <domain>,
     collectionId: revision.collectionId, revisionId: revision.id, collectionSlug, revisionNumber},
     revisionInfo } }, fileName = revisionInfo.file_name, cb, undefined, {allowInstall: false})`, then
     emit `did-download-collection(dlId)` which the collections extension uses to start installing
     (`NI/util.ts:418-495`). (Quirk: `collectionId` is read from a field the query doesn't select, so it
     is likely undefined; `file_name` is not selected either.)
   * After success the record gets `modInfo.source="nexus"` and collection ids from the URL
     (`NI/nxmProtocol.ts:628-641`); `install` flag → `start-install-download` for mods only
     (`:648-655`).
   * Error `NOT_FOUND` for a collection → "The collection was not found. This usually happens when you
     try to download an unpublished collection." (`NI/util.ts:481-487`).

Collection members are downloaded by the collections extension through event `nexus-download` →
`downloadFile` (`NI/eventHandlers.ts:363-434, 549-598`): it builds a **keyless** `nxm://` mod URL,
reuses an existing finished download with the same game+modId+fileId whose file still exists, else
calls `startDownload(url, redownload = fileName ? "replace" : "never", ...)`. For a non-premium user it
first force-refreshes membership and then rejects with `ProcessCanceled("Only available to premium
users")` (`:374-385`) – i.e. that event path is premium-only; free users get dependencies through the
nxm resolve path in section 6.

---

## 6. Free vs premium downloads

Resolution of an `nxm://` download URL happens in `NxmProtocol.resolve` (`NI/nxmProtocol.ts:149-182`),
called by the download manager when a download starts (7.1):

1. If the URL has `user_id` and it differs from the logged-in user's id → error, stop.
2. `needsAuthorisedLink(url)` = `type == "mod" && gameId != "site" && key === undefined` (`:83-85`).
   `canDownloadInApp` = `!needsAuthorisedLink || (isPremium && env FORCE_FREE_DOWNLOADS != "yes")`
   (`:324-332`).
3. If `canDownloadInApp` → API download (`download_link`, with key/expires if present; collections via
   4.3). If that fails with HTTP 403 on a keyless link, re-read membership; if the user is no longer
   premium, fall back to the website flow (`:166-175, 353-363`).
4. Else if the mod has `directDownloadEnabled` (4.5a; lookup failure counts as "no") → API download
   without key (`:177-203`).
5. Else **website flow** (`#websiteDownload`, `:398-418`): park the download in an in-memory queue and
   append the nxm URL to `session.nexus.freeUserDLQueue` (deduplicated, `NI/reducers/session.ts:67-72`).

Website flow, as experienced by a free user installing a collection:

* The "Download mod" dialog (`NI/views/FreeUserDLDialog.tsx`) is shown while the queue is non-empty and
  the user is not premium (`:113`). It shows the first queued URL's file (GraphQL 4.5d) and position
  `n/total` in the collection session (`:118-124`). Buttons:
  * **Download** (`onDownload`, `NI/nxmProtocol.ts:262-272`): mark the entry `awaitingLink = true` and
    open `https://www.nexusmods.com/{domain}/mods/{modId}?tab=files&file_id={fileId}&nmm=1` in the
    browser (`NI/util/nexus_urls/nexusUrls.ts:28-32`).
  * **Skip mod** (`onSkip`, `:274-280, 439-469`): fetch `/files` to compute the whole file-update chain
    (`:425-437`), mark the collection member skipped with all chain file ids/names, reject the download
    with `UserCanceled(true)`.
  * **Cancel install** (`onCancel`, `:283-304`): reject **all** queued downloads with
    `UserCanceled(false)` and emit `pause-collection(gameId, collectionId, "free-user-cancel")`.
  * **Go Premium**: opens the premium page (`:197-207`); if premium appears (focus re-read), all queued
    entries that can now go through the API are re-resolved (`onRetry`, `:311-320`;
    `FreeUserDLDialog.tsx:126-131`).
* On the website the user clicks the file's download ("Mod Manager Download" / slow download). The site
  then opens an `nxm://<domain>/mods/<modId>/files/<fileId>?key=...&expires=...&user_id=...` link (the
  website behaviour itself is not in source; the parameter names are from `NI/NXMUrl.ts:86-90`).
* The OS passes the link to Vortex (5.2/5.3); `handleLink` → `deliverAwaitedLink` finds the entry
  awaiting that `gameId/modId/fileId` and re-runs `resolve(linkWithKey)`, which now has a `key`, so it
  goes to `download_link?key=..&expires=..` and the parked download continues (`:590-605`).
* There is **no timeout** for this wait: main's `download:start` invokes the renderer resolve callback
  with timeout `0` because "free users must click through the website serially at their own pace
  (~10-13s each)" (`MAIN/downloading/ipc.ts:44-55`). Downloads are resolved one dialog at a time.
* An nxm link that arrives without a matching awaiting entry starts a new download normally.

Premium-only behaviours:
* Parallel download setting (1–10 "Download Threads") is enabled in the UI only for premium; for free
  users the UI shows 1 (`DM/views/Settings.tsx:224-243, 846`). The value sent to the download manager is
  the raw setting; no further enforcement found (`src/renderer/src/IPCDownloadAdapter.ts:264-282`).
* Download speed caps for free users are server-side; not in source.

---

## 7. Download manager

### 7.1 Pipeline

Renderer `IPCDownloadAdapter` (`src/renderer/src/IPCDownloadAdapter.ts`) ↔ IPC ↔ main-process
`DownloadManager` (`MAIN/downloading/manager.ts`, `downloader.ts`). Entry is the `start-download`
event with args `[urls: string[], modInfo, fileName?, callback?(err, id), redownload?:
"never"|"ask"|"replace"|"always", {allowInstall?: boolean|"force"}]` (`IPCDownloadAdapter.ts:1192-1205`;
`DM/types/IDownload.ts:5`).

`#handleStartDownload` (`IPCDownloadAdapter.ts:599-739`):
1. Only `urls[0]` is used ("TODO: decide how to handle multiple URL inputs", `:607-608`). A URL may
   carry a referer encoded as `url<referer` (`:79-87`).
2. Target folder: `downloadPathForGame(state, gameId)` with `gameId` = internal id of
   `modInfo.game ?? activeGame`; created recursively (`:745-754`). Compatible game ids are recorded.
3. Duplicate check unless `redownload === "always"` (`:624-666`): `#findExistingArchive` (`:337-364`)
   finds a *finished* record with the same `nexus.ids.modId`+`fileId` in the same folder whose file
   exists, else a file named like the caller's `fileName` hint. Default `redownload` is `"never"`.
   * `"never"` (or `"ask"` answered "Use existing"): callback gets `AlreadyDownloaded(fileName,
     downloadId)` and nothing is downloaded. An untracked file is adopted as a new local record first.
   * `"replace"`: download again (the old record is replaced at completion, 7.3).
4. Temp file name `__vortex_tmp_<collationId padded to 8 digits>` in the game's download folder
   (`:677-682`; `DM/util/downloadNames.ts:8`).
5. IPC `download:start(dest, collationId)`. Main immediately calls back the renderer
   `download:resolve(collationId)` **with no timeout** and only then queues the transfer
   (`MAIN/downloading/ipc.ts:44-64`). The renderer resolves (`IPCDownloadAdapter.ts:1116-1162`):
   * scheme has a registered protocol handler (`nxm`) → `handler(url)` = `NxmProtocol.resolve`
     (section 6) → `{ probeEndpoint: { url: resolved.urls[0] } }`; the resolver's `meta`
     (`{source:"nexus", nexus:{ids}}`, plus `downloadSource`) is flattened into `modInfo` (`:720-734`).
   * `http`/`https` → the URL itself, with `Referer` header if one was encoded.
6. Record created: `initDownload(id, urls, modInfo, gameIds)`, `localPath = tempName`, display name,
   `pausable = true` (`:706-718`). The download id is a random UUID from main
   (`MAIN/downloading/manager.ts:216`).

### 7.2 Folder layout

* Setting `settings.downloads.path`, default `{USERDATA}/downloads` (`DM/reducers/settings.ts:11-21`).
  Placeholders `{userdata}`, `{username}` (case-insensitive); relative paths resolve against userData;
  per-game folder = `<base>/<vortexGameId>` → for Cyberpunk `<userData>/downloads/cyberpunk2077`
  (`DM/util/getDownloadPath.ts:15-40`). Flat directory per game (`DM/types/IDownload.ts:134-142`).
* A marker file `__vortex_downloads_folder` containing JSON `{ "instance": <instanceId> }` tags the
  base folder (`DM/util/downloadDirectory.ts:17-28`).
* `<userData>` is Electron's userData path (overridable by `--user-data` / multi-user mode,
  `MAIN/Application.ts:1015-1019`); its concrete default directory name: not traced.

### 7.3 File naming and collisions (`IPCDownloadAdapter.ts:487-570`)

On completion:
1. `finalName = wireState.fileName ?? fileNameHint ?? tempName` (`:499-501`). `wireState.fileName` is
   set by the HEAD probe: `Content-Disposition` `filename*=` (RFC 5987, `decodeURIComponent`) else
   `filename=`, else the **decoded basename of the URL path** (`MAIN/downloading/downloader.ts:335-336,
   546-570`). Because the CDN URL basename is nearly always present, the caller's hint (for Nexus: the
   file's display name) is effectively only a fallback.
2. If another download **record** already tracks `<folder>/<finalName>` (`:503-534`):
   * effective redownload `"always"` (also the default when no active entry) → pick a free name:
     if `name.ext` exists on disk use `<base>.<Date.now()>.<ext>` (`DM/util/downloadNames.ts:56-67`);
   * `"never"`/`"ask"` → delete the temp file, drop the new record, settle the request on the existing
     record (reuse);
   * `"replace"` → the new file replaces the archive and finishes under the existing record's id.
3. `rename(temp, final)`; on failure keep the temp name (logged). If the name is taken on disk by an
   untracked file, `rename` replaces it (no collision check in that case; Node `fs.rename` semantics).
4. MD5 (7.8), mark `finished`, emit `did-finish-download`, invoke callback, then auto-install if
   `allowInstall === true/"force"`, or `allowInstall !== false` and (`settings.automation.install` or
   `modInfo.startedAsUpdate`) (`:575-597`).

### 7.4 Transfer algorithm (`MAIN/downloading/downloader.ts`)

1. If a checkpoint exists but the file is missing (ENOENT) → drop the checkpoint, start fresh
   (`:86-99`).
2. **HEAD probe** of the resolved URL (with retries, 7.6) sending `If-Match: <etag>` when resuming with a
   strong ETag (`:110-127, 300-339, 497-514`):
   * `Content-Type` starting with `text/html` → error kind `download:is-html` (Nexus/CDN returned a page).
   * `size = Content-Length` (int ≥ 0), `acceptsRanges = (Accept-Ranges === "bytes")`, `etag = ETag`.
   * If resuming and the server's ETag differs from the stored one → `http:protocol-violation`.
3. **Chunking**: only if `acceptsRanges && size`. Chunker = `staticChunker(numChunks = 4, minFileSize =
   10 MiB)`: files < 10 MiB → not chunked; else 4 chunks of `ceil(size/4)` bytes, ranges inclusive
   `[i*c, min(i*c+c-1, size-1)]` (`src/shared/src/types/download.ts:23-51`; default chunker
   `MAIN/downloading/manager.ts:202`).
4. Open dest with `r+` when resuming, else `w+` (create/truncate) (`:148-157`). When resuming and the
   size is known, truncate the file to `size` (`:159-165`).
5. **Chunked**: chunks not fully covered by the checkpoint's completed ranges are downloaded with
   concurrency **4** (`defaultChunkConcurrency`, `:31, 168-213`), each a `GET` with
   `Range: bytes=<start>-<end>` and `If-Match: <strong etag>`; a retried chunk requests only the part not
   yet written (`:466-495`). Each chunk writes at its absolute offset.
6. **Non-chunked**: single `GET`; if resuming and ranges are accepted, `Range: bytes=<pos>-<size-1>`
   where `pos` = end of the contiguous completed prefix + 1 (`:215-283`). Each retry restarts at that
   baseline.
7. Streaming: data is buffered and written in ~1 MiB blocks (`WRITE_BATCH_BYTES`, `:36, 405-455`). If
   the server sends more bytes than the requested range → `http:protocol-violation` (`:435-443`).
8. Bandwidth limit: a token bucket of `bytesPerSecond` tokens/second shared by all downloads; each
   received buffer consumes its length in tokens before being queued for write (`:368-381, 445-447`;
   `MAIN/downloading/manager.ts:89-96, 140-151`).
9. No checksum/length verification of the completed file beyond the range overflow check; the MD5 is
   only recorded.

### 7.5 Request headers to the CDN

Only `Range`, `If-Match` (strong ETag only; `W/` weak tags never used), plus `Referer` for direct
http(s) URLs with an encoded referer (`downloader.ts:497-514`; `IPCDownloadAdapter.ts:1125-1158`).
`User-Agent`: the manager is constructed as `new DownloadManager({ concurrency: 1 })` with no
`userAgent` and no cookie jar (`MAIN/main.ts:317`), so the header is whatever the `got` library sends
when given `undefined` (`downloader.ts:54-64`) – exact value not found in source. No Nexus auth header is
sent to the CDN (the signed URL from `download_link` is self-contained).

### 7.6 Timeouts and retries

* Timeouts (`MAIN/downloading/manager.ts:48-52`; mapping to got in `MAIN/transfer/timeouts.ts:15-25`):
  DNS lookup 5 s, connect 30 s, stall (no data) 15 s.
* got's own retry is disabled (`retry.limit = 0`, `downloader.ts:59`); Vortex retries via
  `withRetry` with `defaultRetryStrategy` (`MAIN/transfer/retry.ts:85-101`): max **3 retries**,
  delay `min(1000 ms * 2^(attempt-1) + jitter, 30000 ms)`, jitter = random integer in [-100, +99] ms.
* Retryable network codes (`retry.ts:24-65`): `ETIMEDOUT, ECONNRESET, ECONNREFUSED, EPIPE,
  ENETUNREACH, ECONNABORTED, ECANCELED, EAI_AGAIN, ENOTFOUND, ERR_HTTP_CONTENT_LENGTH_MISMATCH,
  ERR_READING_RESPONSE_STREAM`. Retryable HTTP statuses (`:67-80`): `408, 429, 500, 502, 503, 504`.
  Certain error kinds are never retried (`:8-21`).
* Retries apply to the HEAD probe and to each chunk / the single stream. There is no re-resolution of
  the nxm link (no fresh `download_link`) on CDN errors such as 403/410 for an expired URL.
* `MAIN/downloading/ipc.ts:38-40` declares a 45 s callback timeout constant, but the
  `download:resolve` callback is invoked with timeout `0` (none) (`:50-55`).

### 7.7 Concurrency, pause, resume, restart

* Concurrent downloads: a `PQueue` with `concurrency = settings.downloads.maxParallelDownloads`
  (default **1**; UI range 1–10), synced on every settings change; bandwidth `maxBandwidth` (default 0 =
  unlimited) (`IPCDownloadAdapter.ts:258-282`; `DM/reducers/settings.ts:11-21`;
  `MAIN/downloading/manager.ts:131-152`). In-flight downloads are not affected by changes.
  (Legacy settings `minChunkSize` 1 MiB / `maxChunks` 10 exist but the new manager does not use them.)
* Note the order: resolution (incl. the free-user website wait) happens *before* the transfer enters
  the queue (`MAIN/downloading/ipc.ts:44-58`).
* **Pause** (`IPCDownloadAdapter.ts:857-882`): main aborts the transfer and returns a checkpoint
  `{ downloadId, resource: <resolved CDN URL string>, dest, completedRanges, etag }`
  (`MAIN/downloading/ipc.ts:70-85`); stored at `persistent.downloads.checkpoints[id]`, record state
  `paused`.
  * Chunked: `completedRanges` = only **fully** written chunks (partial chunk progress is lost).
  * Non-chunked: `[{start: 0, end: bytesWritten}]` (`MAIN/downloading/manager.ts:269-291`). Combined
    with the resume formula `pos = end + 1` this skips one byte (`end` should be `bytesWritten-1`) –
    apparent off-by-one in source; do not replicate.
* **Resume** with a checkpoint: same CDN URL, `staticChunker()`, the probe sends `If-Match`
  (`MAIN/downloading/ipc.ts:87-105`; `IPCDownloadAdapter.ts:884-914`). The CDN URL is not refreshed, so
  resume after URL expiry fails.
* **Restore** without a usable checkpoint (`IPCDownloadAdapter.ts:916-996`): delete the partial file and
  checkpoint, re-run the whole start/resolve flow from `download.urls[0]` (the original nxm URL – which
  for free users still carries the old key/expires) or a URL reconstructed from `nexus.ids`, under the
  same download id.
* **App start** (`IPCDownloadAdapter.ts:264-317`): records in state `init`/`started` with a checkpoint
  are auto-resumed; without a checkpoint the record and partial file are discarded.
* Cancel aborts via `AbortController` (`MAIN/downloading/manager.ts:260-267`).
* Progress is polled from main every 200 ms (`IPCDownloadAdapter.ts:179, 998-1114`).

### 7.8 Per-download metadata (`DM/types/IDownload.ts:107-219`, persisted at `persistent.downloads.files[id]`)

`id`, `state` (`init|started|paused|finalizing|finished|failed|redirect`), `failCause{htmlFile?,
message?}`, `urls` (as passed to start-download: the nxm URL for mods, CDN URLs for the collection
archive), `localPath` (file name relative to the game's download folder), `game[]` (compatible
Vortex game ids), `modInfo` (see below), `installed?{gameId, modId}`, `fileMD5`, `startTime`,
`fileTime`, `size`, `received`, `verified`, `pausable`, `pauseCount`.

`modInfo` for a Nexus mod file: `{ game, source: "nexus", name, referenceTag?, downloadSource?,
nexus: { ids: {gameId: <domain>, modId, fileId}, modInfo: <IModInfo>, fileInfo: <IFileInfo> } }`;
for a collection archive: `nexus.ids = {gameId, collectionId, revisionId, collectionSlug,
revisionNumber}` plus `revisionInfo` (`NI/util.ts:418-495, 758-797`; `DM/types/IDownload.ts:61-99`).

**MD5**: computed once, **after** the transfer completes and the file is renamed, by a main-process
worker thread (`window.api.hash.compute("md5", finalPath)`), stored with `setDownloadHash`
(`IPCDownloadAdapter.ts:552-560`). Purpose per code comment: fallback identifier for collection rule
matching and reverse lookups. Not compared against any server-provided hash here.

### 7.9 Post-download metadata enrichment

`onChangeDownloads` (`NI/eventHandlers.ts:96-231`) watches download records; for records gaining a new
`nexus.ids.modId/fileId` it calls REST `getModInfo` and `getFileInfo` (4.1) with concurrency 5 and stores
the results at `modInfo.nexus.modInfo` / `modInfo.nexus.fileInfo`.

---

## 8. Rate limits

Server signals ([DEP] `Nexus.ts readRateLimit/handleRestResult/request`):
* Response headers `x-rl-hourly-remaining` and `x-rl-daily-remaining` are read from **every** response
  (including errors). When both are present, the client stores `{daily, hourly}` and calls
  `quota.updateLimit(daily > 0 ? daily : hourly)`.
* HTTP 429 → `RateLimitError`.
* Other rate-limit headers (limits, reset times): not read by any code; not found in source.
* Hourly/daily quota numbers: not found in source. (A test helper comment says "~25 requests per second
  matches the published Nexus API quota", `packages/game-extension-test/src/nexusClient.ts:50-54` – test
  code only.)

Client-side quota ([DEP] `src/Quota.ts`, `src/parameters.ts:1-15`), one per client instance:
* Token bucket: initial = max = `QUOTA_MAX = 500` tokens (premium constant identical), refill **one
  token per `QUOTA_RATE_MS = 50` ms** (20/s). (The file's comment says "one request per second" but the
  value is 50 ms.)
* `wait()` (called at the start of most API methods, incl. getUserInfo, getDownloadURLs, GraphQL
  queries; not validateKey):
  1. The very first call proceeds; later calls wait until `finishInit()` runs after the first request
     completes (init gate).
  2. If a "block hour" is recorded and the current local hour equals it: during minute 59 wait until
     the hour turns; otherwise reject with `RateLimitError` immediately. The block lifts when the clock
     hour changes.
  3. Refill `floor(elapsed / 50 ms)` tokens (cap 500), consume one; if the count is ≥ 0 proceed, else
     wait `-count * 50 ms` (or reject if a wait budget is configured and exceeded – Vortex sets none).
* On 429: `block()` empties the bucket; if the last server-reported limit (`mLimit`, initial 1000) is
  `<= 0`, it records the current hour as blocked and the request fails; otherwise (transient 429) it
  waits via the bucket and retries, up to `MAX_RATE_LIMIT_RETRIES = 2` times
  ([DEP] `Nexus.ts request()`, `parameters.ts:42`). `DELAY_AFTER_429_MS = 1000` is defined
  (`parameters.ts:15`); its use beyond the definition was not confirmed.

Vortex-side handling:
* Rate-limit errors (`RateLimitError` or status 429) show a 10 s notification `nexus-rate-limited`
  (`NI/rateLimit.ts:17-35`) from the download resolver and download starts
  (`NI/nxmProtocol.ts:559-562`; `NI/util.ts:888-889`).
* Membership re-reads back off 5 min after a rate limit (`NI/membership.ts:36-38`); background token
  refreshes deliberately avoid re-fetching user info to save requests (`NI/util.ts:1842-1854`).
* Caches that reduce calls: download URLs 5 min (`NI/nxmProtocol.ts:47`), GraphQL file info 10 min
  (`NI/util.ts:538-544`), games.json on disk, metadata via modmeta-db 24 h (`NI/index.tsx:1163-1167`),
  batched `modFilesByUid` lookups for repository resolution debounced 100 ms
  (`NI/index.tsx:733-875`).
* CDN transfers are not subject to the API quota; HTTP 429 from the CDN is retried by the download
  retry strategy (7.6).

---

## 9. Implementation checklist for the Rust slice (derived, all items cited above)

1. OAuth PKCE login via loopback `127.0.0.1:<ephemeral>`, client `vortex_loopback`, scope
   `openid profile email`; persist `{access, refresh, fingerprint}`; refresh 30 s before `exp`;
   `invalid_grant` → logged out.
2. GET `users.nexusmods.com/oauth/userinfo` → premium if `membership_roles` contains `premium`.
3. Send `Application-Name: Vortex`-equivalent, `Application-Version`, `Protocol-Version: 1.7.3`,
   `User-Agent`, `Content-Type: application/json`, `Authorization: Bearer` on API calls (choose your own
   application name/version if Nexus has issued one for the new app; the values above are Vortex's).
4. Register `nxm` handler (Windows HKCU `Software\Classes\nxm`, command `"<exe>" -d "%1"`); single
   instance; forward argv to the running instance.
5. Parse nxm URLs per 5.1; enforce `user_id`.
6. Collection link → GraphQL `collectionRevision` → `GET api.nexusmods.com{downloadLink}` →
   `download_links[0].URI` → download `.7z`.
7. Mod file → premium/direct-download: `download_link` without key; free: open
   `https://www.nexusmods.com/{domain}/mods/{modId}?tab=files&file_id={fileId}&nmm=1`, wait (no timeout)
   for the matching nxm link with `key`/`expires`, then `download_link?key=&expires=`.
8. Download `urls[0]`: HEAD, 4 ranged chunks for ≥ 10 MiB when `Accept-Ranges: bytes`, `If-Match` on
   resume, 3 retries with exponential backoff, 5/30/15 s timeouts, global parallelism default 1,
   temp name then rename to Content-Disposition/URL basename, MD5 after completion.
9. Respect `x-rl-*-remaining` and 429 as in section 8.

---

## 10. Could not determine (not found in source)

* Hourly/daily API quota values and any rate-limit reset header; only `x-rl-hourly-remaining` /
  `x-rl-daily-remaining` are read.
* Ordering/expiry of v1 `download_link` URLs and the CDN URL format (v3 OpenAPI says preferred CDN
  first, 4 h expiry).
* Exact format of `collectionRevision.downloadLink` and the collection download-link response beyond
  `download_links[]{URI,name,short_name}` / `download_link`.
* Which revision the server returns when `revision` is omitted for `.../revisions/latest`.
* Units of GraphQL `ModFile.size` as queried (Vortex treats it as bytes when `sizeInBytes` is absent).
* Website behaviour that generates `nxm://...?key=&expires=&user_id=` links for free users, and the
  manual-login token page.
* macOS delivery of nxm links (no `open-url` handler in `src/main`).
* The `User-Agent` sent to the CDN (left to the `got` library default).
* Requests issued by the external `modmeta-db` library for MD5/metadata lookups.
* Concrete default userData directory name, and whether/how the `confidential` state is encrypted.
* Whether the RSA public key in `NI/constants.ts:28-34` is used to verify tokens (only `jwt.decode`
  usage was found).
* Electron's exact Windows registry layout is Electron-internal (described from Electron behaviour, not
  Vortex source).
