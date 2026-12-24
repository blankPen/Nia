# Themes

A theme is the colours Nia's window wears. It's only colours, so it works with any template, and it can't run anything. The person picks one for light and one for dark (Settings → Themes, or Settings → Appearance). Agents read, make, change and switch themes with Nia's MCP tools; this guide is the whole reference.

## Editing in Settings

Choose **Customise colours** in **Settings → Appearance** or **Settings → Themes**. A separate window starts with the current light and dark palettes. To start with a specific theme, use its **⋯ → Customise colours** menu. The main window remains interactive and shows every valid colour as you edit. Turn off **Live preview in main window** to compare with the original. Cancel, Escape and the native close button discard the preview.

**Smart palette** uses three colours for the selected scheme. Whole theme and UI only start with accent, window and text. Code only uses keyword, string and function. Terminal uses background, blue and green. Change an anchor to see the result immediately, or select Generate to use the existing anchors. Undo palette restores the start of this round for that scheme. Starting another generation scope replaces the undo point. A manual edit clears it. The saved result is a normal editable palette.

Select **Window** in Whole theme or UI only. The picker keeps your input and the preview shows the resulting window and panel colours. In light mode the generator brightens the panels. If the two surfaces are too close, it blends a little accent and text colour into the outer window to keep it darker. You can still edit the two colours independently in the UI tab.

**Frosted glass** uses the colour difference between each panel and the window, and between each group and its panel, to tint the glass. Strong colour shifts are reduced to keep the desktop visible through stacked surfaces. Turning glass off restores the saved fills. This applies to existing themes as well as live previews.

**Save and apply** adds a personal theme and selects its available schemes in one step. Saving in a different mode from the starting one sets that appearance. Editing an accent while a fixed preset is selected previews the theme accent and switches to the theme default on save. The editor indicates either preference change before applying it.

See the [Chinese colour guide and audit](theme-colors.zh-CN.md) for field mappings, inherited tokens and review results.

## The tools

- **`list_themes`**: every theme, with its `id`, `name`, where it comes from (`built in`, `a template's`, `yours`), whether you can change it (`editable`), its variant for each scheme (`variants: { light?, dark? }`) and which schemes it's worn for now (`in_use`). `wearing` says what each scheme wears now.
- **`get_theme { id }`**: a theme's colours, a palette for each scheme it has, in the shape the next two take. `adjusted` lists what the window moves to keep it legible.
- **`create_theme { name, light?, dark? }`**: a new theme of yours from palettes (one at least). Or **`create_theme { name?, vscode }`** from a VS Code colour theme's JSON (`colors`, `tokenColors`, `type`), through the importer Settings → Themes uses.
- **`update_theme { id, name?, light?, dark? }`**: change one of yours. A palette replaces that scheme's; `null` takes it away. Its ids stay the same, so while it's worn the window restyles at once.
- **`delete_theme { id }`**: yours only. A scheme it was worn for goes back to the template's theme, or to Nia's.
- **`use_theme { id, slot? }`**: wear it. `slot` is `"light"`, `"dark"` or `"both"` (the default: each scheme it has).

Built-in themes and a template's own theme are read-only. To change one, copy it: `get_theme`, edit the colours, then `create_theme` with a new name.

"Make me a theme and switch to it" is two calls: `create_theme`, then `use_theme` with the `id` it returns.

## A palette

One scheme's colours. Each is `#rrggbb` (or `#rrggbbaa`).

| Field | What it colours |
|---|---|
| `background` | the window |
| `raised` | mixed into menus and the dark composer |
| `text`, `muted`, `faint` | body text, quieter text, the faintest text |
| `accent` | the accent: buttons, links, the focus ring |
| `danger`, `warning`, `success` | the tones |
| `syntax` | 12 code colours, in order: comment, keyword, string, number, type, function, property, variable, punctuation, tag, attribute, invalid |
| `shell`, `card` | optional: frosted chrome and the card base for menus and input surfaces (default to the window) |
| `pane` | optional content panels, settings panes and sidebars |
| `group` | optional grouped settings, Git and comment cards |
| `popup` | optional dialogs, sheets, menus and command palette, each with its own glass opacity |
| `field` | optional form fields and their hover and glass treatments |
| `info` | optional information tone, defaults to the sky series |
| `series` | optional array of six chart colours in teal, amber, rose, violet, lime and sky order |
| `terminal`, `ansi` | optional: the terminal's background and its 16 colours (black, red, green, yellow, blue, magenta, cyan, white, then the bright ones) |

Omit an optional surface to preserve the original material recipes. Older themes have no `series`. They read ANSI cyan, yellow, red, magenta, green and blue, using the bright set on dark. The editor preserves these colours when editing ANSI and preserves the information tone when editing a series.

When customising Nia itself, the editor records `inheritNia: true` on each derived palette. The window then applies only changes relative to Nia’s seeds over the hand-authored theme, preserving the original treatments for unchanged colours. On edits to the accent or danger fill, `autoInk` pairs button text with the new fill. Omitting the flag retains the old treatment. Other palettes continue to use the full mapping.

A minimal dark palette:

```json
{
  "background": "#14181f", "raised": "#232a35",
  "text": "#d8dee9", "muted": "#a3acb9", "faint": "#7c8594",
  "accent": "#7aa2f7", "danger": "#f7768e", "warning": "#e0af68", "success": "#9ece6a",
  "syntax": ["#5c6773", "#c792ea", "#c3e88d", "#f78c6c", "#ffcb6b", "#82aaff",
             "#d8dee9", "#d8dee9", "#a3acb9", "#f7768e", "#ffcb6b", "#f7768e"]
}
```

So `create_theme { "name": "Harbor", "dark": { …that… } }` makes a dark-only theme. Give `light` too for both.

## Legibility

The contrast checks include explicit panel, group, popup and field backgrounds. A single ink may miss its target on mixed light and dark surfaces, especially over wallpaper. Text needs 4.5:1 against every surface, and the faintest text 3:1. Fills need 3:1 on the window, and each tone's words 4.5:1. Code colours need 4.5:1, with comments and punctuation at 3:1. An ink that's too faint is moved toward black or white until it reads. Your colours are kept as you wrote them; `adjusted` (`{ scheme, role, from, to, min }`) says what the window wears instead. If you'd rather choose, change those colours and save again.

## Where it's kept

This device's: `theme-library.json` (your themes) and `theme-choice.json` (what each scheme wears) in Nia's data folder. Another of your devices has its own. A template's own theme is its `theme.luau` (docs/templates.md, Colours and themes).
