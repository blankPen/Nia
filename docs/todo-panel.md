# Todo panel

The agent's checklist is a tray above the composer, not just a `Todo · 2/5 done`
chip in the transcript. It follows the latest checklist of the selected chat and
shows what is being worked on without scrolling.

Screenshots: [`docs/screenshots/todo-panel/`](screenshots/todo-panel/).

## Data

Every harness that plans writes the *whole* list on each update, so the panel
needs no history, only the latest `ToolCall::Todo` part.

| Harness | Source | In-progress |
| --- | --- | --- |
| Claude | `TodoWrite` | `in_progress` |
| OpenCode | `todowrite` | `in_progress` |
| ACP (Gemini, Cursor, Devin, ...) | `plan` update, id `LIVE_PLAN_TOOL_ID` | `in_progress` |
| Codex | `turn/plan/updated` (`update_plan`), id `LIVE_PLAN_TOOL_ID` | `inProgress` |
| Codex | legacy `todoList` item | not exposed |
| Cursor | `updateTodos` | `status` string, when present |

`TodoItem` is `{ text, done, status? }` (`crates/proto/src/agent.rs`).

- `done` is unchanged and stays authoritative for completion.
- `status` (`pending | inProgress | completed`) is additive and serde-defaulted. It
  is written **only for an in-progress item**, so every other item serializes
  byte-for-byte as before and old builds, iOS and the retired edge's
  `session-doc` mirror ignore it. A missing or unrecognised value derives from
  `done`; an unknown future status never fails the whole tool call.
- Use `TodoItem::new(text, status)` to keep `done` and `status` consistent and
  `item.status()` to read the effective value.
- `cancelled` (OpenCode) decodes as pending: it is not done and not being worked on.

The ACP and Codex plan updates reuse one tool id, so the fold refreshes the same
part in place within a segment and appends a new one in the next segment. The
engine's stale-echo filter exempts that id, and "latest part wins" is the panel's
contract (`latest_todo`). An empty list clears the panel.

## Behaviour

On the desktop the checklist is the **Todo** tab of the composer deck
(`apps/zgx/ui/ds/composer_dock.luau`, data from
`apps/zgx/ui/screens/chat/asks.luau` and `screens/chat/composer.luau`), beside
the queue, running tasks/subagents and alerts.

- **Scope.** Todo parts of the chat's own transcript only. Subagent traffic lives
  in separate docs and never reaches it. Hidden when the chat has no todo.
- **Folded.** A pill reads `Todo · 2/5 · <in-progress item>`; a finished list
  reads `Todo · 5/5 · All done`. A plan that arrives while nothing is open opens
  itself; a plan whose work is done folds itself once the turn is idle.
- **Expanded.** Every item, in the agent's order, with a status glyph: check
  (success), working ring (in progress and the turn is live; a still ring when
  idle, so a stopped run does not look busy), empty ring (pending). Completed
  items recede, the current item is the brightest.
- **Long lists.** A long plan folds to the step in progress and its neighbours,
  with `N earlier` / `N later` rows opening the rest in place. Items are never
  reordered.
- **Open state.** Per chat, in memory for the app run; the repo keeps no
  per-chat UI state on disk. A tab whose work is done folds itself, including
  when a new turn starts on an old finished list.
- **No focus stealing.** Nothing here takes focus; updates only re-render.
- **Accessibility.** The header, dismiss and fold rows are buttons/tabs with
  `aria_label`, tab stops and a focus ring, activated by Enter/Space.
- **Motion.** Fades and the shared mini glyph spinner follow the global
  reduce-motion flag, which also covers the pause-in-background setting.

The transcript chip keeps working: `Todo · 2/5 done`, and its expanded detail marks
the current item `[~]` (`[x]` done, `[ ]` pending).

## Performance

The composer re-renders far more often than the transcript changes, so the
latest plan is derived from the transcript revision rather than rescanned on
every render. The scan walks back from the newest entry and stops at the first
todo.

## Testing

```sh
cargo test -p nia-proto todo_item_tests
cargo test -p nia-harness            # normalizers: claude, opencode, acp, codex, cursor
cargo test -p nia-doc todo
scripts/dev.sh ui 'composer deck'
```

Live: `NIA_HARNESS=mock NIA_MOCK_TODO=1 NIA_MOCK_DELAY_MS=900` (see
`CONTRIBUTORS.md`) walks an 8-item list through every state.

## Not done

- Mobile (iOS/Android) panel: a later PR in the stack.
- The `[x]` / `[ ]` rendering in MCP `read_chat` and the mobile transcript does not
  yet distinguish in-progress.
