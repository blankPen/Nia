# Appshots

Appshots capture an application window on the desktop and stage it in a composer
for review before sending. Enable the feature in **Settings → Appshots**, choose
a global shortcut and destination, and optionally enable capture sound. Invoke
the shortcut while another application is focused. Invoking it inside Nia is
ignored. No message is sent automatically.

## Platforms and permissions

- macOS uses ScreenCaptureKit with a bounded CoreGraphics fallback. Screen
  Recording permits pixels; optional Accessibility permission adds application
  text. The source accessibility window is retained before asynchronous capture.
- Linux supports X11 capture and compatible screenshot portals. Portal capture
  requires an advertised window target; cancellation ends the operation. Once a
  portal request starts, failure does not silently fall through to X11 capture.
  X11 text enrichment requires matching native window, process, title, and
  retained AT-SPI object identity. Portal captures omit accessibility text because
  the selected native window cannot currently be verified.
- iOS displays desktop Appshots received through the existing attachment
  transport. It does not capture other iOS applications. Windows capture is not
  implemented.

Optional accessibility collection has a 900 ms budget. Linux races enrichment
against the overall deadline; macOS applies the remaining timeout to each queried
AX element. If enrichment is unavailable, the screenshot remains usable.
Native fallback dimensions are checked before acquisition, actual dimensions
before encoding, and encoded bytes before copying into Rust.

## Presentation and delivery

Composer and transcript cards identify the application and window, show a
contained preview, and open the full image on activation. macOS uses the locally
installed application icon where available; other clients use a source icon.
Accessibility text is agent context, not visible message text.

Queued images use small cropped thumbnails. Narrow desktop windows show one
thumbnail with an additional-image count; desktop actions retain their fixed
slots when modifier hints appear. iOS uses one thumbnail, an image gallery, and
44-point edit/send/menu targets. Its queue scrolls after three rows.

Visible desktop queue thumbnails have their own bounded lifecycle, independent
of eviction from the full-image cache. Full images load when opened. Failed
previews require user activation to retry. iOS retains prepared thumbnails while
their rows are realized. Queue editing preserves the original Appshot context
and attachment references on both clients.

Capture and settings belong to the viewer's UI. Sending uses the existing
attachment upload/host acknowledgement flow and prompt context; no RPC or
persistent schema migration is introduced. Existing settings deserialize with
backward-compatible defaults. Appshots setup controls support Tab/Shift-Tab,
Enter/Space, accessible names and state, and visible keyboard focus.

## Implementation and validation

On the desktop, capture, settings and the composer chip belong to zgx:
`apps/zgx/src/appshots/{mod,macos}.rs` (capture, permissions and files),
`apps/zgx/src/settings.rs` (per-device settings), and
`apps/zgx/ui/screens/chat/appshots.luau` (composer staging and destination).
The Luau suite `apps/zgx/ui/tests/appshots.test.luau` covers landing on an
open or new session, the staged 96 MB budget, failed captures, reload
deduplication, chip/lightbox presentation and the context block
(`scripts/dev.sh ui 'appshot'`).

Native capture permission dialogs, real desktop focus changes, interactive
Linux portals, VoiceOver, and physical remote-device delivery still require a
live pass; the fixtures do not establish them. iOS's `-demo -appshots` fixture
supplies neutral images; `AppshotUITests` verifies portrait/landscape
presentation, image opening, the gallery, and queue actions. Neither fixture
sends an agent prompt.
