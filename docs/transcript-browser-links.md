# Transcript web links

Click an HTTP(S) link in an agent message to open and select a **new Browser tab** in that conversation. The right panel opens if necessary. Links in a subagent transcript belong to its containing conversation. A pending activation is discarded if the selected conversation has changed.

Right-click a link for **Open in Nia**, **Open in external browser**, or **Copy link address**. The same menu includes **Open links in Nia**, which controls normal click and Enter/Space activation and is enabled by default. The three explicit actions remain available regardless of that preference. Tab and Shift+Tab move through links and other controls when an input or completion menu does not consume the key. Enter or Space activates a focused link. Shift+F10 opens its action menu; arrows or Tab move through the actions, and Escape dismisses the menu.

A github.com pull request link follows **Open pull requests in** (Settings → General → Links) while Open links in Nia is on: **Pull request view** opens Nia's own view as a tab in the conversation's pane, **In-app browser** opens a new Browser tab, and **Default browser** opens the system browser. With Open links in Nia off, it opens in the system browser like any other link. **Open in Nia** opens the pull request view when that is the chosen destination, and a Browser tab otherwise.

Hover or keyboard focus shows the full destination, including when the Markdown label says something different. The compact tooltip fits the destination text up to 360 px, wraps long destinations, and scrolls within the window. Copy link address is available in the context menu. Opening that menu hides the tooltip and cancels pending hover disclosure until the menu closes. Inspecting a link makes no network requests. Scrolling the transcript, changing conversations, or removing a link dismisses its disclosure. So does a press anywhere else, which still reaches what was pressed, another link in the same message included.

Long web links are shortened with an ellipsis according to the actual available text width, including inside table cells. Navigation, destination disclosure, and Copy link address retain the complete URL. Text selection uses the original label: selecting an entire shortened URL copies the full URL, and selecting its visible prefix copies that prefix. Selecting across the ellipsis includes the omitted text. Labels, styles, and selection positions update when the window width or streaming content changes.

Only explicit HTTP(S) web addresses without embedded credentials, control characters, whitespace, backslashes, or malformed percent escapes can navigate. Rejected links never fall through to the OS opener. Workspace/file links keep their file-opening behavior. Markdown file previews also open web links in a new Browser tab belonging to the file's conversation, with the same explicit external/copy actions. File previews retain their local-file, anchor, and mail-link handling; their labels are not visually truncated.

macOS uses its integrated WebKit browser. Linux uses WebKitGTK and requires the [Linux browser runtime packages](reference/linux-browser.md). If that runtime is unavailable, the Browser tab displays an error; its external-browser button and the link's external action remain explicit alternatives. Platforms without an integrated implementation use the system browser for valid web links.

## Reproducible validation

The desktop implementation lives in `apps/zgx/ui/screens/chat/chat_links.luau`,
`file_links.luau`, `link_chips.luau`, `link_menu.luau` and
`apps/zgx/ui/ds/transcript.luau`; the embedded browser is
`apps/zgx/ui/screens/panel/browser.luau` over zgx-desktop's webview (WebKit on
macOS/Linux, WebView2 on Windows).

```sh
scripts/dev.sh ui 'markdown links'
scripts/dev.sh ui 'links'
scripts/dev.sh ui 'browser'
```

`markdown_links.test.luau`, `chat_links.test.luau` and
`browser_in_place.test.luau` / `browser_settings.test.luau` /
`browser_load_error.test.luau` cover link detection, file-path and line forms,
opening web links in Nia or the system browser, the link context menu,
clipboard content, rejected destinations, keyboard activation, selected-pane
ownership and tab switching. Native pointer feel and platform webview rendering
remain manual checks on macOS, Linux and Windows.
