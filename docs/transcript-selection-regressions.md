# Streaming selection and prompt expansion

Text selection now releases automatic viewport following at mouse-down and
materializes the current list position. A stream burst can no longer remove
the drag anchor before the first mouse move. Selection retains the runway;
edge scrolling and returning to the live tail use the existing navigation paths.

Show more adds the prompt's revealed height to the reservation, using the
prompt's resize curve. Show less reverses it. Expanding the prompt therefore
does not count as assistant output or permanently retire the runway. Real
output still consumes the reservation, including when the prompt is expanded.

## Native recordings

- [Show more, Show less, and retained runway during streaming](https://github.com/user-attachments/assets/55162a94-8b6b-4725-9bfd-e67b173799c8)
  (43 seconds): expand and collapse the prompt, apply downward wheel input,
  select live text, and continue streaming with the reserved space intact.
- [Select an overflowing live reply, then resume scrolling](https://github.com/user-attachments/assets/aa4c50dc-a7c9-4b84-a02b-63da3809e877)
  (38 seconds): hold a paragraph selection while more code arrives, release,
  jump to the live tail, and scroll up and down during the same turn.

These are native Linux/X11 recordings at 1280×800 using Xvfb and software
Vulkan, with four renderer workers. Both runs submitted through the composer
and replayed deterministic Claude adapter events without model API calls.
The long replay was briefly paused to position the pointer, then resumed at
mouse-down before the first drag movement, exercising the burst regression.
Both replay runs completed successfully. These are functional recordings,
not performance benchmarks or native macOS validation.

The recorded release binary has SHA-256
`d304b603cc56575742d05e1b09fc722e74e884ffdec191abac220f3f81990e5c`.

## Automated validation

The desktop transcript and runway live in `apps/zgx/ui/ds/transcript.luau` and
`apps/zgx/ui/screens/chat/`. Luau tests use the zgx test host and real pointer
and wheel input:

```sh
scripts/dev.sh ui 'transcript'
```

They cover a burst between mouse-down and the first drag movement, selection
across streaming and completion, expanding/collapsing a live prompt, leaving
and returning to the tail, runway geometry, wheel escape and re-sticking,
resizes, and completion shrinkage. The native recordings above were taken on
the earlier GPUI desktop and are kept as functional evidence, not as evidence
about zgx rendering.

Replay with `scripts/resource-profile.mjs` and `scripts/replay-claude.py`:
use `scripts/fixtures/transcript-selection-stream.jsonl` at 1200 ms per delta
for the short turn, or `scripts/fixtures/resource-stream.jsonl` at 300 ms per
delta for overflow. Set `NIA_PROFILE_SUBMIT_UI=1`; the short-turn prompt
must be long enough to expose Show more.
