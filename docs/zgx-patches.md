# Two fixes that belong to zgx, not to Nia

Nia's interface is zgx (our fork: https://github.com/blankPen/zgx, of upstream
https://github.com/zeronsh/zgx), pinned by revision in
`apps/zgx/Cargo.toml` (every `zgx*` and `winit` dependency sits on the same
rev). Two of the problems a Chinese input method brings live in zgx (and in the
winit it vendors), not in Nia. **Both are fixed in our fork**; this file says
where, so neither is done twice.

## The punctuation the input method transformed — landed

Touches `vendor/winit/src/platform_impl/macos/view.rs` (zgx vendors winit).

**What it looks like.** In the main composer, typing a Chinese comma 「，」 or a
Chinese enumeration comma 「、」 with the input method on puts an ASCII `,` or
`/` in the draft. The IME did the right thing: the key it saw was `,` or `/`,
and it committed the punctuation that means the same in Chinese. The app threw
that commit away and took the raw key instead.

**Why.** winit's macOS `insertText:` only commits when the view has marked
text:

```rust
// Commit only if we have marked text.
if unsafe { self.hasMarkedText() } && self.is_ime_enabled() && !is_control {
```

A punctuation commit comes with no marked text at all — the IME composed
nothing, it only transformed the key — so the commit was dropped here and the
key event (`event.rs` / `keyboard_input.rs`) reached the application as the
ASCII `,` or `/`.

**How it landed.** zgx commit `d5ace55e` ("An input method's punctuation
reaches the editor as the input method wrote it"): the commit is accepted
whether or not there is marked text, and the input method is told apart from a
plain keyboard layout with Carbon (`TISPropertyInputSourceType`) — a keyboard
layout's own commit is not a composition and is not taken twice.

A local patch had been prepared for this (`zgx-ime-punctuation.patch`, keyed on
winit's `key_characters`); Carbon's answer replaced it, and the patch file was
removed.

## The atoms of a text with a composition in it — landed

Touches `crates/zgx/src/widgets.rs`.

**What it looks like.** The execution log shows

```
something went wrong: end byte index 146 is not char boundary...
```

while a Chinese text is typed in the main window and a slash command is
started (`/`): the slash command's atoms (its name, its arguments) are laid
out over the draft, and the layout reads the draft at a byte offset that is
not on a character boundary.

**Why.** zgx keeps the atoms' ranges over the *committed* text, but the text
that shows is the committed text with the IME's composition (`preedit`) in it.
The composition sits at the cursor, so every atom after it is at a byte offset
that belongs to the committed text but not to the shown one: the layout slices
the shown text at that offset, and a Chinese character (three bytes) cut in
two is the panic.

**How it landed.** zgx commit `ae4ca88f1` ("An atom's range over the text that
shows, not the committed text"): the atom spans are made over the text that
shows (`composed_text`: the committed text with the composition in it, and
where the composition sits), and every atom's range is moved by the
composition's length when it sits after it (`shown_range`). The line cache's
atom spans are keyed by the composition's place as well, so they are made
again when it moves, and the atom icons follow the same range.

The local patch that carried this (`zgx-atom-preedit-spans.patch`) was made
against an older rev and did not apply to the pinned one; the change was made
in the fork directly, and the patch file was removed.

## Where the pinned rev stands

| rev | what it carries |
|---|---|
| `d5ace55e` | the input method's punctuation reaches the editor |
| `ae4ca88f1` | an atom's range over the text that shows — **the pinned rev** |

Both are on our fork's `main`. Upstream `zeronsh/zgx` has neither yet.

## Changing zgx

1. Make the change in the fork (it is ours; no pull request needed), then
   test it there:

   ```sh
   git clone git@github.com:blankPen/zgx.git && cd zgx
   cargo test -p zgx --lib
   ```

2. Move the rev in `apps/zgx/Cargo.toml`: every `zgx*` and `winit` dependency
   shares one rev, so they move together, and `apps/zgx/Cargo.lock` is updated
   with it.
