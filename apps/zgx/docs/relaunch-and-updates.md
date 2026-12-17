# Reload Nia, Restart to update, and the engine service

The desktop app does not link the engine. It reaches it over localhost IPC
and starts it (via `src/engine/manager.rs`) when nothing answers. The engine
runs as a child process of the app launch (Nia.app) or detached in
development. Historically both "Reload Nia" and "Restart to update" only
replaced the app process: the old engine kept running and the new app simply
reconnected to it. After an app update that left the new interface talking to
the previous version's engine.

Both restarts now stop the engine the app started, and the fresh app starts
the engine binary on disk (the new bundle's after an update).

## The two paths

### Reload Nia (`app.relaunch`, palette "Reload Nia", shortcut `shell.reload`)

- UI: `ui/screens/shell/palette.luau` and `ui/screens/shell/init.luau`
  invoke `app.relaunch` (also the `nia-v2` template).
- Host: `src/main.rs` registers `app.relaunch` as an async action calling
  `relaunch::restart` (`src/relaunch.rs`).
- `relaunch::restart` asks the engine which build it is and how many chats are
  working (`EngineInfo`, `QuitCheck`), stops it through `Engine::stop_prepared`
  (`src/engine/mod.rs`), then asks for a relaunch (`relaunch::ask`). The
  supervisor's spawn loop is held (`hold_spawn`) until this process exits.
- `main` closes the windows, runs the quit hooks and spawns the fresh app
  (`relaunch::after_quit`); the fresh app's supervisor finds no engine (the old
  one has closed its connection and released `<data_dir>/engine.lock`) and
  starts the binary on disk.

### Restart to update (`about.apply` over a ready update)

- UI: `ui/screens/settings/about.luau` calls `about.apply`.
- Host: `src/about.rs` checks `Engine::gate_restart` before installing. If
  chats are working, the native confirmation is shown before anything changes.
- On install: `Desktop::install_for_restart()` applies the staged bundle
  (with `relaunch_after_exit("/usr/bin/open", bundle)`), then
  `Engine::stop_prepared` stops the old engine, then the app quits. The
  `relaunch_after_exit` helper waits for the app process to exit and opens the
  new bundle; the new app starts the engine from that bundle, so
  `EngineInfo.build` and the installed app match.
- The "already moved on" branch (`moved_on_to`: the new bundle was installed
  by another device's engine) takes the same stop-then-relaunch path.
- Installing a staged update on quit (`about::install_on_quit`, no relaunch)
  is unchanged: the next launch picks up the new bundle and stops/starts the
  engine as usual through the paths above.

## Working chats, bot workers, and safety

- `Engine::gate_restart` refuses to touch an engine this app did not start
  in development (`started_build` differs, or the config cannot start one);
  in the beta (`follows_bundle`) the app's own engine may always be stopped.
  An engine owned by another install is left running (`NotOurs`) and only the
  app relaunches.
- `QuitCheck.working` counts running turns, chats waiting for input,
  background runs, and bot worker chats (a worker is an ordinary top-level
  chat while it runs; a ticket waiting on its lease is picked up again by the
  bot scheduler after the restart). When it is non-zero the app shows a
  native confirmation (`src/restart_prompt.rs`, words supplied by
  `ui/screens/language.luau` via `app.restart_words`; localized in
  `ui/locales`). Cancel returns `cancelled` for `engine.restart` /
  `about.apply` (the update stays Ready) and leaves everything running for
  `app.relaunch`.
- On confirm, `stop_prepared` sends `AppQuitting { stopWork: true }` (the
  engine interrupts each working chat, which keeps its transcript; the chats
  can be continued after restart) and waits up to 20 s for the engine to
  finish and release its data dir. If it is still running, it falls back to
  `StopEngine` and waits 10 s. A timeout (`TimedOut`) is logged; the relaunch
  still proceeds so a stuck engine cannot block the app from quitting.
- `engine.restart` (the stale-engine "Restart to update" chip in
  `ui/screens/engine/update.luau`) uses the same `gate_restart` /
  `stop_prepared` / `restart_prompt::confirm` path, then releases the spawn
  hold so the supervisor starts the engine on disk in place.

## Not covered here

- The engine's self-update path (`crates/update` `SupersededRestart` and
  `managed_restart`) still has its own quiescence check; this work only
  changes the app-driven relaunch/update paths above.
- A real DMG upgrade of a signed Nia.app has not been exercised manually in
  this change; verified with unit tests, `zgx-check-test`, and the UI tests
  for `engine.update` and `shell.reload`.
