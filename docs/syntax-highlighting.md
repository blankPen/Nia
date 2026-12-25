# Syntax highlighting

Nia has two highlighters: the zgx desktop's Luau highlighter and the Rust
`nia-syntax` crate used by the mobile core.

## Desktop (`apps/zgx/ui/ds/syntax/`)

The desktop highlights in Luau, inside the design system:

- `ds/syntax/init.luau` maps a fence tag or file extension to a language id
  (aliases such as `rs` → `rust`, `ts` → `typescript`, `py` → `python`).
- `ds/syntax/code.luau` holds the C-like languages over the shared lexer
  `ds/syntax/lex.luau`; `ds/syntax/markup.luau` covers shell, CSS, YAML, diff
  and HTML.
- Colours come from the theme's `nia.syntax.*` tokens, so they follow the
  selected theme and surface treatment.

It is used by `ds/code_editor.luau` (Files source editing, where zgx
re-highlights from the edited line and the state a line leaves), `ds/code_view.luau`,
`ds/file_viewer.luau`, `ds/git.luau` (diffs) and `ds/markdown.luau` (fenced
code blocks). Unknown languages, oversized sources and malformed input stay
plain; highlighting changes foreground colour only, never font, weight, style,
wrapping or geometry. `streaming_code_block.test.luau` and `git_diff.test.luau`
cover the rendered paths.

To add a desktop language: add a rule table in `code.luau` (or a module beside
`markup.luau`), register it in `highlighters`, add its aliases/extensions in
`init.luau`, and add a token test in `apps/zgx/ui/tests/`. Run:

```sh
scripts/dev.sh ui 'syntax'
scripts/dev.sh ui 'code block'
```

## Mobile (`crates/syntax`, `nia-syntax`)

The mobile core keeps a Tree-sitter highlighter in the pure `nia-syntax`
crate. It detects languages, runs pinned Tree-sitter grammars and queries, and
returns sorted, non-overlapping UTF-8 byte spans relative to each source line.
`crates/mobile/src/layout/markdown.rs` maps the neutral `HighlightKind` values
to `ColorRole::Syntax*` roles when laying out Markdown; the parser never
depends on a UI toolkit or colours. `DEFAULT_MAX_SOURCE_BYTES` is 1 MiB and
`DEFAULT_MAX_SPANS` is 200,000; the mobile Markdown path additionally skips
highlighting sources over 64 KiB.

### Query composition and ownership

Derived grammars must explicitly compose every compatible base and extension
query in base-to-extension order. JavaScript uses the JavaScript query, JSX adds
the JSX extension, TypeScript adds the TypeScript extension to JavaScript, and
TSX combines all three. Query extensions must not be treated as standalone
highlight definitions.

Kotlin uses `crates/syntax/queries/kotlin/highlights.scm`, a project-owned query
written for the AST of the pinned `tree-sitter-kotlin-ng` version. Changes to
that grammar require compiling the query and rerunning the token-to-`HighlightKind`
quality fixtures before updating the pin.

Injection registries are closed per parent language. Containerfile/Dockerfile
accepts only the bundled Bash, JSON, YAML, and TOML children advertised by its
upstream injection query; unsupported names such as XML and `comment` remain
parent-highlighted or plain. Markdown and HTML keep their own independent child
registries.

### Adding a grammar to `nia-syntax`

1. Review the parser, generated sources, and queries' licenses. Pin an exact
   crate version in `crates/syntax/Cargo.toml` and add it to
   `THIRD_PARTY_NOTICES.md`.
2. Add aliases, extensions, exact filenames, and any unambiguous shebang to the
   central registry in `crates/syntax/src/lib.rs`.
3. Add its `HighlightConfiguration` using official compatible queries or a
   clearly documented project-owned query. Compose inherited queries explicitly,
   map new capture vocabulary to an existing `HighlightKind`, and never expose
   capture names to the theme.
4. Add a minimal distinctive fixture to the ABI/query-load table and
   token-to-role fixtures for visual quality. If the language supports
   injections, register only known child parsers and keep unknown injected
   languages plain.
5. Run `cargo test -p nia-syntax` and `cargo test -p nia-mobile --lib`.

Do not add language-specific parsing to a renderer. Unknown languages, binaries,
oversized sources, incompatible queries, and parse failures must remain plain.
