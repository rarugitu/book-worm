# BookWorm — research notes

Evidence behind [PRD.md](PRD.md), collected 2026-12-09.

## How this was gathered

- **IAM discovery document:** fetched directly from `iam.pieszy.dev`.
- **InDesign, signing and competitor facts:** web-search results, except rows that cite Adobe's documentation source. Search pages were not opened from the build sandbox, so each such item is a lead with the confidence shown. Spike S0 verifies them.
- **Adobe's UXP documentation:** the Markdown source of the InDesign UXP docs, repository `AdobeDocs/uxp-indesign` at commit `6c68de4`, downloaded 2026-12-09.
- **`storytold/indd-utils` and DesignCraft:** read on GitHub on 2026-12-09: the `indd-utils` source at commit `368a72e`, and DesignCraft's repository page.

Confidence: **high** = official Adobe documentation or several consistent sources · **medium** = one credible source or forum consensus · **low** = anecdote or inference.

## Decision record

Requirements Q&A, 2026-12-09.

| # | Topic | Answer |
|---|---|---|
| 1 | Audience | Solo designer or author. One designer may have many projects (books) |
| 2 | Platform and cadence | macOS only. No tracking on each save: capture daily and on request |
| 3 | Extraction | InDesign plugin + agent. Also an independent tool converting `.in*` files to IDML, for users without an InDesign licence who just want to check, and for preparing the app's tests |
| 4 | Storage topology | If git is used: git both local and remote. If not: storage operations through a remote server API |
| 5 | Storage engine | Git, app-managed |
| 6 | Server | Single instance now, multi-tenant later |
| 7 | Converter fidelity | Diff-grade |
| 8 | Diff scope | Text changes only. Empty pages don't matter; inserting pages with text is like inserting text between existing passages |
| 9 | PRD format | Local Markdown in `prd/` |
| 10 | Plugin link (follow-up) | Plugin and agent talk over HTTP in v1, so a later version (maybe v2) can drop the agent and let the plugin talk to BookWorm Server directly. Superseded by 11 |
| 11 | Agent and plugin link (follow-up) | The agent and the plugin both stay, so no agentless mode and no HTTP link. Wanted: the most efficient, hassle-free link between them, chosen as a WebSocket on `127.0.0.1` |
| 12 | Signing (follow-up) | No Apple developer account. Sign only where required, and then only with self-signed certificates; otherwise no signing |
| 13 | Agent certificate (follow-up) | Sign the agent with a self-signed certificate |
| 14 | Many books (follow-up question) | Asked whether several books are versioned separately. Yes: one project and one history per book, now stated plainly (key decisions, PR-3, PR-9) |
| 15 | Daily snapshot time | 08:00 by default, when work usually starts; configurable |
| 16 | Binary retention | Keep every version in v1 |
| 17 | v1 compare output | Local Markdown, for the owner only |
| 18 | Converter licence | Open source |
| 19 | Agent sign-in (v2) | IAM sign-in with a `127.0.0.1` redirect on any port |
| 20 | Email (v2) | No email in v2 |
| 21 | Reviewer accounts (v2) | Created in the IAM by the operator |
| 22 | Administrator (v2) | An IAM role, such as `bookworm-admin` |
| 23 | Proposals | Confirmed: the converter builds on `indd-utils` and also runs on Linux. The plugin–agent WebSocket link stays proposed; settled by 26 |
| 24 | Comments inside InDesign | Later, after v3 |
| 25 | Book languages | Polish and English |
| 26 | Plugin–agent link (follow-up) | WebSocket on `127.0.0.1`, with plain HTTP on the same port as a fallback |
| 27 | App identifier (preparing to code) | `dev.pieszy.bookworm` for the agent's bundle ID, the UXP plugin ID, the Keychain service and the launch agent |
| 28 | Agent and Rust core (2026-12-10, after the first night of coding) | A helper process: the app bundles the `bookworm` binary and runs it as a long-lived engine, over JSON lines on standard input and output. The engine runs the link server, the schedule, storage and snapshots |
| 29 | Parent-page text (2026-12-10) | Kept as its own section of the text model (FU-5); reports list its changes last, under "Parent pages" |
| 30 | Push transport (2026-12-10) | git bundled with the app and signed with it, so pushes stay atomic and use the owner's SSH setup without the Xcode Command Line Tools |
| 31 | Object IDs of project histories (2026-12-10) | SHA-1, libgit2's default; restores are checked by SHA-256 (RS-2) |

Defaults offered during the Q&A and not contested: restore as a copy; linked images tracked by reference only, not stored; v1 diffs as local HTML + JSON; v2 comments only in the web app; linear history.

## IAM discovery document

Fetched 2026-12-09 from `https://iam.pieszy.dev/.well-known/openid-configuration`:

```json
{
  "issuer": "https://iam.pieszy.dev",
  "authorization_endpoint": "https://iam.pieszy.dev/authorize",
  "token_endpoint": "https://iam.pieszy.dev/token",
  "userinfo_endpoint": "https://iam.pieszy.dev/userinfo",
  "jwks_uri": "https://iam.pieszy.dev/jwks.json",
  "end_session_endpoint": "https://iam.pieszy.dev/logout",
  "scopes_supported": ["openid", "profile"],
  "response_types_supported": ["code"],
  "response_modes_supported": ["query"],
  "grant_types_supported": ["authorization_code"],
  "subject_types_supported": ["public"],
  "id_token_signing_alg_values_supported": ["RS256"],
  "token_endpoint_auth_methods_supported": ["none"],
  "code_challenge_methods_supported": ["S256"],
  "claims_supported": ["sub", "iss", "aud", "exp", "iat", "auth_time", "nonce", "preferred_username", "roles"],
  "request_uri_parameter_supported": false,
  "authorization_response_iss_parameter_supported": true
}
```

- Only the authorization-code grant, with PKCE S256, for public clients (`token_endpoint_auth_methods_supported: ["none"]`).
- No refresh-token, client-credentials or device-authorization grant is advertised.
- Scopes `openid` and `profile`; claims include `sub`, `preferred_username` and `roles`, but no `email`.
- No introspection, revocation or dynamic-registration endpoint is advertised. Clients are registered by the operator, and tokens are validated against the JWKS.
- `iss` is returned in the authorization response (RFC 9207). Response mode is `query` only; ID tokens are RS256.
- The root page is a single-page-app shell titled "iam"; no public developer documentation was found.

## InDesign extensibility

| Finding | Confidence |
|---|---|
| UXP scripts work from InDesign 18.0; UXP plugins (panels and commands) from 18.5 (2023) | high |
| `app.addEventListener` covers afterSave, afterSaveAs, afterOpen, beforeClose and afterClose. Forum reports say `e.target` is unusable in afterSave, and that adding listeners in the plugin's `create()` can hang InDesign | medium |
| A supported always-on plugin with no UI is unconfirmed; command-only plugins and a `create()` hook exist | low |
| Manifest v5: `requiredPermissions.network.domains` takes explicit `ws://127.0.0.1:PORT` entries (or `"all"`); `localFileSystem: "fullAccess"` allows any path | high |
| UXP offers `fetch`, XHR and WebSocket clients and no server API. The manifest's `addon` field for hybrid (native) plugins is "not supported in InDesign v18.5"; a forum post says hybrid plugins come to InDesign in Q3 2027 | high (Adobe docs source); medium for the date |
| A forum post (October 2026) says macOS 26.5 blocks `http://localhost` in UXP web views, while `127.0.0.1` works | low |
| Plain HTTP is allowed in InDesign on macOS. The network recipe says Photoshop allows `http` only on Windows, and "InDesign has no such restrictions" (`src/pages/resources/recipes/network/index.md`, line 184) | high (Adobe docs source) |
| Premiere Pro 25.6.3 on macOS 26.1 fails on `http://` URLs, while the same request works in InDesign UXP (bug report, December 2025) | medium |
| A forum thread (September 2026) reports plain HTTP working in a plugin loaded for development and asks whether installed plugins behave differently; no answer | low |
| `fetch` bodies can be a string, `ArrayBuffer`, typed array, `Blob`, `FormData` or `URLSearchParams` | high (Adobe docs source) |
| `require('uxp').storage.secureStorage` encrypts values under the current user's account. Adobe's Premiere docs say to treat it as a cache that can be lost | high |
| `shell.openExternal(url, developerText)` opens a URL after a user-consent dialog; it needs the `launchProcess` permission and refuses `file:` URLs | high (Adobe docs source) |
| Plugin entry points are `command` or `panel` only; there is no background entry point | high (Adobe docs source) |
| UXP's `crypto` offers only `getRandomValues` and `randomUUID`, so no SHA-256. The docs do not mention WebAssembly | high for the docs; untested in practice |
| Adobe's UXP OAuth tutorial (XD, Photoshop) relays sign-in through the developer's server: the plugin opens the server's login page with `openExternal`, the server receives the OAuth callback, and the plugin polls the server for the token | medium |
| `exportFile(ExportFormat.INDESIGN_MARKUP, …)` is in the shared DOM; no UXP-specific IDML example was found | medium |
| ExtendScript keeps working alongside UXP (Adobe, 2022); no end date was found | high |
| `app.doScript(script, language, …)` runs UXP scripts (`ScriptLanguage.UXPSCRIPT`), ExtendScript (`JAVASCRIPT`), AppleScript and VBScript; Adobe's tutorials call `.idjs` files this way | high (Adobe docs source) |
| No source shows AppleScript's `do script` starting a UXP script, though the shared `ScriptLanguage` enumeration suggests it works. Forum posts say `doScript` with `UXPSCRIPT` from ExtendScript loses the return value, and that mixing the two engines has crashed InDesign | low |
| Known issue: on macOS, secure WebSockets cannot use self-signed certificates | high (Adobe docs source) |
| The same known issues list: WebSockets support no extensions (so no compression), and `send` closes the socket when its buffer is full | high (Adobe docs source) |
| WebSockets work in InDesign on macOS. A forum thread found them failing only in InDesign 20 on Windows, fixed in InDesign 2026 | medium (developer forum) |
| The plugin-connects-to-a-local-server pattern is in use: Mike Chambers's adb-mcp has UXP plugins, InDesign's included, connect to a local Socket.IO server because they cannot accept connections; indesign-uxp-server bridges over HTTP and WebSocket | medium (project docs, secondary summaries) |
| Reports on `localhost` versus `127.0.0.1` conflict: one thread blames `localhost` resolving to IPv6, another prefers `localhost`. The manifest must list every endpoint the plugin uses | low (developer forum) |
| A 2025 forum answer shows a startup script (`#targetengine "session"`) with afterSave and afterSaveAs listeners that export IDML | medium |
| Adobe's marketplace stops accepting new CEP panels in January 2028, and CEP panels are disabled by default from December 2028 | medium |
| `asynchronousExportFile` takes the same format argument as `exportFile`, but every example found is PDF; IDML through it is unconfirmed | medium (2010 source) |
| IDML export timings are anecdotal: 878 pages in 2–4 min (2018); one InDesign 2026 user reports far slower IDML saves than in 2025; another says about 1 in 10 async exports stall | low |

## Book files (.indb)

- Proprietary; no public specification. *(medium)*
- Scripting exposes `Book.bookContents`, `BookContent.status` (NORMAL, MISSING_DOCUMENT, DOCUMENT_OUT_OF_DATE, DOCUMENT_IN_USE, DOCUMENT_IS_OPEN), `automaticPagination`, `synchronize()` (scope set by `synchronizeOptions`) and `BookContent.synchronize()`. The style source is `styleSourceDocument`. *(high)*
- An IDML file holds one document and books accept only INDD files, so chapters are exported one by one. *(medium)*

## The .indd format

- No public specification. *(medium)*
- ExifTool reads and writes only the embedded XMP packet. It holds:
  - DocumentID (`adobe:docid:indd:…`) and InstanceID.
  - History: one "saved" event per session with the software agent; it can bloat files.
  - Manifest: last known paths of linked files.
  - Fonts.

  NPages reportedly follows the preview-pages setting, so it is unreliable. Page JPEG previews exist only when previews are saved with the document. *(medium)*
- Markzware IDMarkz (Mac; SE edition for Windows) previews and converts INDD without InDesign. Recosoft ID2Office is an InDesign plug-in, so it needs InDesign. *(medium)*
- Adobe's cloud InDesign APIs (Firefly Services) convert INDD to IDML, one document per request. *(high)*

## IDML internals

- `Self` looks like "u" plus the internal UID in hex; the spec only promises uniqueness. *(medium, 2012 source)*
- IDs survive Save, Save As and reopening the INDD. They change on cut and paste, and when an IDML is opened in InDesign. Repeated exports of one INDD should therefore keep unchanged objects' IDs. That is an inference, verified in spike S2. *(medium)*
- Track changes are exported as `<Change ChangeType="InsertedText" …>` with user name and date, sometimes nested inside CharacterStyleRange. *(medium-high)*
- Notes are exported (Okapi's IDML filter has an "Extract notes" option); the exact markup was not seen. *(medium)*
- IDML stores story text and frame threading but not composition: it does not record which characters land in which frame. InDesign recomposes text when it opens a file, so per-character page numbers need InDesign itself (the plugin's page map) or composition data read from the `.indd`. Missing fonts change the composition, so the staged copy needs its Document Fonts folder. *(medium; raised in the PRD review and consistent with IDML's design, not from a search)*

## Libraries

- gitoxide had no push support as of 2025, so transport uses libgit2 (git2-rs) or the git CLI. *(medium; raised in the PRD review, check when implementation starts)*

## Licensing

- Adobe's InDesign Server FAQ says the desktop licence does not allow use "as a server engine to power an automated publishing solution shared by others", and desktop scripting is limited to the named subscriber. A per-user helper triggered by the user's own snapshots appears compatible; that is an inference to confirm with counsel. *(high for the quote, low for the inference)*
- InDesign Server is an annual licence per physical, virtual or cloud server, in Limited (intranet), Premium (external users) and Development tiers, with quote-based pricing. One reseller lists a Premium renewal at about US$13,500 a year. *(medium)*

## Platforms

- The current release is InDesign 22.0, labelled "2027" (November 2026); it adds native Windows on ARM. *(high)*
- 22.x needs macOS 14, 15 or 26 (macOS 13 is not supported; macOS 27 is unconfirmed), or Windows 10 21H2 (likely LTSC) or Windows 11 24H2 or later, plus an AVX2 CPU; it is not supported under Rosetta. InDesign 2026 (21.3+) still supported macOS 13. *(medium)*
- Native on Apple silicon since 16.3 (2021). Rosetta builds won't open from macOS 28 onward. *(high)*

## Signing and distribution

### macOS agent and CLI

| Finding | Confidence |
|---|---|
| The Apple Developer Program costs US$99 a year and includes Developer ID certificates and notarization for apps distributed outside the Mac App Store | high |
| macOS 15 removed the Control-click override. An unnotarized app opens only after System Settings → Privacy & Security → Open Anyway, with authentication, approved per app | high |
| Files without the quarantine attribute skip that first-launch check: apps built on the same Mac, files fetched with `curl`, and, by one user report, Homebrew formulae (only casks are quarantined) | medium |
| Notarization requires the hardened runtime. Sending Apple Events to other apps needs the `com.apple.security.automation.apple-events` entitlement, and `NSAppleEventsUsageDescription` supplies the permission prompt's text | medium (Apple engineers on Apple's forums) |
| macOS privacy permissions follow the app's designated requirement. Ad-hoc signed code has no stable one, so permissions such as Automation are lost at every update; a stable signing identity keeps them | high (Apple DTS on Apple's forums) |
| macOS asks before an app reads the Desktop, Documents or Downloads folder, removable volumes or network volumes, and remembers the answer under the app's identity | high |
| Apple silicon runs native code only with at least an ad-hoc signature, and the linker adds one automatically, so a build is never fully unsigned | high (Apple security guide) |
| Local network privacy (macOS 15) is separate from the application firewall's prompt for listening apps; whether either reacts to a listener on `127.0.0.1` only was not confirmed | low |
| A self-signed certificate gives a stable identity: permissions survive rebuilds signed with it, which is why tools such as yabai and skhd tell users to sign with one. It does not satisfy Gatekeeper, so a downloaded copy still needs Open Anyway once | medium (developer reports) |
| Keychain items carry a partition list. An app with an Apple team ID matches by team; any other app matches only by its exact build hash (cdhash), so after an update macOS asks again for each item. A self-signed app has no team ID | medium (Apple forum reports) |
| Homebrew 5.0 (November 2025) removed `--no-quarantine`, and casks that fail Gatekeeper were to be disabled from 2026-09-01 | medium |

### UXP plugins

| Finding | Confidence |
|---|---|
| A `.ccx` package needs no package-level signature or timestamp, unlike CEP's signed ZXP packages | high (Adobe docs, via search) |
| Outside the Marketplace, the user double-clicks the `.ccx`; Creative Cloud Desktop warns to install only from trusted sources, then installs. Adobe does not review it | high (Adobe docs, via search) |
| Marketplace listings go through Adobe's review; an independently distributed package needs a plugin ID different from the Marketplace one | high (Adobe docs, via search) |
| Administrators can install with UPIA (`UnifiedPluginInstallerAgent --install file.ccx`, inside Adobe Desktop Common). It may need admin rights, and forum posts report unreliable installs on some Macs | medium |
| Developers load unpackaged plugins with the UXP Developer Tool in developer mode; not meant for end users | high |

## Competitive landscape

| Product | What it does with versions and diffs | Gap for a solo designer |
|---|---|---|
| Adobe Share for Review (InDesign 15.1+, June 2020) | Browser review; comments sync to InDesign's Review panel; "Update content" republishes the latest version | Latest version only, no text diff; Save As clears comments; users report comments lost after updates and misplaced pins |
| Adobe Version Cue | Creative Suite version control | Discontinued with CS5 (2010) |
| WoodWing Studio | Server versions on check-in (major.minor), with restore | Enterprise editorial system; version compare only for digital articles |
| vjoon K4 | Versioning, plus Revision Manager (bundled since v14, 2023) for tracked changes and version compare | Enterprise editorial system built around InDesign and InCopy |
| Anchorpoint | Git and Git LFS with automatic file locking | Nothing InDesign-specific |
| Perforce Helix Core (P4) | Binary history with exclusive locks | No `.indd` diff |
| PageProof | Smart Compare (pixel diff) and Smart Check (font and link changes) | Works on exported proofs |
| Filestage | Overlay compare and "Auto-compare text" for files with live text | Works on exported proofs |
| Ziflow | Overlay and Auto Compare highlight changed areas; a text-level report is unconfirmed | Works on exported proofs |
| Acrobat Compare Files | Compares two PDFs | Manual, and noisy when text reflows |
| Scripts and ad-hoc tools | Export All Stories plus a text diff tool; visual-diff scripts; a standalone IDML compare tool for Windows in beta (September 2026) | No history, no review workflow |
| InDesign cloud documents | Version history | No compare |

## Converter leads

| Lead | What it is | Status |
|---|---|---|
| `storytold/indd-utils` | Open-source Rust library and CLI that converts INDD and INDT to IDML without InDesign | Verified 2026-12-09 (details below). Strongest lead: MIT or Apache-2.0, measured fidelity, active |
| Markzware IDMarkz | Commercial app that previews and converts INDD without InDesign | Embedding or SDK licensing unknown |
| Adobe InDesign APIs (Firefly Services) | Cloud INDD → IDML conversion, one document per request | Needs Adobe enterprise credentials and uploads files to Adobe. Usable only for test fixtures made from non-confidential files, never for user manuscripts |
| `storytold/designcraft` | Open-source page-layout editor in Rust with its own paragraph composer; runs on macOS, Windows, Linux and in browsers (WebAssembly); renders IDML | Could estimate pages for converter output, and could serve v3 visual comparison. Licence files for MIT and Apache-2.0; not evaluated further |
| Own parser | Clean-room reader of the INDD container | Only for what `indd-utils` lacks, such as `.indb` books; legal review needed |

### storytold/indd-utils

Read from the source at commit `368a72e` on 2026-12-09.

- **What it is:** the `indd` crate and command, version 0.1.0, Rust 2024 edition, about 36,700 lines of Rust with no third-party dependencies. Not published on crates.io. Licence `MIT OR Apache-2.0`.
- **Commands:** `convert` (INDD or INDT to IDML), plus `info`, `objects`, `xmp` and `audit` for inspecting files. As a library, `indd::convert(bytes, name)` works in memory with no global state, so files can convert in parallel. It also builds for WebAssembly with no host functions.
- **Coverage:** document structure, pages, page items, story text with about 200 text attributes, footnotes, endnotes, notes, tracked changes, tables, styles, swatches, hyperlinks, cross-references, index, XML structure and fonts.
- **Not converted:** conditional text (no public samples), tables in files saved by InDesign 9.2, QR codes, flex objects and some transparency effects. No `.indb` support. It does not read InDesign's stored composition, so it cannot say which text lands on which page.
- **Versions:** samples from InDesign 3.0 to 21.6 convert (3,438 distinct samples for 8.0–21.6); InDesign 1.x files are rejected. No InDesign 2027 (22.x) samples yet.
- **Measured fidelity** (README, public samples only): no conversion failures among 1,462 files paired with InDesign's own IDML and 4,509 other files, of which 22 were rejected (not INDD, InDesign 1.x, damaged). Value coverage 99.67% on trustworthy pairs. Story text exact in 37,153 of 37,156 stories; 3 differ, none missing.
- **IDs:** an IDML element's `Self` is the INDD object's UID in hex (`u1a2` is UID 0x1A2), and its tests match elements by `Self`. Story IDs therefore match InDesign's exports.
- **Method:** clean-room, by black-box comparison of third-party INDD files with IDML exported from the same documents; the authors have no InDesign (CLEANROOM.md).
- **Robustness:** hostile-input tests feed it damaged files; a conversion returns a package or an error and never panics or runs without end.
- **Activity:** the 20 most recent commits run from 2026-10-12 to 2026-11-24, by two authors.

## Sources

Opened from the sandbox on 2026-12-09:

- [storytold/indd-utils](https://github.com/storytold/indd-utils), source at `368a72e`: README.md, CLEANROOM.md, Cargo.toml, docs/, src/hostile.rs · [storytold/designcraft](https://github.com/storytold/designcraft), repository page
- [AdobeDocs/uxp-indesign](https://github.com/AdobeDocs/uxp-indesign) at `6c68de4`: the network recipe, the manifest concept page, the `fetch`, WebSocket, key-value storage, shell and crypto references, the known issues, the `ScriptLanguage` enumeration, `Application.doScript` and the scripting tutorials

Web-search leads from 2026-12-09, not opened from the sandbox:

- Adobe developer docs: [UXP changelog](https://developer.adobe.com/indesign/uxp/changelog/) · [UXP manifest](https://developer.adobe.com/indesign/uxp/plugins/concepts/manifest/) · [UXP migration center](https://developer.adobe.com/uxp/migration-center/) · [Book DOM](https://developer.adobe.com/indesign/uxp/dom/api/b/book/) · [ExtendScript alongside UXP](https://blog.developer.adobe.com/indesign-v-18-ships-with-scripting-powered-by-uxp-53e5dc008f17) · [INDD → IDML API](https://developer.adobe.com/firefly-services/docs/indesign-apis/guides/working-with-convert-indesign-to-idml-api/) · [UXP OAuth tutorial](https://developer.adobe.com/xd/uxp/develop/tutorials/how-to-integrate-with-OAuth/) · [Photoshop OAuth sample](https://blog.developer.adobe.com/developing-an-oauth-sample-for-adobe-photoshop-999148f422d3) · [Secure storage (Premiere docs)](https://developer.adobe.com/premiere-pro/uxp/uxp-api/reference-js/modules/uxp/key-value-storage/secure-storage)
- Adobe help and product pages: [Share for Review](https://helpx.adobe.com/indesign/using/share-for-review.html) · [InDesign technical requirements](https://helpx.adobe.com/indesign/desktop/get-started/system-and-product-info/adobe-indesign-technical-requirements.html) · [Rosetta launch issues](https://helpx.adobe.com/indesign/kb/launch-issues-with-rosetta.html) · [InDesign Server FAQ](https://www.adobe.com/products/indesignserver/faq.html)
- Adobe community and forums:
  - UXP events: [afterSave e.target](https://community.adobe.com/t5/indesign-discussions/uxp-appplication-gt-aftersave-gt-eventlistener-e-target-name/m-p/14836731) · [listener hangs](https://forums.creativeclouddeveloper.com/t/host-app-event-listeners-hangs-host-app/11938) · [command at plugin start](https://community.adobe.com/t5/indesign-discussions/uxp-plugin-a-command-that-runs-automatically-when-the-plugin-starts/m-p/14095792) · [IDML on save via startup script](https://community.adobe.com/t5/indesign-discussions/script-that-save-idml-when-saving-indd/m-p/15398229)
  - UXP networking: [HTTP to localhost on macOS Tahoe](https://forums.creativeclouddeveloper.com/t/allow-http-localhost-on-macos-tahoe/12365) · [plain HTTP in a development plugin](https://forums.creativeclouddeveloper.com/t/can-uxp-use-plain-http-on-macos-why-does-it-work-in-my-locally-developed-plugin/12209) · [Premiere 25.6.3 HTTP report](https://community.adobe.com/bug-reports-728/premiere-pro-25-6-3-uxp-issue-unable-to-make-requests-with-http-urls-vs-https-1621382) · [UXP crypto, 2023](https://forums.creativeclouddeveloper.com/t/uxp-crypto/6007) · [WebSocket in Windows InDesign 20 (forum)](https://forums.creativeclouddeveloper.com/t/windows-indesign-version-20-websocket-not-connecting/8528) · [WebSocket and manifest v5 (forum)](https://forums.creativeclouddeveloper.com/t/websocket-connection-not-working-in-manifestversion-5/6322) · [adb-mcp architecture (DeepWiki)](https://deepwiki.com/mikechambers/adb-mcp) · [AI integrations with Photoshop, InDesign and Premiere Pro (Mike Chambers)](https://mikechambers.com/blog/post/2025-06-06-exploring-ai-integration-with-adobe-photoshop-indesign-and-premiere-pro) · [indesign-uxp-server](https://github.com/theloniuser/indesign-uxp-server)
  - Export: [background export](https://community.adobe.com/t5/InDesign/InDesign-CS5-PDF-export-status/td-p/3313515) · [IDML timing, 878 pages](https://community.adobe.com/t5/indesign-discussions/cs6-cc2018-performance-of-opening-saving-idml-with-many-pages/m-p/9678614)
  - Books: [book with IDML](https://community.adobe.com/questions-671/problems-creating-book-with-idml-840250)
  - IDML IDs: [Self IDs](https://community.adobe.com/t5/indesign/reference-between-indd-and-idml/m-p/4530080) · [ID stability](https://community.adobe.com/t5/indesign-discussions/are-textframe-ids-immutable/m-p/14436981)
  - Share for Review: [versioning](https://community.adobe.com/questions-671/share-for-review-online-versioning-and-commenting-843447) · [comment loss](https://community.adobe.com/t5/indesign-discussions/indesign-share-for-review-update-the-link-deletes-comments/m-p/12953909)
  - Other: [IDML compare tool beta](https://community.adobe.com/questions-671/compare-two-indesign-files-after-translation-seeking-idml-testers-1641647) · [InDesign 22 on Windows on ARM](https://community.adobe.com/announcements-670/adobe-indesign-and-incopy-22-0-now-run-natively-on-windows-on-arm-snapdragon-x-1654368)
- Other: [CS5 scripting DOM (asynchronousExportFile)](https://www.indiscripts.com/blog/public/data/so-what-s-new-in-indesign-cs5-scripting-dom/en_ID-CS5-DOM-WhatsNewObjects.pdf) · [InDesign 2026 export issues](https://indesign.uservoice.com/forums/601180-adobe-indesign-bugs/suggestions/50666021-id2026-export-issues) · [.indb file info](https://fileinfo.com/extension/indb) · [ExifTool on INDD XMP](https://exiftool.org/forum/index.php?msg=51256) · [XMP NPages](https://forum.enfocus.com/viewtopic.php?p=15537) · [Okapi: track changes in IDML](https://gitlab.com/okapiframework/okapi/-/issues/627) · [Okapi IDML filter](https://okapiframework.org/wiki/index.php/IDML_Filter)
- Signing and distribution: [Gatekeeper in macOS Sequoia (Apple)](https://developer.apple.com/news/?id=saqachfa) · [Gatekeeper and notarization in Sequoia](https://eclecticlight.co/2024/08/10/gatekeeper-and-notarization-in-sequoia/) · [Apple Developer Program](https://developer.apple.com/programs/whats-included/) · [Hardened runtime](https://developer.apple.com/documentation/security/hardened-runtime) · [Apple Events entitlement (Apple forums)](https://developer.apple.com/forums/thread/750802) · [Ad-hoc signing and privacy permissions (Apple forums)](https://developer.apple.com/forums/thread/795739) · [Homebrew 5.0 and quarantine](https://workbrew.com/blog/homebrew-5-0-0) · [UXP: distribute independently](https://developer.adobe.com/uxp/guides/how-to/distribution/independent-distribution/) · [UXP: install a plugin](https://developer.adobe.com/uxp/guides/how-to/distribution/install/) · [UXP: package a plugin](https://developer.adobe.com/uxp/guides/how-to/distribution/package/) · [UPIA from the command line](https://blog.developer.adobe.com/how-to-install-uxp-plugins-using-command-line-tools-a6a62ca4cb1a) · [UPIA install reports](https://forums.creativeclouddeveloper.com/t/whats-your-experience-when-distributing-installing-ccx-files-it-looks-to-me-like-the-normal-flow-sometimes-does-not-work/11465) · [InDesign UXP scripting](https://developer.adobe.com/indesign/uxp/scripts/) · [UXP and AppleScript (forum)](https://community.adobe.com/t5/indesign-discussions/how-to-run-applescript-quot-scpt-quot-file-from-javascript-uxp/m-p/13983711) · [Apple silicon signing (Apple security guide)](https://support.apple.com/guide/security/secebb113be1/web) · [TN3179: local network privacy](https://developer.apple.com/documentation/technotes/tn3179-understanding-local-network-privacy) · [Homebrew casks and quarantine](https://github.com/orgs/Homebrew/discussions/4302) · [yabai: sign with a self-signed certificate](https://github.com/koekeishiya/yabai/wiki/Installing-yabai-%28from-HEAD%29) · [Permissions lost after every build (Apple forums)](https://developer.apple.com/forums/thread/819406) · [The TCC cdhash trap](https://nickboy-github-io.pages.dev/posts/tcc-cdhash-trap/) · [Keychain prompt after an app upgrade (Apple forums)](https://developer.apple.com/forums/thread/98484) · [Keychain partition lists (HackTricks)](https://book.hacktricks.xyz/macos-hardening/macos-red-teaming/macos-keychain) · [Resolving Gatekeeper problems (Apple forums)](https://developer.apple.com/forums/thread/706379)
- Converters and products: [IDMarkz review](https://creativepro.com/inreview-idmarkz/) · [ID2Office](https://www.recosoft.com/products/id2office) · [InDesign Server price listing](https://m.cdw.com/product/adobe-indesign-server-premium-for-enterprise-subscription-renewal-1-ser/5985290) · [WoodWing versions](https://helpcenter.woodwing.com/hc/en-us/articles/360041448771) · [vjoon K4 14](https://vjoon.com/resources/press-releases/k4-version-14) · [Version Cue](https://creativepro.com/details-adobes-version-cue-plans/) · [Anchorpoint file locking](https://www.anchorpoint.app/features/file-locking) · [Perforce for designers](https://www.perforce.com/blog/vcs/version-control-for-designers) · [PageProof Smart Compare](https://help.pageproof.com/en/articles/1849787-use-smart-compare-to-analyze-proof-versions) · [Filestage auto-compare text](https://help.filestage.io/en/articles/6531702-auto-compare-text) · [Ziflow compare](https://help.ziflow.com/hc/en-us/articles/30725270836372)
