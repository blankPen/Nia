# Browser profiles and login persistence

The embedded browser keeps persistent website data on Linux and macOS 14 or
later. Closing tabs or restarting Nia does not deliberately clear persistent
cookies, localStorage, or IndexedDB. A website can still expire/revoke a login,
and session-only cookies are not converted into persistent cookies.

| Action | Linux and macOS 14+ | macOS 12/13 |
| --- | --- | --- |
| Switch tabs or hide the panel | Keeps website data | Keeps website data |
| Close all browser tabs, then reopen | Reuses the profile | Reuses its in-memory store while the profile context lives |
| Restart Nia | Reopens persistent data | Loses temporary data |
| Switch Nia profile | Opens a separate store; returning recovers saved data | Opens a separate temporary store |

On Windows the embedded browser uses WebView2 in the zgx window
(`ui.webview`, enabled in zgx-desktop); WebView2's user-data folder provides
the same per-profile persistence. Platforms where no embedded webview is
available fall back to opening links in the default external browser.

## Identity and storage

Tabs and windows in one Nia process share the same browser context for the
same profile. Chat, project, repository, and navigation changes do not choose a
new profile. Local workspace identity uses the local device ID. Signed-in
identity uses workspace scope, user ID, and organization ID. Local, synced, and
development scopes stay separate. Signing out/unresolving the identity closes
the old tabs without deleting their saved website data.

Website data stays on the UI device, including when viewing a remote engine's
chat. Browser data is not part of Nia's workspace synchronization.

On Linux, storage lives under:

```text
{NIA_DATA_DIR or ~/.nia}/browser/{profile-hash}/
  cookies.sqlite     # WebKitGTK's persistent cookie database
  data/              # localStorage, IndexedDB and other website data
  cache/             # disposable WebKit cache
  profile.lock       # prevents a second helper from using the same profile
```

The profile hash is derived from identity, not a raw user-supplied path. New
directories/files are private to the OS user. The helper executable remains in
`$XDG_CACHE_HOME/nia/browser` (or `~/.cache/nia/browser`); deleting that
executable cache does not clear logins.

The Linux helper stays alive between tabs while its profile context lives. On
normal teardown the parent closes its command pipe, and the helper destroys
pages and waits for pending cookie operations before leaving its event loop.
The parent allows three seconds before forced termination. Another process
opening the same profile gets an explicit error instead of a concurrent writer.
Startup runs on a dedicated background thread, including executable extraction,
profile coordination and the bounded ten-second handshake. Navigation keeps the
UI responsive and shows a loading state until initialization finishes. If the
address changes during startup, the latest address is loaded; closing the tab
cancels delivery of its pending result. Startup/storage failures are shown on
the browser page; they do not silently select temporary storage.

On macOS 14+, WebKit manages storage in the app's website-data location. Nia
uses a named `WKWebsiteDataStore` with a stable UUID derived from the canonical
Nia data directory and profile identity. The app bundle identifier and data
directory must stay stable to reuse the same store. Separate installations and
test data directories select separate stores. Copying/removing Nia's data
directory does not copy/remove the WebKit-managed stores.

macOS 12/13 only exposes one default persistent WebKit store. Nia keeps its
isolated temporary stores on these versions and displays a notice explaining
that keeping logins requires macOS 14+ or the default external browser. It does
not put unrelated accounts in the single default store.

References: [WebKit profile APIs](https://webkit.org/blog/14423/building-profiles-with-new-webkit-api/),
[WebKitGTK cookie persistence](https://webkitgtk.org/reference/webkit2gtk/stable/method.CookieManager.set_persistent_storage.html).

## Current implementation and validation

The embedded browser on the desktop is zgx-desktop's webview (`ui.webview`),
used by `apps/zgx/ui/screens/panel/browser.luau`; its settings, per-account
cookie profile and history live in `apps/zgx/ui/screens/panel/browser_data.luau`
and `apps/zgx/ui/screens/settings/browser.luau`. The per-platform website-data
store is owned by the platform webview (WebKit on macOS/Linux, WebView2 on
Windows) rather than by Nia's engine.

```sh
scripts/dev.sh ui 'browser'
scripts/dev.sh ui 'browser settings'
```

The Luau suites cover tab/profile ownership, switching profiles with live
pages, login persistence settings, download handling and webview load errors.
A manual check should sign in on a loopback/local site, close all tabs, restart
the app, revisit the site, switch profiles and return, on each desktop platform
(macOS 14+, Linux with WebKitGTK, Windows with WebView2).

The tests use synthetic tokens, not personal accounts. A manual GitHub/mail
check should sign in, close all tabs, restart Nia, revisit the site, switch
Nia profile, and return. Website-specific OAuth, MFA, expiry, or embedded
browser restrictions remain separate from storage persistence.

This change does not add password autofill, tab restoration, login import from
another browser, or a browsing-data deletion UI. Sessions already lost under
the old temporary configuration cannot be recovered; users must sign in again.
