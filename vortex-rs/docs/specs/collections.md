# Vortex collection install pipeline: implementation spec (Cyberpunk 2077 vertical slice)

Source: Vortex checkout (read-only). All paths below are relative to the repo root. `R/` means
`src/renderer/src/`. Citations are `file:line` or `file:start-end`.

"Not found in source" marks facts that live in code outside the repository, mainly the npm
packages `@nexusmods/nexus-api` (GraphQL/REST client), `modmeta-db` (reference type and md5
lookup) and `@nexusmods/fomod-installer-native`, and the Cyberpunk game extension. Vortex only has
a stub for that extension and downloads the real one at runtime
(`R/extensions/games/game-cyberpunk2077/src/index.js`: `registerGameStub`, id `cyberpunk2077`, Nexus
extension modId 196).

---

## 0. Big picture (one paragraph per stage)

1. **Entry.** An nxm collection URL (from a website link, the in-app browser, or code) becomes a
   download of the collection archive (a `.7z`).
2. **Collection mod.** The archive is installed like any other mod, but the dedicated installer
   `collection` (priority 5, matches when `collection.json` exists) handles it. It copies the
   archive contents into staging. It produces a mod of type `collection` whose `rules[]` hold one
   `requires`/`recommends` rule per member (built from `collection.json` `mods[]`).
3. **Driver.** After that mod installs, the `InstallDriver` state machine opens. The user confirms
   (or the start step is auto-continued). A tracking "session" is created, then
   `install-dependencies` is emitted for the collection mod.
4. **Dependency engine.** `InstallManager.installDependencies` runs as follows:
   - It resolves every member rule to an existing mod, an existing download, or a download source.
   - It downloads members grouped by **phase**, up to 10 at a time per phase.
   - It installs them (5 at a time), replaying FOMOD choices, installing from a file list, and
     applying binary patches.
   - It deploys after each phase completes before installing the next phase.
   - Optionals install last.
5. **Post-process.** When all required members are terminal:
   - Collection `modRules` (before/after) are applied.
   - A deployment runs.
   - Feature data is parsed (load order, tools).
   - A review screen shows.
   - `close()` records the outcome.

---

## 1. Entry points and nxm URL grammar

### 1.1 nxm URL grammar (`R/extensions/nexus_integration/NXMUrl.ts`)

- Mod file: `nxm://<gameDomain>/mods/<modId>/files/<fileId>[?query]`. The regex is
  `/\/mods\/(\d+)\/files\/(\d+)/i`.
- Collection: `nxm://<gameDomain>/collections/<slug>/revisions/<revisionNumber|latest>[?query]`.
  The regex is `/\/collections\/(\w+)\/revisions\/(\d+|latest)/i`.
  - `latest` is stored as `revisionNumber = -1`.
  - Legacy form: if the collection segment is numeric and shorter than 6 characters, it is a
    numeric `collectionId`, and the second group is a `revisionId` rather than a revision number.
- Query parameters parsed: `key`, `expires`, `user_id`, `view`, `placement`, `position`. Other
  parameters are kept and readable through `getParam`. `campaign` is added by Vortex to member
  downloads (see 5.6).
- `type` is one of `mod | collection | oauth | premium`.
- Builders:
  - `buildNXMCollectionUrl(domain, slug, rev)` returns
    `` `nxm://${domain}/collections/${slug}/revisions/${revisionNumber}` `` (NXMUrl.ts:235-241).
  - `buildNXMModUrl(domain, modId, fileId)` returns
    `` `nxm://${domain}/mods/${modId}/files/${fileId}` `` (NXMUrl.ts:224-230).
- For Cyberpunk the domain is `cyberpunk2077`. The Vortex game id is also `cyberpunk2077` (stub).

### 1.2 Website "Add to Vortex" (OS protocol handler)

OS link handling goes `NxmProtocol.handleLink(url, install)`
(`R/extensions/nexus_integration/nxmProtocol.ts:206-234`), then `#startLinkDownload`
(nxmProtocol.ts:607-656):

1. `ensureLoggedIn(api)`. On failure the notification "Log-in failed" is shown and processing
   stops (608-620).
2. `startDownload(api, nexus, url)` (`R/extensions/nexus_integration/util.ts:370-416`). For
   `type === "collection"` it calls `startDownloadCollection` (util.ts:418-495), which does:
   1. `nexus.getCollectionRevisionGraph(FULL_REVISION_INFO, slug, revNumber)`. `revNumber` is
      undefined when the URL said `latest`, i.e. `revisionNumber < 0` (431-435).
   2. A notification with id `revision.id`, type `global`, message "Downloading Collection",
      shown for 40 s (438-443).
   3. `nexus.getCollectionDownloadLink(revision.downloadLink)` returns `[{URI, ...}]` (444).
   4. Emit `start-download` (447-471) with:
      - urls = `downloadUrls.map(u => u.URI)`
      - modInfo:
        ```
        { game: <vortexGameId>, source: "nexus", name: revisionInfo.collection?.name, referenceTag,
          nexus: { ids: { gameId: <pageId/domain>, collectionId: revisionInfo.collectionId,
                          revisionId: revisionInfo.id, collectionSlug: url.collectionSlug,
                          revisionNumber: revisionInfo.revisionNumber ?? url.revisionNumber },
                   revisionInfo } }
        ```
      - fileName = `revisionInfo.file_name`
      - options `{ allowInstall: false }`
   5. On success emit `did-download-collection(dlId)` (474).
   6. Errors (475-494): `err.code === "NOT_FOUND"` shows "The collection was not found. This
      usually happens when you try to download an unpublished collection." `UserCanceled` is
      silent. Anything else gets an error notification.
3. Back in `#startLinkDownload`, the download's modInfo gets `source="nexus"` plus `collectionId`,
   `revisionId`, `collectionSlug`, and `revisionNumber` (only if > 0) when present on the URL
   (628-641). Collections are **not** auto-installed here (648-655: `install && type !==
   "collection"`).
4. `did-download-collection` handler (`R/extensions/collections/index.ts:1506-1555`):
   1. Checks that the download's game matches the active profile's game.
   2. Emits `start-install-download(dlId, {allowAutoEnable:false})`, which installs the
      collection archive (section 3).

Before step 2, `handleLink` first checks `#deliverAwaitedLink`. That handles free-user member
links (5.9), which are mod links, never collection links.

### 1.3 In-app browsing ("Add collection")

`R/extensions/browse_nexus/hooks/use_add_collection/useAddCollection.hook.ts:39-98`:
- Revision = `collection.latestPublishedRevision.revisionNumber || "latest"`.
- URL = `buildNXMCollectionUrl(game.domainName, slug, rev)`.
- Adult content: if the user's adult-content filter is off and the revision is adult, a dialog
  opens `https://next.nexusmods.com/settings/content-blocking` instead of downloading.
- Otherwise emit `start-download([nxmUrl], {game, source:"nexus", name, nexus:{ids:{gameId,
  collectionId, revisionId, collectionSlug, revisionNumber}}}, ..., {allowInstall:"force"})`.

`installCollection` in `R/extensions/collections/index.ts:302-352` does the same:
- URL `nxm://${gameId}/collections/${slug}/revisions/${revisionNumber}`
- modInfo `{game, source:"nexus", name, nexus:{ids:{gameId, collectionId, revisionId,
  collectionSlug, revisionNumber}}}`
- option `{allowInstall:"force"}`

Here the download manager resolves the nxm URL through the protocol resolver
`NxmProtocol.resolve` (nxmProtocol.ts:149-182 → `#apiDownload` 472-511 → `#collectionDownload`
527-555). The steps are:
1. `getCollectionRevisionGraph(DL_QUERY, slug, revNum)` with
   `DL_QUERY = {id, revisionNumber, downloadLink, collection:{id}}`.
2. `getCollectionDownloadLink(revision.downloadLink)`.
3. `meta = {source:"nexus", nexus:{ids:{collectionId: revision.collection.id, revisionId:
   revision.id, collectionSlug, revisionNumber: revision.revisionNumber ?? url.revisionNumber}}}`.

Details:
- URL cache: 5 minutes, key `collection_${slug}_${revisionNumber ?? "latest"}` (477-481). It is
  cleared when premium status changes (132-142).
- HTTP 401 becomes `ProcessCanceled("You are not logged in to Nexus Mods!")` (583-585).
- `IPCDownloadAdapter` (`R/IPCDownloadAdapter.ts:132-134`) treats `allowInstall:"force"` as
  `true`. On finish it emits `start-install-download` if
  `allowInstall || (allowInstall !== false && autoInstall)` (586-595). So a browse-path
  collection auto-installs when the download finishes.
- Collections never need a free-user website round trip: `needsAuthorisedLink` is true only for
  `type === "mod"` (nxmProtocol.ts:83-85).
- `resolve` rejects links whose `user_id` differs from the logged-in user ("Invalid download
  links", nxmProtocol.ts:152-161).

### 1.4 Pasted URLs

No collection-specific paste handler was found. A pasted nxm URL takes the same route as 1.2.
`onResolveCollectionUrl` (`R/extensions/nexus_integration/eventHandlers.ts:711-722`) exists for
resolving collection URLs, but its use by a paste UI was not traced.

---

## 2. Nexus API calls

### 2.1 Transport and auth

- GraphQL endpoint: `https://api.nexusmods.com/v2/graphql` (dev script
  `.claude/skills/_shared/scripts/collection-manifest.mjs:17`). The request is a POST with JSON
  body `{query, variables}` and `Content-Type: application/json` (37-48).
- REST origin: `https://api.nexusmods.com` (collection-manifest.mjs:18). v1 base is
  `https://api.nexusmods.com/v1`
  (`R/extensions/gamebryo_plugin_management/esp/__tests__/build-corpus.ts:27`).
- Vortex's client: `new Nexus("Vortex", <vortexVersion>, nexusGameId(game), 30000)` (timeout
  30 s) in `R/extensions/nexus_integration/index.tsx:1029`.
- Credentials come from `state.confidential.account.nexus.OAuthCredentials` (OAuth, preferred) or
  `APIKey` (index.tsx:1014-1016), passed to the library via `updateToken`.
- The exact auth headers the library sends: **not found in source**. Repo scripts use header
  `apikey: <key>` (collection-manifest.mjs:101-103; build-corpus.ts:87) or `APIKEY: <key>`
  (`packages/game-extension-test/src/nexusClient.ts`). With OAuth, use
  `Authorization: Bearer <access_token>` (Vortex's v3 client does this).
- The dev script sends the GraphQL revision query **without** auth (collection-manifest.mjs:38-41).
  Adult or unpublished content presumably needs auth: not found in source.

### 2.2 Resolve a revision (GraphQL)

Vortex calls `nexus.getCollectionRevisionGraph(selection, slug, revisionNumber|undefined)`. The
library turns the selection object into GraphQL. The exact document it generates (root field,
arguments, `viewAdultContent`) is **not found in source**.

Equivalent query from the repo dev script (collection-manifest.mjs:20-27):

```graphql
query Revision($slug: String!, $revision: Int) {
  collectionRevision(slug: $slug, revision: $revision, viewAdultContent: true) {
    revisionNumber
    downloadLink
    collection { name }
  }
}
```

Variables are `{ "slug": "<slug>", "revision": <int or null for latest> }`. A `null` result means
no such collection or revision (collection-manifest.mjs:97-99). Errors come back as
`body.errors[].message`.

Selection sets Vortex uses (`R/extensions/nexus_integration/util/graphQueries.ts`), written as
GraphQL selection text for a reimplementation.

`FULL_REVISION_INFO` = revisionInfo (8-71) + `collection { FULL_COLLECTION_INFO }`:

```graphql
id revisionNumber adultContent
collectionChangelog { createdAt description id }
createdAt updatedAt downloadLink fileSize
gameVersions { id reference }
rating { average total }
metadata { ratingValue }
status
modFiles {
  file {
    mod { adultContent author category modCategory { id name } name pictureUrl status summary
          uploader { name avatar memberId } version }
    modId fileId size name version description uri
    game { domainName }
    owner { name avatar memberId }
  }
}
collection {   # FULL_COLLECTION_INFO (73-110)
  id slug name endorsements
  user { name avatar memberId }
  game { domainName }
  createdAt updatedAt
  tileImage { url }
  latestPublishedRevision { id revisionNumber }
  description summary
  forumTopic { postsCount }
  commentLink overallRating overallRatingCount viewerIsBlocked
  permissions { global key }
  recentRating recentRatingCount
}
```

Fields the install actually uses:

| Field | Use |
| --- | --- |
| `downloadLink` | Relative REST path for 2.3. |
| `id` | revisionId. |
| `revisionNumber` | Revision number. |
| `collection.id` | collectionId. |
| `collection.name` | Download name. |
| `gameVersions[].reference` | Game-version check (5.2). |
| `modFiles[].file.{modId, fileId, uri}` | `augmentRules` sets `rule.extra.fileName = file.uri` when `repo.modId`/`fileId` match (`R/extensions/collections/util/InstallDriver.ts:879-1110`). |
| `collection.user.memberId` vs current user | Whether to ask for a vote. |
| `adultContent` | Adult gate. |

Other GraphQL calls:
- `getCollectionGraph(FULL_COLLECTION_INFO, slug)` through event `get-nexus-collection`
  (eventHandlers.ts:648-678). `COLLECTION_DISCARDED` and `NOT_FOUND` are ignored.
- `get-nexus-collection-revision` (eventHandlers.ts:724-775):
  - `revisionNumber <= 0` is sent as undefined.
  - `NOT_FOUND`, `COLLECTION_REVISION_DISCARDED` and `COLLECTION_UNDER_MODERATION` are not
    reported.
  - Results are cached in `persistent.collections` for 1 h (`CACHE_EXPIRE_MS`) by
    `R/extensions/collections/util/InfoCache.ts`.

### 2.3 Collection archive download link (REST)

`getCollectionDownloadLink(downloadLink)` is **library code, not found in source**. The repo dev
script shows the wire format (collection-manifest.mjs:101-111):

```
GET https://api.nexusmods.com<downloadLink>
apikey: <key>                      (or OAuth bearer)
-> 200 JSON: either { "download_links": [ { "URI": "https://...", ... } ] }  or  [ { "URI": ... } ]
```

Use `(links.download_links ?? links)[0].URI`. Vortex passes **all** `URI`s to the downloader as
mirrors (util.ts:450). Then `GET <URI>` with no auth header (collection-manifest.mjs:113) fetches
the archive.

### 2.4 Member file metadata and download URLs

- Nexus repository lookup (`R/extensions/nexus_integration/index.tsx:733-837`, registered with
  `preferOverMD5 = true` at 1098):
  - Requests are batched with a 100 ms debouncer and sent as
    `nexusConn.modFilesByUid(query, uids[])`.
  - `uid = ((BigInt(numericGameId) << 32n) | BigInt(fileId)).toString()`
    (`R/extensions/nexus_integration/util/UIDs.ts:34-50`).
  - numericGameId comes from the Nexus games list (`domain_name → id`, UIDs.ts:10-32). The games
    list endpoint is library code, not found in source.
  - Selection: `name categoryId description size version game{id domainName} uid uri
    mod{author modCategory{id}}`.
  - UIDs missing from the response are re-queued. Errors reject every item in the batch.
- Lookup result (index.tsx:813-835):
  ```
  { key: `${gameId}_${modId}_${fileId}`,
    value: { fileName: name, fileSizeBytes: size, fileVersion: version,
             gameId: game.id, domainName: game.domainName,
             sourceURI: `nxm://${repo.gameId}/mods/${modId}/files/${fileId}`,
             source: "nexus", logicalFileName: name, archived: categoryId === 7, rules: [],
             details: { modId, fileId, author: mod.author,
                        category: modCategory.id first comma part, description,
                        homepage: `https://www.nexusmods.com/<domain>/mods/<modId>` } } }
  ```
- `ExtensionManager.lookupModReference` (`R/ExtensionManager.ts:2031-2102`):
  1. Calls the repo lookup first (preferOverMD5).
  2. With `requireURL:true`, drops results without `sourceURI`.
  3. If nothing is left, falls back to the modmeta-db md5 lookup (`getByReference`; internals not
     in source).
  4. If `reference.logicalFileName` is set, prefers exact `logicalFileName` matches, otherwise
     sorts by `fuzz.ratio` descending.
- Download URL for a member mod: `nexus.getDownloadURLs(modId, fileId, key, expires, pageId,
  source)` (nxmProtocol.ts:513-525) is library code. The REST endpoint shape from a repo script:
  `GET https://api.nexusmods.com/v1/games/<domain>/mods/<modId>/files/<fileId>/download_link.json`
  with `apikey` returns `[ { "URI": ... } ]`, and 403 means a premium-only/keyless refusal
  (build-corpus.ts:288-297). How `key` and `expires` are put on the request: **not found in
  source**. Vortex caches the result for 5 min under key `mod_${modId}_${fileId}_${pageId}`.
- File list (for fuzzy versions and free-user skip): `nexus.getModFiles(modId, domain)`, which is
  `GET /v1/games/<domain>/mods/<modId>/files.json` (build-corpus.ts:256-258). Fields used:
  - `files[]`: `file_id`, `version`, `category_id` (4 = old, 6 = deleted/archived, both treated
    as "old"; eventHandlers.ts:1089-1091).
  - `file_updates[]`: `old_file_id`, `new_file_id`, `old_file_name`, `new_file_name`,
    `uploaded_timestamp`.
- Direct-download check for free users: `getInfoGraphQL(...)`, then
  `modInfo.direct_download_enabled === true` (nxmProtocol.ts:188-203; util.ts:532-626).

---

## 3. The collection archive and the collection mod

### 3.1 Archive contents

The archive is a 7z (collection-manifest.mjs:117-124). Its layout (writer side
`R/extensions/collections/util/modToCollection.ts:80-84,165-199`; constants
`R/extensions/collections/constants.ts`):

```
collection.json                         required, at the root
bundled/<"Bundled - <sanitized mod name incl. version>">/...   one folder per bundled member
patches/<member display name>/<relative file path>.diff      bsdiff patches (6.3)
<other feature folders>, e.g. "Ini Tweaks/" (gamebryo only)
```

Constants: `BUNDLED_PATH = "bundled"`, `PATCHES_PATH = "patches"`, `MOD_TYPE = "collection"`.

### 3.2 Installing the archive (collection installer)

- Registration:
  - `registerInstaller("collection", 5, testSupported, makeInstall)`
    (`R/extensions/collections/index.ts:1068-1073`).
  - `testSupported` returns supported iff `files.indexOf("collection.json") !== -1`, with
    `requiredFiles: ["collection.json"]` (`R/extensions/collections/testSupported.ts`).
  - Mod type: `registerModType("collection", 200, ..., {customDependencyManagement: true,
    noConflicts: true})` (index.ts:846-857). Collection mods are never deployed as game files.
- The archive is extracted by the normal install pipeline into `<staging>/<name>.installing`
  (mod_management; outside this spec).
- `makeInstall(files, destinationPath)` (`R/extensions/collections/makeInstall.ts:18-105`) returns
  install instructions:
  1. Read `destinationPath/collection.json` with `readCollection` (`util/readCollection.ts:11-36`):
     - `JSON.parse`
     - `validateICollection` (ajv, `validationCode/ICollection.validate.js`). Errors only raise a
       notification; they are **not** fatal.
     - each `modRules[]` entry goes through `postProcessRule`.
  2. `config = parseConfig(collection)` = `collection.collectionConfig ?? {recommendNewProfile:
     false, excludePluginRules: false}` (`util/collectionConfig/index.ts`). Its keys become
     `attribute` instructions (so `recommendNewProfile` ends up on the mod's attributes).
  3. `copy` instructions for every file: non-bundled files first, then files under `bundled/`.
     The collection mod's staging folder is therefore a full copy of the archive, including
     `collection.json`, `bundled/` and `patches/`.
  4. `attribute customFileName` = the matching download's `modInfo.name ?? collection.info.name`.
     The download is matched by comparing `basename(destinationPath, ".installing")` with the
     download's `localPath` without extension.
  5. `attribute installInstructions` = `collection.info.installInstructions`.
  6. `setmodtype "collection"`.
  7. One `rule` instruction per `collection.mods[i]`:
     `collectionModToRule(knownGames, mod, config.referenceTagScheme === "v1")` (section 4.3).
- `postProcessRule` (`util/postProcessRule.ts`): for `reference` and `source` of a modRule, if
  `versionMatch` is fuzzy (4.4) **and** `logicalFileName` is set, it deletes `fileExpression`.
- Attributes copied from the download onto the collection mod (`genAttributeExtractor`,
  index.ts:573-594): `collectionId`, `revisionId`, `collectionSlug`, `revisionNumber`
  (from `download.modInfo.nexus.ids`) and `referenceTag`.

---

## 4. collection.json schema

Types are in `R/extensions/collections/types/ICollection.ts`. `?` means optional. Types are given
as TypeScript and map directly to JSON.

### 4.1 Top level

```ts
interface ICollection {                       // ICollection.ts:86-91
  info: ICollectionInfo;
  mods: ICollectionMod[];
  modRules: ICollectionModRule[];
  collectionConfig?: ICollectionConfig;
  // & Partial<ICollectionGamebryo>: plugins / pluginRules (gamebryo games only)
  // plus per-feature keys added by registered collection features (6.6), e.g. loadOrder,
  // fbLoadOrders, tools
}

interface ICollectionInfo {                   // ICollection.ts:10-18
  author: string;
  authorUrl: string;
  name: string;
  description: string;
  installInstructions: string;
  domainName: string;                          // e.g. "cyberpunk2077"
  gameVersions?: string[];
}

interface ICollectionConfig {                 // types/ICollectionConfig.ts
  recommendNewProfile: boolean;
  excludePluginRules: boolean;
  referenceTagScheme?: string;                 // "v1" => deterministic reference tags (4.5)
}
```

### 4.2 Mods

```ts
type UpdatePolicy = "exact" | "latest" | "prefer";                       // ICollection.ts:20
type SourceType  = "browse" | "manual" | "direct" | "nexus" | "bundle";  // ICollection.ts:22

interface ICollectionSourceInfo {             // ICollection.ts:24-43
  type: SourceType;
  url?: string;                // browse/direct/manual: where to get the file
  instructions?: string;       // manual: shown to the user
  modId?: number;              // nexus: required
  fileId?: number;             // nexus: required
  updatePolicy?: UpdatePolicy; // undefined behaves like "exact"
  adultContent?: boolean;
  md5?: string;                // archive md5, hex
  fileSize?: number;           // bytes (bundle: total of the bundled folder)
  logicalFilename?: string;    // Nexus file "name"
  fileExpression?: string;     // glob or exact name of the archive sans extension;
                               //   bundle: the folder name under bundled/
  tag?: string;                // stable reference tag (always present for bundled)
}

interface ICollectionModDetails { type?: string; category?: string; }   // ICollection.ts:45-48

interface ICollectionMod {                    // ICollection.ts:50-65
  name: string;                // display name; also the patches/ subfolder name
  version: string;
  optional: boolean;           // true => "recommends", false => "requires"
  domainName: string;          // nexus game domain of the file
  source: ICollectionSourceInfo;
  hashes?: IFileListItem[];    // "replicate" install: exact file list (6.2)
  choices?: IChoiceType;       // FOMOD choices to replay (6.1)
  patches?: { [relFilePath: string]: string };  // value = CRC32 of the unpatched file (6.3)
  instructions?: string;
  author?: string;
  details?: ICollectionModDetails;
  phase?: number;              // install phase, default 0
  fileOverrides?: string[];    // see 6.4
}

interface IFileListItem {                     // R/extensions/mod_management/types/IMod.ts:220-226
  path: string;                // relative path inside the mod
  md5?: string;                // hex
  xxh64?: string;              // base64
}

// FOMOD choices: R/extensions/installer_fomod_shared/types/interface.ts:84-100
interface IChoiceType {
  type: "fomod";
  options: Array<{ name: string;                                      // step name
                   groups: Array<{ name: string;                      // group name
                                   choices: Array<{ name: string; idx: number }> }> }>;
}
```

Exporter facts (useful defaults, `R/extensions/collections/util/modToCollection.ts:96-229`,
`util/transformCollection.ts:64-144`):
- `version` falls back to `"1.0.0"`.
- `phase = rulePhase(rule)`.
- `md5` is omitted for bundles because bundles are recompressed on install.
- `hashes` hold md5 only (export writes md5; modToCollection.ts:146-153).
- `deduceSource` mapping: bundle becomes updatePolicy `exact`; versionMatch `*` becomes `latest`;
  `+prefer` becomes `prefer`.

### 4.3 Mod rules

```ts
type RuleType = "before" | "after" | "requires" | "conflicts" | "recommends" | "provides";  // :67
interface ICollectionModRule {                // ICollection.ts:69-73
  source: IModReference;
  type: RuleType;
  reference: IModReference;
}

// IModReference: R/extensions/mod_management/types/IMod.ts:184-210 (extends modmeta-db IReference)
interface IModReference {
  fileMD5?: string; fileSize?: number; gameId?: string;
  versionMatch?: string; logicalFileName?: string; fileExpression?: string;   // IReference part
  id?: string; idHint?: string; md5Hint?: string; tag?: string; archiveId?: string;
  repo?: { repository: string; gameId?: string; modId?: string; fileId?: string; campaign?: string };
  description?: string; instructions?: string;
}
```

`ICollectionTool` (ICollection.ts:75-84) is used by the `tools` feature (6.6).

### 4.4 Version helpers (needed by 4.5 and 5.4)

- `coerceToSemver(v)` (`R/extensions/mod_management/util/coerceToSemver.ts:5-37`):
  1. Trim. Empty returns undefined.
  2. `^(\d+)\.(\d+)\.(\d+)(.*)$`: if the rest is non-empty, strip one leading `.`, `-` or `+` and
     return `M.m.p-<rest>`; otherwise return `M.m.p`.
  3. Else, if `/^v?[0-9.]+$/` matches, strip leading zeros in each numeric group
     (`replace(/\b0+(\d)/g,"$1")`) and return `semver.coerce(...).version` (or the input if coerce
     fails).
  4. Else return undefined.
- `safeCoerce(x)` = `coerceToSemver(x) ?? x` when `x` matches `/^v?[0-9.]+$/`, else `x` (39-41).
- `isFuzzyVersion(v)` (`.../isFuzzyVersion.ts:7-30`):
  - false for empty or non-string
  - true if `v === "*"` or `v.endsWith("+prefer")`
  - otherwise `semver.validRange(safeCoerce(v))` is non-null and differs from `safeCoerce(v)`

### 4.5 Conversion of `mods[i]` to an IModRule

`collectionModToRule(knownGames, mod, deterministic)`
(`R/extensions/collections/util/transformCollection.ts:239-344`):

```
downloadHint = source.type in {browse, manual, direct}
               ? {url: source.url, instructions: source.instructions, mode: source.type} : undefined
coerced = coerceToSemver(mod.version)
versionMatch =
   policy "prefer": coerced ? `>=${coerced}+prefer` : undefined
   policy "latest": "*"
   else (exact/undefined): coerced (may be undefined)
fileMD5 = source.type === "bundle" ? undefined : source.md5
fileExpression = (policy === "exact" || source.logicalFilename === undefined) ? source.fileExpression : undefined
  // NOTE: undefined policy is not "exact" here, so with a logicalFilename the expression is dropped
reference = { description: mod.name, fileMD5, gameId: convertGameIdReverse(knownGames, mod.domainName),
              fileSize: source.fileSize, versionMatch, logicalFileName: source.logicalFilename, fileExpression }
if policy in {latest, prefer}: reference.md5Hint = source.md5
if source.type === "nexus":
   if !modId || !fileId: throw Error("Invalid nexus repo specification")
   reference.repo = { repository: "nexus", gameId: mod.domainName, modId: String(modId),
                      fileId: String(fileId), campaign: "collection" }
reference.tag = source.tag ?? (deterministic ? (deterministicReferenceTag(reference, spec) ?? shortid()) : shortid())
rule = { type: mod.optional ? "recommends" : "requires", reference,
         fileList: mod.hashes, installerChoices: mod.choices, patches: mod.patches,   // install spec
         downloadHint, phase: mod.phase ?? 0,
         extra: { author, type: details?.type, category: details?.category, version: mod.version,
                  url: source.url, name: mod.name,
                  instructions: mod.instructions || (source.type === "manual" ? source.instructions : undefined),
                  fileOverrides: mod.fileOverrides } }
if source.type === "bundle": rule.extra.localPath = path.join("bundled", source.fileExpression)
```

`shortid()` is a random short id. A non-deterministic tag changes each time the collection mod is
(re)installed. Tags are how archives and mods get attributed to rules.

`deterministicReferenceTag(reference, spec)` (`util/deterministicReferenceTag.ts:26-91`), scheme
`"v1"`:

```
fuzzy = isFuzzyVersion(reference.versionMatch)
core  = fuzzy ? (repo.modId == null ? undefined : {repository, gameId: repo.gameId, modId})
              : reference.fileMD5
if core == null: return undefined
identity = { scheme: fuzzy ? "modId" : "fileMD5", coreIdentity: core,
             installerChoices: nullIfEmpty(spec.installerChoices),
             patches: nullIfEmpty(spec.patches), fileList: nullIfEmpty(spec.fileList) }
tag = md5_hex(stableStringify(identity))
```

- `nullIfEmpty`: null/undefined, an empty array or an empty object become `null`.
- `stableStringify`:
  - object keys are sorted recursively
  - arrays keep their order
  - primitives use `JSON.stringify`, with undefined/null written as `null`
  - no whitespace
- `md5_hex` is `util/checksum.ts` `checksum(buf)` (hex md5).

### 4.6 Rule helpers

- `rulePhase(rule)` (`R/extensions/mod_management/util/rulePhase.ts:25-30`):
  - `recommends` maps to `OPTIONAL_PHASE = 666`
  - otherwise `rule.phase ?? rule.extra.phase ?? 0`
- `ruleInstallSpec(rule)` = `{installerChoices, fileList, patches: rule.patches ??
  rule.extra.patches}` (testModReference.ts:255-264).
- Session key `modRuleId(rule)` = `rule.type + "_" + (tag || fileMD5 || id || logicalFileName ||
  fileExpression || description)` (`R/util/collectionInstallSession.ts:78-91`).

---

## 5. The install driver

### 5.1 Driver steps

`InstallDriver` (`R/extensions/collections/util/InstallDriver.ts`). Steps (79-86):
`prepare | changelog | query | start | disclaimer | installing | review`.

| Trigger | Action |
| --- | --- |
| `did-install-mod` for a mod of type `collection` (index.ts:1417-1484) | `driver.query(profile, collectionMod)` (391-412): step = `query`. The start dialog is shown. |
| User clicks install in `InstallStartDialog` | Optionally picks or creates a profile; `recommendNewProfile` preselects "new profile" (`views/InstallDialog/InstallStartDialog.tsx:177-185, 393-413`). Then `driver.continue()`. |
| `continue()` (604-620) | Maps step to action: `query→startInstall`, `start→begin`, `disclaimer→closeDisclaimers`, `installing→finishInstalling`, `review→close`. |
| `start` step | Auto-continued by the `onUpdate` hook in index.ts:1255-1270, which leads to `begin`. |

### 5.2 `startInstall` / `startImpl` (InstallDriver.ts:414-440, 879-1110)

In order:
1. `setPendingPluginSort` (gamebryo games only; not Cyberpunk).
2. `revisionInfo` = `download.modInfo.nexus.revisionInfo` if it has a `modFiles` array, else
   `infoCache.getRevisionInfo(...)`.
3. `setPendingVote` unless the current user owns the collection.
4. Game version check: compare the installed game version against
   `revisionInfo.gameVersions[].reference`. On mismatch show a dialog with Cancel / Continue.
5. Emit `will-install-collection` and `view-collection`.
6. `setModEnabled(profile, collectionModId, true)`.
7. Dependencies = the collection's `requires`/`recommends` rules for which
   `findModByRef(rule.reference, mods, undefined, ruleInstallSpec(rule))` finds nothing.
8. Session:
   - `sessionId = "${collectionId}_${profileId}"` (`R/util/collectionInstallSession.ts:66-71`).
   - `reconstructSessionMods` rebuilds per-member statuses from persistent state
     (`reconstructModStatus`, 109-134):
     - `rule.ignored` gives `ignored`
     - installed mod gives `mod.state ?? "installed"`
     - download `failed` gives `failed`
     - download `finished` gives `downloaded`, any other download state gives `downloading`
     - `rule.extra.localPath` (bundled) gives `downloaded`
     - otherwise `pending`
   - Already-installed members get the rule tag appended to their `referenceTags`.
   - Dispatch `startInstallSession({sessionId, collectionId, profileId, gameId, mods,
     totalRequired, totalOptional})`.
9. Optionals default to **skipped** (`markCollectionMemberSkipped`, which sets
   `rule.ignored=true` and status `ignored`), except on resume or when the optional is already
   installed and enabled.
10. `augmentRules`: for each rule whose `repo.modId`/`fileId` match a `revisionInfo.modFiles[]`
    entry, set `rule.extra.fileName = file.uri`.
11. Analytics: started or resumed.

### 5.3 `begin` (InstallDriver.ts:1158-1172)

Emit `install-dependencies(profileId, gameId, [collectionModId], silent=true)`, then step =
`installing`. Handler: `R/extensions/mod_management/index.ts:1567-1592` calls
`installManager.installDependencies(api, profile, gameId, modId, silent === true, false)`.

### 5.4 Dependency engine (InstallManager)

File `R/extensions/mod_management/InstallManager.ts`.

**Constants**

| Constant | Value |
| --- | --- |
| `MAX_SIMULTANEOUS_INSTALLS` | 5 (568) |
| `mDependencyPipelineLimit` | 10 (583) |
| `MAX_DEPENDENCY_RETRIES` | 3 (605) |
| Per-phase download concurrency | 10 (`doInstallDependenciesPhase`, `mapWithConcurrency(deps, ..., 10, abort)`, 6173-6468) |

**`installDependencies` / `installDependenciesImpl` (2278-2334, 7302-7380)**

1. `filterDependencyRules` keeps `requires`/`recommends` rules that are not `ignored`.
2. Emit `will-install-dependencies` (cancellable).
3. `gatherDependencies(rules, api, recommended)` (`util/dependencies.ts:534-590`). Concurrency is
   20. For each rule it calls `gatherDependenciesGraph` (387-516):
   1. `download = findDownloadByRef(rule.reference, downloads)` (305-370; see 5.5).
   2. If md5 is known, `lookupModMeta`.
   3. `mod = findModByRef(reference, mods, undefined, installSpec)`.
   4. Only when no download exists: `lookupDownloadHint` (135-176):
      - `direct`: `normalizeUrl(url)` with an https default
      - `browse`, or `manual` with a url: open the embedded browser (`browse-for-download`, which
        resolves to `"url<referer"`, `err:skip` or `err:cancel`)
      - `manual` without a url: `ProcessCanceled(instructions)`
   5. `api.lookupModReference(reference, {requireURL:true})` (2.4).
   6. Sub-rules come from `extra.rules` plus the lookup rules.
   7. Node =
      `{download, mod, reference, lookupResults, extra, patches, installerChoices, fileList,
      phase}`. A hint result is unshifted under key `"from-download-hint"`.
   8. `sessionRuleId = modRuleId(rule)`. Duplicates are removed.
4. `doInstallDependencyList` (7084-7160):
   - Splits into success / existing / error. "Existing" means the mod is installed, enabled and
     matching.
   - If `silent` and there are no errors, install directly; otherwise show a memo dialog.
5. `doInstallDependencies` (6470-7052), then **always** emit
   `did-install-dependencies(gameId, collectionModId, false)`.

**`doInstallDependencies`: per-member download (`doDownload`)**, in order:

1. **Bundled** (`extra.localPath`): `importBundledDependencyAsync` (6019-6062).
   - Target = `<downloadDir>/<basename(localPath)>` plus `.7z` if the extension is not `.7z`.
   - If the target exists, reuse the download whose `localPath === basename`.
   - Otherwise emit `import-downloads([<staging>/<collection.installationPath>/<localPath>],
     cb, silent=true)`. The handler (`R/extensions/download_management/index.ts:618-658,
     581-616`) **zips a directory into `<downloadDir>/<name>.7z`** (or copies a file). The rule
     tag is then appended to the new download's `referenceTags`.
2. If no `sourceURI` was found: `ProcessCanceled("Failed to determine download url")`.
3. If the download exists and is paused: resume it. If it exists but is not finished:
   `UserCanceled(true)`.
4. If there is no download, `downloadDependencyAsync` (5931-6010):
   - If `versionMatch` is fuzzy and (not `+prefer`, or the lookup says `archived`):
     `downloadMatching`. On `HTTPError`, fall back to `downloadURL` (the exact file).
   - Else `downloadURL`. On any error other than `UserCanceled`/`ProcessCanceled`, if
     `versionMatch` ends with `+prefer`, fall back to `downloadMatching`.
5. Append the tag to the download (`appendReferenceTagActions`).
6. If the rule has patches, force reinstall (`dep.mod = undefined`).
7. `queueInstallation` (2594-2657).
8. On error, re-resolve a browse hint once.

**`downloadURL`** (5729-5835):
- Resolve `sourceURI` and referer (either may be a function).
- For nxm URLs, add query param `campaign=<repo.campaign>` (`"collection"`).
- Emit `start-download([url], {game, source, name: logicalFileName, referer,
  referenceTag, meta: lookupResult, nexus:{parentCollectionId, parentRevisionId}}, fileName,
  cb, "never", {allowInstall:false, allowOpenHTML:false})`.
- `AlreadyDownloaded` reuses that download id.
- Error kind `download:is-html` retries via `browse-for-download`.

**`downloadMatching`** (5837-5929): emit `start-download-update(source, gameId, modId, fileId,
versionMatch, campaign, tag)`. The Nexus handler is `onDownloadUpdate`
(eventHandlers.ts:1029-1168):
1. `files = getModFiles(modId, domain)`.
2. `chain = findLatestUpdate(file_updates, [], fileId)`, which recursively follows
   `old_file_id === current` to `new_file_id` (`util/checkModsVersion.ts:136-145`).
3. Sort the chain newest first by `uploaded_timestamp`. Take the first entry whose new file's
   `version` satisfies the pattern: `pattern === "*" || semver.satisfies(semver.coerce(version),
   pattern)`. The pattern is passed verbatim, e.g. `>=1.2.0+prefer`; how npm semver treats the
   `+prefer` build tag is library behaviour.
4. Otherwise, if exactly one file has `category_id` not in {4, 6} and it satisfies the pattern,
   use it.
5. Otherwise use the original `fileId`.
6. Build `nxm://<domain>/mods/<modId>/files/<chosen>?campaign=<campaign>`.
7. Before downloading, look for an existing non-failed download whose file id equals the
   **original** `fileId` (not the chosen one, a quirk). If it is paused, resume it with
   `{allowInstall:false}`. Otherwise reuse it.
8. Else `startDownload(..., "never", undefined, allowInstall=false, handleErrors=false, tag)`.
9. If `getModFiles` throws `UserCanceled`, download the original file directly.
10. Other sources resolve to undefined, which becomes `NotFound`.

**Phase loop and engine** (6940-7051; 3072-4115; doc `docs/mod-management/collections.md`):

- Dependencies are grouped by `phase` (`rulePhase`). Groups run in **ascending order**.
- Each group's downloads run with `doInstallDependenciesPhase` (concurrency 10), which is
  awaited.
- After each group finishes downloading: `markPhaseDownloadsFinished(collectionId, phase)`.
  Installs are not awaited before moving to the next phase's downloads.
- Phase tracker state (per collection): `allowedPhase`, `downloadsFinished:Set`,
  `pendingByPhase`, `activeByPhase`, `deployedPhases:Set`, `isDeploying`, deployment promises,
  and a download lookup cache.
- Initial `allowedPhase`:
  - With an active session: the next real phase after the highest phase whose complete prefix has
    settled successfully, but at least the lowest pending phase (6957-6995).
  - Otherwise the lowest phase (6996-7005).
  - Earlier phases are marked finished.
- `queueInstallation` starts an install task immediately only if **all** of these hold:
  1. `canStartInstallationTasks` (3902-3929): setting
     `settings.downloads.collectionsInstallWhileDownloading` (default `true`,
     InstallStartDialog.tsx:423-427) is on, or no required member is pending/downloading.
  2. `phase <= allowedPhase`.
  3. Not deploying.
  4. The download is finished and its size is > 0.

  Otherwise the task is parked in `pendingByPhase`.
- `maybeAdvancePhase` (4012-4115) loops while the current phase has finished downloads, 0 active
  installs and 0 pending installs:
  1. If the session says the phase is incomplete, start the pending installs and stop.
  2. If the phase is not deployed yet, `scheduleDeployOnPhaseSettled`, which emits
     `deploy-mods`, and stop.
  3. Otherwise advance `allowedPhase` to the next finished phase. Start its pending installs.
     Re-scan the collection's rules of that phase for ready downloads (by tag) and feed them to
     `handleDownloadFinished`.
- Optionals use `OPTIONAL_PHASE` (666) and are admitted after the required phases settle
  (`admitSettledOptionalPhase` 3944-3986, `driveSelectedOptionals` 3777-3858).
- `pollAllPhasesComplete` (3072-3265) waits for the end. It also runs a **stall watchdog**:
  - Poll every 500 ms.
  - After 5 min without progress, rescue: force-clean install tasks older than 60 s and requeue
    the downloaded members (`reQueueDownloadedMods` 3560-3691).
  - After a second 5 min, `failOutstandingMembers` (3993-4010) marks the rest `failed` and sets
    `session.stalled = true`.
- Download events while a collection installs:
  - `handleDownloadFinished` (716-811): finds the owning collection and rule, writes status
    `downloaded`, calls `markPhaseDownloadsFinished`, then `queueInstallation`.
  - `handleDownloadFailed` (813-885): settles the member as `failed`.
  - `handleDownloadSkipped` (887-917): settles it as skipped.

**Per-member install task**: `startQueuedInstallation` (2730-3039), in order:
1. Skip if the member became ignored mid-install.
2. Reuse an existing mod if `findModByRef(ref, mods, undefined, installSpec)` matches.
3. Otherwise:
   1. `withInstructions` (7614-7683):
      - Required members with instructions show a non-blocking overlay
        `install-instructions-<id>`.
      - Recommended members show a Skip/Install dialog.
   2. `installModAsync(ref, api, dlId, {choices: installerChoices, patches}, fileList, gameId,
      silent=true, sourceModId)` (7685-7755). The archive path is
      `downloadPathForGame(gameId)/download.localPath`.
4. Success: `settleInstalledDependency` (2668-2727):
   - status `installed`
   - `applyExtraFromRule` (6064-6117):
     - `extra.type` gives `setModType`
     - `extra.name` gives `customFileName`
     - `extra.url` gives `source="website"` + `url`
     - `extra.category` gives the category id via `resolveCategoryId`
     - `author`, `version`, `patches`, `fileList`, `installerChoices` become attributes
   - enable the mod in the profile, disabling other variants of the same mod
   - `installedAsDependency = true`
5. Error: `planDependencyErrorRecovery` returns one of `requeue` (up to
   `MAX_DEPENDENCY_RETRIES = 3`), `skip`, `fail` or `leave`. Retries exhausted gives status
   `failed`.

### 5.5 "Is it already downloaded / installed?" matching

**`findDownloadByRef(ref, downloads)`** (`util/dependencies.ts:305-370`):
1. If `md5Hint` is set, a download with `fileMD5 === md5Hint` wins.
2. Fuzzy normalisation: if `logicalFileName` or `fileExpression` is present, omit `fileMD5`.
3. Ignore `patches`, `fileList` and `installerChoices` (identity only).
4. Candidates are downloads where `testModReference(lookupFromDownload(dl), ref)` or
   `testRefByIdentifiers(...)` holds. Sort newest first by `semver.coerce(modInfo.version)`, then
   by `fileTime`.

Tag fast path: `downloadIdsByTag` (testModReference.ts:64-78). A download's tags are
`modInfo.referenceTag` plus `modInfo.referenceTags[]`. On a shared tag the first download wins,
unless it failed.

**`findModByRef(ref, mods, source?, installSpec?)`** (`util/findModByRef.ts:6-60`):
1. If `idHint` matches and the spec matches, return that mod.
2. If `versionMatch` is fuzzy, `fileMD5` is set and (`logicalFileName` or `fileExpression`) is
   set: `ref = {md5Hint: fileMD5, ...ref}` and delete `fileMD5`.
3. If `md5Hint` is set: return the first mod with `attributes.fileMD5 === md5Hint` that matches
   the spec.
4. Otherwise return the first mod with `testModReference && modMatchesInstallSpec`.

**`modMatchesInstallSpec(mod, spec)`** (testModReference.ts:218-248). Each non-empty spec part
must deep-equal (lodash) the mod's attribute:
- `installerChoices` vs `attributes.installerChoices`
- `fileList` vs `attributes.fileList`
- `patches` vs `attributes.patches`

**`testModReference` / `testRef`** (testModReference.ts:392-531, 614-634). The mod's fields come
from attributes (102-130): `fileMD5`, `fileSize`, `fileName`, `logicalFileName`,
`additionalLogicalFileNames`, `customFileName`, `version`, `game[]`, `fileId`, `modId`, `source`,
`referenceTag(s)`. Steps, in order:
1. If `ref.id` is set and (the mod id is known or the ref is id-only), the ids must be equal.
2. `fuzzy = isFuzzyVersion(ref.versionMatch)`.
3. There must be an identifying marker (`hasIdentifyingMarker`, 366-383), one of:
   - id
   - non-fuzzy md5 with mod md5
   - fileExpression with a mod name
   - logicalFileName on both
   - repo with mod source
   - a tag on both

   Otherwise false.
4. **Tag**: if `ref.tag` is in the mod's tags, return **true** (authoritative). Otherwise, if
   there is no non-tag marker, return false.
5. If `ref.fileMD5` is set, not fuzzy, and the md5 differs: false.
6. **Repo**:
   - If `ref.repo` is set: `repository === mod.source` and `repo.modId === String(mod.modId ||
     -1)` are required. If not fuzzy, return `repo.fileId === String(mod.fileId || -1)`.
   - If there is no repo and the md5 is equal: true.
7. **logicalFileName**: the ref's must be in `[mod.logicalFileName, mod.customFileName,
   ...additionalLogicalFileNames]`, unless `fileExpression` is set.
8. **fileExpression**:
   - If the mod has no `fileName`: exact match against the mod name.
   - Else `sanitizeExpression(fileName)` (basename without extension, trailing `.N` and ` (N)`
     removed) must equal the expression or `minimatch` it.
9. **Version**: if `versionMatch` is set, not `*`, and the mod has a version:
   - Pass if the versions are equal, or the md5s are equal, or
     `safeCoerce(mod.version) === safeCoerce(versionMatch.split("+")[0])`.
   - Else `semver.satisfies(coerceToSemver(mod.version), versionMatch.split("+")[0],
     {loose:true, includePrerelease:true})`. If the mod version is not valid semver: false.
10. **Game**: `ref.gameId` must be in `mod.game[]` when both are set.

**`testRefByIdentifiers({gameId, modId, fileId, fileIds[], fileNames[]}, ref)`** (547-603):
1. Same `repo.modId` and `repo.fileId` in `fileIds`: true.
2. Different modId: false.
3. Same modId, a fileId is present, but the fileIds do not match: false.
4. Then `logicalFileName` in `fileNames` (when there is no `fileExpression`).
5. Then `fileExpression` against the sanitized `fileNames`.

### 5.6 Source-type summary

| source.type | rule fields | how fetched |
| --- | --- | --- |
| `nexus` | `repo{nexus, domain, modId, fileId, campaign:"collection"}`, `fileMD5`/`md5Hint`, `logicalFileName`, `versionMatch` | repo lookup gives `nxm://<domain>/mods/<modId>/files/<fileId>?campaign=collection`, then `NxmProtocol.resolve` (premium: API link; free: 5.9) |
| `bundle` | `extra.localPath = "bundled/<folder>"`, no `fileMD5`, `fileExpression = folder` | the folder in the collection mod's staging dir is 7z-packed into the downloads dir (5.4) |
| `direct` | `downloadHint{url, mode:"direct"}` | URL normalised, downloaded directly |
| `browse` | `downloadHint{url, instructions, mode:"browse"}` | embedded browser; the user clicks the download link |
| `manual` | `downloadHint{url?, instructions, mode:"manual"}` | with url: as browse; without url: fails with the instructions as the message (user must supply the archive) |

### 5.7 Optional members

- They are `recommends` rules. They default to skipped at start (5.2 step 9). The UI can select
  them; `installRecommended` (InstallDriver.ts:571-602) clears `ignored` on the recommends rules
  and re-emits `install-dependencies`.
- They install in phase 666 after all required phases.
- Status `optional` (not selected) is **not** terminal.
- Terminal statuses: `installed`, `failed`, `ignored` (`R/util/collectionInstallSession.ts:18-20`).

### 5.8 Session state (Redux `session.collections`)

`R/types/collections/ICollectionInstallSession.ts`:

```ts
type CollectionModStatus = "pending" | "downloading" | "downloaded" | "installing" | "installed"
                         | "failed" | "ignored" | "optional";
interface ICollectionModInstallInfo { rule: IModRule; status: CollectionModStatus; modId?: string;
                                      type: "requires" | "recommends"; phase?: number; }
interface ICollectionInstallSession { sessionId; collectionId; profileId; gameId;
  mods: { [modRuleId]: ICollectionModInstallInfo }; totalRequired; totalOptional;
  downloadedCount; installedCount; failedCount; ignoredCount; stalled?: boolean; }
interface ICollectionInstallState { activeSession?; lastActiveSessionId?; sessionHistory: {...} }
```

- Actions: `startInstallSession`, `updateModStatus`, `markModInstalled`,
  `finishInstallSession`.
- The session is **not persisted**. It is rebuilt on restart from rules, mods and downloads
  (5.2 step 8).
- The durable skip marker is `rule.ignored = true` on the collection mod's rule.

### 5.9 Free (non-premium) users

`NxmProtocol.resolve` (nxmProtocol.ts:149-182):
1. `needsAuthorisedLink(url)` = `type === "mod" && gameId !== "site" && key === undefined`.
2. `#canDownloadInApp`:
   - not `needsAuthorisedLink`: true
   - env `FORCE_FREE_DOWNLOADS=yes`: false
   - otherwise `isPremium`

   If it can, use the API. On HTTP 403, re-read the membership. If premium has ended, fall
   through to the website flow.
3. Else, if the mod has `direct_download_enabled`, use the API anyway.
4. Else `#websiteDownload` (398-418): park `{input, url, pageId, resolve, reject, awaitingLink:
   false}` in the free queue and dispatch `addFreeUserDLItem(input)`. `FreeUserDLDialog`
   (`R/extensions/nexus_integration/views/FreeUserDLDialog.tsx`) shows one item at a time.
   Position = resolved members + 1 (collectionInstallSession.ts:55-64).

Dialog handlers (nxmProtocol.ts:258-321):

| Handler | Behaviour |
| --- | --- |
| **onDownload** | Sets `awaitingLink = true`, then opens `https://www.nexusmods.com/<domain>/mods/<modId>?tab=files&file_id=<fileId>&nmm=1` (`util/nexus_urls/nexusUrls.ts:28-32`). The user clicks "Slow download" on the site, which emits an nxm link with `key`/`expires`/`user_id`. `handleLink` → `#deliverAwaitedLink` (590-605) matches an awaiting entry with equal `gameId`, `modId`, `fileId`, then `resolve(link)`, which takes the API path because `key` is now set. |
| **onSkip** | `#skipQueued` (439-469): collects all file ids and names in the file's update chain (walks back to the oldest, then forward with `findLatestUpdate`). Calls `markCollectionMemberSkipped({identifiers: {gameId, modId, fileId, fileIds, fileNames}})` (`R/util/collectionSkip.ts:125-172`), then rejects with `UserCanceled(true)`. |
| **onCancel** | Rejects **every** queued download with `UserCanceled(false)` and emits `pause-collection(gameId, collectionId, "free-user-cancel")`. |
| **onRetry** | After a premium upgrade, re-resolves the queued items that can now download in-app. |

Premium change during an install: index.ts:1696-1717 emits `reset-dependency-installs` and
`driver.start` again. Logout pauses (index.ts:1273-1299). Resume requires login (1587-1616).

### 5.10 Failure, cancel, pause

- Pause/cancel: `pauseCollection` (index.ts:354-405) and `InstallDriver.onStop` (817-849) emit
  `cancel-dependency-install`, which aborts the phase controller and clears queued tasks.
- `removeCollection` (index.ts:407-571) removes the collection and optionally its members (out of
  scope).
- Per-member errors are classified in `doInstallDependenciesPhase` (6173-6468) and shown as
  notifications. The collection continues. A failed required member counts as terminal for
  completion, but makes the outcome "failed" (5.11).

### 5.11 Completion

`did-install-dependencies` → `InstallDriver.onDidInstallDependencies` (695-764):
1. If the install is complete, step = `review`. Otherwise `installDone = true`.
2. Emit `trigger-test-run`.
3. If the required members are complete, run `finalizeInstalledCollection` (774-815):
   1. Read `collection.json` from `<staging>/<collection.installationPath>`.
   2. Run `postprocessCollection` (section 7).
   3. Errors are swallowed and debounced into a "failed" outcome.

---

## 6. Per-mod install specifics

### 6.1 FOMOD choice replay

- `installerChoices` (IChoiceType, 4.2) is passed to `install()` as `choices` (5.4).
- Native FOMOD installer (priority 10): when unattended and choices exist, there is **no dialog**
  and the preset is passed verbatim to `NativeModInstaller.install`
  (`R/extensions/installer_fomod_native/installer.ts:27-53`;
  `utils/VortexModInstaller.ts:29-34, 74-93`). If attended with choices, the dialog is
  preselected.
- How step/group/choice `name` and `idx` are matched against `ModuleConfig.xml`: **not found in
  source** (`@nexusmods/fomod-installer-native` 0.13.4).
- Installer priorities: nested_fomod 0, native XmlScript 10, IPC C# 20 (oblivion/fo3/fnv only),
  native Basic 100. A non-allowlisted `script.cs` shows a blocking dialog.
- If there is a name conflict and **no** collection session is active, choices, patches and
  fileList are cleared (InstallManager.ts:1597-1604). Inner call: 1812-1825.

### 6.2 "Replicate" installs (`hashes` / fileList)

If `fileList` is non-empty, `makeListInstaller` replaces installer detection entirely and ignores
choices (InstallManager.ts:4366-4368; `R/extensions/mod_management/listInstaller.tsx`):
1. Hash algorithm: `xxh64` only if no item has `md5` and every item has `xxh64`; otherwise `md5`.
2. Hash every extracted archive file into a map `hash → relPath`. On duplicate hashes the last
   file wins.
3. For each list item:
   - hash hit: instruction `copy {source: lookup[hash], destination: item.path}`
   - miss: error instruction (`warn`) `"<path> (checksum: <hash>) missing"`
   Matching is purely by content hash.
4. Copies are hardlink-or-copy (InstallManager.ts:7764-7865). Non-fatal errors notify and the
   install continues.

### 6.3 Binary patches

- `rule.patches = { "<relative path inside mod>": "<CRC32 of the ORIGINAL file, 8 upper-case hex
  digits>" }`.
- CRC32: standard crc-32 over file bytes, unsigned, `toString(16).toUpperCase().padStart(8,"0")`
  (`R/extensions/collections/util/fileCRC.ts:6-13`).
- Patch file location: `<staging>/<collectionMod.installationPath>/patches/<rule.reference.description>/<relPath>.diff`
  (`util/binaryPatching.ts:222-232`). `description = collection.json mods[i].name`.
- Format: **BSDIFF40** (classic bsdiff 4.x). Vortex runs HDiffPatch's `hdiffz` as WASI:
  - create: `hdiffz -s -BSD -f old new patch`
  - apply: `hdiffz --patch -s-8m -f old patch out`

  (`src/main/src/bsdiff/patch.ts:9-33`, `wasm.ts:38-84`). Any BSDIFF40-compatible patcher works
  (e.g. Rust `bsdiff`/`qbsdiff` crates).
- When applied: in `InstallDriver`'s `did-install-mod` handler (InstallDriver.ts:219-320), after
  the member mod is installed, **not awaited**. Deployments wait for running patches
  (`waitForPendingPatches`, `will-deploy` and `will-deploy-single-mod` hooks, index.ts:1491-1492;
  binaryPatching.ts:186-190).
- Algorithm (`applyPatchesNow`, binaryPatching.ts:214-267). For each `filePath` in `patches`:
  1. `diff = patchesPath/filePath + ".diff"`. `stat(diff)`: a missing file is an error.
  2. `crc = CRC32(modPath/filePath)`.
  3. If `crc === patches[filePath]`:
     1. `patch(src, src+".patched", diff)`
     2. delete `src`
     3. rename `src+".patched"` to `src`
  4. Else log a warning and skip. This is **not** an error.
  5. Any error shows the notification "failed to patch" and sets `anyFailed`.

  If anything failed, `setModAttribute(mod, "patches", undefined)` so a later pass reinstalls
  and retries.
- Mods with patches are always reinstalled from the archive during a collection install (5.4
  `doDownload` step 6).
- Export constraint (informational): a patch is rejected if
  `patchSize - 130 > srcSize * 0.2` (`MAX_PATCH_SIZE=0.2`, `PATCH_OVERHEAD=130`;
  binaryPatching.ts:23-29).

### 6.4 fileOverrides

- `collection.json mods[i].fileOverrides: string[]` goes to `rule.extra.fileOverrides`. On
  `did-install-mod` it becomes `setFileOverride(gameId, modId, files)` (InstallDriver.ts:289).
  The reducer only accepts an array of strings (`R/extensions/mod_management/reducers/mods.ts:269-283`);
  undefined is a no-op.
- Meaning: files of this mod that the mod is forced to provide when deployed (they win
  conflicts). Stored on `IMod.fileOverrides` as **absolute paths in the deployment destination**
  (`util/BlacklistSet.ts:21-29`: `path.relative(destinationPath, file)` gives the skip-list entry
  for other mods).
- The exporter writes the author's `IMod.fileOverrides` verbatim
  (modToCollection.ts:90-94, 228). **No path rewriting for a different game install location was
  found in source.**

### 6.5 Attributes stamped on each member (did-install-mod, InstallDriver.ts:264-317)

The driver matches the installed mod to its rule. Fast path: the mod's
`referenceTag`/`referenceTags` against a tag→rule map. Fallback: `testModReference` or
`testRefByIdentifiers` with `{modId, fileId, fileIds:[fileId], fileNames:[download.localPath]}`.

It then batch-dispatches:
- `setFileOverride(extra.fileOverrides)`
- `installerChoices`, `patches`, `fileList` = the rule's install spec (overwrites)
- `referenceTags` append, plus `referenceTag` when the mod had none
  (`util/modReferenceTags.ts:21-44`)

It then fires `applyPatches` (6.3). From `settleInstalledDependency` and `applyExtraFromRule`
(5.4) the mod also gets:
- `installedAsDependency=true`
- `customFileName`
- `source`/`url` (non-nexus url)
- `category`, `author`, `version`
- type

It is enabled in the profile.

### 6.6 Mod rules and load order

- Per member, as soon as it installs: collections index.ts:1417-1484 calls
  `applyCollectionRulesForMod` with `infoCache.getCollectionModRules` (which reads `modRules`
  from the staged `collection.json`). It **never replaces an existing ordering rule**
  (`postprocessCollection.ts:130-148`).
- At finalisation (`collectionRuleActions`, `postprocessCollection.ts`), for each `modRules[]`
  entry whose `source` resolves to an installed mod (`findModByRef`):
  1. Resolve `reference` to `destMod`. If unresolved, skip.
  2. Remove existing `before`/`after` rules between the pair, keeping one identical rule
     (compared with `idHint` stripped).
  3. Rewrite the reference to `{id: destMod.id, idHint: destMod.id, archiveId:
     destMod.archiveId}`.
  4. `addModRule(gameId, sourceMod.id, {type, reference})`.

  `requires`/`conflicts`/`recommends`/`provides` rules are added the same way. Conflict
  resolution and deployment ordering from these rules belong to mod_management/deployment (not
  this spec).
- Load order features, parsed after deployment (7):
  - File-based load order (`file_based_load_order_collection_data`):
    - Keys: `loadOrder: Array<{id, name, enabled, locked?, modId?, data?}>` and
      `fbLoadOrders?: [{id, entries}]`.
    - Active only if the game registered a load order (`registerLoadOrder`) that is in use and
      not `noCollectionGeneration`.
    - Parse: `setFBLoadOrder(profileId, loadOrder)` verbatim. Later reconciliation matches by id,
      then by (modId, name) / Nexus ids.
    - Sources: `R/extensions/file_based_loadorder/index.ts:175-194`, `collections/loadOrder.ts:80-104`,
      `reconcile.ts:115-140`.
  - Generic load order (`generic_load_order_collection_data`):
    `loadOrder: {[modId]: {pos, enabled, prefix?, data?, locked?, external?}}`, stored verbatim
    (`R/extensions/mod_load_order/collections/loadOrder.ts`).
  - `tools`: `ICollectionTool[]`. Parse adds discovered tools (`R/extensions/collections/tools.ts:133-228`).
  - Gamebryo `plugins`/`pluginRules` and `ini-tweaks` (`Ini Tweaks/` folder): gamebryo games only
    (`util/gameSupport/index.ts` list: skyrim, skyrimse, skyrimvr, fallout3, fallout4,
    fallout4vr, falloutnv, starfield, oblivion, enderal, enderalspecialedition). Not Cyberpunk.
- **Cyberpunk**: whether the real Cyberpunk extension registers a load order (and so whether a
  `loadOrder` key is present or used): **not found in source**. With only the stub, only `tools`
  applies.

---

## 7. Post-install

1. `postprocessCollection` (`R/extensions/collections/postprocessCollection.ts`), in order:
   1. Apply the collection rules (6.6).
   2. Emit `deploy-mods` with `{isCollectionPostprocessCall: true}`.
   3. For each registered collection feature with `ext.parse(gameId, collectionJson, mod)`, call
      it.
   4. `parseGameSpecifics` (gamebryo only).
   5. Emit `collection-postprocess-complete`.
2. Deployment also happens per phase during the install (5.4), and `trigger-test-run` runs at
   dependency completion.
3. Review step: when the driver reaches `review`, index.ts:1255-1270 sets the collection mod
   attribute `installCompleted = Date.now()`.
4. `close()` (InstallDriver.ts:1182-1206):
   1. Emit `did-install-collection`.
   2. Outcome = `completed` iff `isInstallComplete(true)` and no failed required members and not
      `stalled`. Otherwise `failed`.
   3. `finishInstallSession` moves the session to `sessionHistory`.
5. Persistent record of "installed collection": the collection mod itself (type `collection`,
   enabled in the profile) with attributes:
   - `collectionId`, `revisionId`, `collectionSlug`, `revisionNumber`
   - `customFileName`, `installInstructions`, `recommendNewProfile` (from collectionConfig)
   - `installCompleted`
   - `rules[]` (members, with `ignored` for skipped ones)
6. Members carry:
   - `referenceTag`/`referenceTags`
   - `installedAsDependency`
   - the install spec attributes
   - `fileOverrides`
   - downloads carry `modInfo.nexus.parentCollectionId`/`parentRevisionId`
7. Vote request: `setPendingVote` (`TIME_BEFORE_VOTE = 48h`, `DELAY_FIRST_VOTE_REQUEST = 1min`)
   unless the user owns the collection.

---

## 8. Event sequence summary (for porting)

```
nxm link / browse
  -> start-download (collection archive)  [allowInstall false | "force"]
  -> did-download-collection (link path) / IPC adapter auto-install (browse path)
  -> start-install-download -> installer "collection" -> mod type "collection" with rules
  -> did-install-mod(collection) -> driver.query -> [start dialog] -> driver.start
  -> startInstallSession -> install-dependencies(silent)
     -> will-install-dependencies -> gatherDependencies
     -> per phase ascending: downloads (10 parallel) -> markPhaseDownloadsFinished
        -> installs (5 parallel, gated by allowedPhase) -> did-install-mod(member)
           -> driver stamps spec/tags/fileOverrides -> applyPatches (async)
        -> phase settled -> deploy-mods -> allowedPhase++
     -> optionals (phase 666) -> pollAllPhasesComplete (watchdog)
  -> did-install-dependencies -> finalizeInstalledCollection -> postprocessCollection
     (modRules, deploy-mods, feature parse) -> review -> close -> did-install-collection
```

---

## 9. Not found in source (could not determine)

- The exact GraphQL documents, operation names and argument usage (`viewAdultContent`) the
  `@nexusmods/nexus-api` library sends for `getCollectionRevisionGraph`, `getCollectionGraph` and
  `modFilesByUid`. Its exact HTTP headers (API key vs OAuth header name, user agent, protocol
  version headers).
- How `getCollectionDownloadLink` builds its REST request. Only the dev-script equivalent is known.
- How `getDownloadURLs` passes `key`/`expires` for free-user links, and the v1 endpoint for the
  games list (numeric game id for UIDs).
- FOMOD choice matching rules (names vs idx) inside `@nexusmods/fomod-installer-native`.
- modmeta-db internals (md5 lookup service, `IReference` definition beyond observed fields).
- The real Cyberpunk 2077 game extension: its installers, mod types, load-order registration, and
  therefore whether `loadOrder` collection data applies.
- Download manager internals (chunking, mirrors, file naming of the collection archive) are
  outside this area.
- A dedicated "paste collection URL" UI handler was not traced.
- How npm `semver` treats the `+prefer` build tag in `satisfies` (library behaviour).
