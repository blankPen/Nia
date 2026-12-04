-- Scanning this Mac's agent session logs for projects to add — the engine's
-- `ScanLocalProjects` (crates/engine/src/project_scan.rs), through
-- src/projects.rs' `projects.scan`. One list, shared by setup's Projects
-- step and Settings → Projects' scan dialog: the session logs of Claude
-- Code, Codex and OpenCode, deduplicated to their git repositories (a
-- worktree folds into its main repository, temporary folders are left out).
--
--   scan.state:get()       "idle" | "scanning" | "ready" | "failed"
--   scan.found:get()       the engine's candidates, as it sent them:
--                          { { path, name, sources, lastActiveAt } }
--   scan.available:get()   those not a project on this Mac already
--   scan.selected:get()    which are ticked, by path (a table of booleans)
--   scan.selected_count    how many available ones are ticked
--   scan.truncated:get()   the engine dropped older candidates
--   scan.scan()            ask the engine (again); the five most recently
--                          used ones are ticked to start with
--   scan.reset()           forget the last scan: a dialog opens fresh
--   scan.set_selected(path, on), scan.select_all(on)
--   scan.import(done)      add the ticked folders one at a time; `done`
--                          with { imported, failed } (0, 0 with none ticked)
--
-- Projects already on this Mac are never offered: adding one again would
-- make a second project for the same folder. Nor is one this run of the
-- app has already added, even before the engine's project list catches up.

local sessions = require("@account/sessions")
local projects = require("@account/projects")

local M = {}

export type Candidate = { path: string, name: string, sources: { string }?, lastActiveAt: string? }

M.state = ui.state("project_scan_state", "idle")
M.found = ui.state("project_scan_found", {} :: { Candidate })
M.error = ui.state("project_scan_error", nil :: string?)
M.truncated = ui.state("project_scan_truncated", false)
M.selected = ui.state("project_scan_selected", {} :: { [string]: boolean })
M.importing = ui.state("project_scan_importing", false)
-- The ones this run of the app has added (by path), so a scan right after
-- an import doesn't offer them again, even if the engine's project list
-- hasn't caught up yet.
M.imported = ui.state("project_scan_imported", {} :: { [string]: boolean })

-- How many of the most recently used ones start ticked: one click adds a
-- likely set, not every folder the person has ever opened.
local PRESELECT = 5

-- A path as a key: no trailing separator.
local function key(path: string): string
	return (string.gsub(path, "[/\\]+$", ""))
end

-- The folders this Mac already has a project for, and the ones this run of
-- the app has just added.
local function taken(): { [string]: boolean }
	local out: { [string]: boolean } = {}
	for path in M.imported:get() do
		out[path] = true
	end
	local here = sessions.now:peek().here
	for _, p in sessions.now:peek().projects do
		if p.device == here and type(p.path) == "string" then
			out[key(p.path)] = true
		end
	end
	return out
end

-- What's offered: what the engine found, less this Mac's existing projects.
M.available = ui.computed(function(): { Candidate }
	local now = taken()
	local out: { Candidate } = {}
	for _, c in M.found:get() do
		if type(c.path) == "string" and c.path ~= "" and not now[key(c.path)] then
			table.insert(out, c)
		end
	end
	return out
end)

-- How many the ticked ones are among what's offered.
M.selected_count = ui.computed(function(): number
	local ticked = M.selected:get()
	local n = 0
	for _, c in M.available:get() do
		if ticked[key(c.path)] then
			n += 1
		end
	end
	return n
end)

-- Whether the import has a device to add to (the engine's answer).
M.ready = ui.computed(function(): boolean
	return sessions.now:get().here ~= nil
end)

-- Why a scan didn't go, in words.
local function why(err: any): string
	local word = if type(err) == "string" then err elseif type(err) == "table" or type(err) == "userdata" then err.message else nil
	if word == "offline" or (type(word) == "string" and string.find(word, "not connected", 1, true)) then
		return ui.t("settings.engine.offline"):get()
	elseif type(word) == "string" and word ~= "" and word ~= "failed" and #word <= 160 then
		return word
	end
	return ui.t("settings.projects.scan_failed"):get()
end

-- Which scan is current: a reset, or a newer scan, drops an answer on its
-- way from the engine.
local generation = 0

function M.reset()
	generation += 1
	M.state:set("idle")
	M.found:set({})
	M.error:set(nil)
	M.truncated:set(false)
	M.selected:set({})
	M.importing:set(false)
end

function M.scan()
	if M.state:peek() == "scanning" then
		return
	end
	generation += 1
	local mine = generation
	M.state:set("scanning")
	M.error:set(nil)
	projects.scan():after(function(result: any)
		if mine ~= generation then
			return
		end
		-- A copy: the host's answer is read-only, and this is sorted.
		local list: { Candidate } = {}
		if type(result) == "table" and type(result.projects) == "table" then
			for _, c in result.projects do
				table.insert(list, c)
			end
		end
		-- Most recently used first (the engine sorts them, but a candidate
		-- without a date goes last).
		table.sort(list, function(a: Candidate, b: Candidate): boolean
			return (a.lastActiveAt or "") > (b.lastActiveAt or "")
		end)
		M.found:set(list)
		M.truncated:set(type(result) == "table" and result.truncated == true)
		-- Only the most recent few are ticked to start with (one click adds
		-- a likely set); a folder already a project here is not.
		local now = taken()
		local ticked: { [string]: boolean } = {}
		local n = 0
		for _, c in list do
			if n >= PRESELECT then
				break
			end
			if type(c.path) == "string" and c.path ~= "" and not now[key(c.path)] then
				ticked[key(c.path)] = true
				n += 1
			end
		end
		M.selected:set(ticked)
		M.state:set("ready")
	end, function(err: any)
		if mine ~= generation then
			return
		end
		M.error:set(why(err))
		M.state:set("failed")
	end)
end

function M.set_selected(path: string, on: boolean)
	M.selected:set_key(key(path), on or nil)
end

-- Ticking every offered one, or none.
function M.select_all(on: boolean)
	local ticked: { [string]: boolean } = {}
	if on then
		for _, c in M.available:peek() do
			ticked[key(c.path)] = true
		end
	end
	M.selected:set(ticked)
end

-- Whether every offered one is ticked (a header box's tick), and whether
-- some are (its dash).
function M.all_selected(): boolean
	local available = M.available:get()
	return #available > 0 and M.selected_count:get() == #available
end

function M.some_selected(): boolean
	local n = M.selected_count:get()
	return n > 0 and n < #M.available:get()
end

-- Add the ticked folders to this Mac, one after another (the engine answers
-- each `createSpace`), then say how it went. The ones added leave the
-- list: a second Import has nothing left to take.
function M.import(done: (result: { imported: number, failed: number }) -> ())
	if M.importing:peek() then
		return
	end
	local device = sessions.now:peek().here
	local ticked = M.selected:peek()
	local todo: { Candidate } = {}
	for _, c in M.available:peek() do
		if ticked[key(c.path)] then
			table.insert(todo, c)
		end
	end
	if device == nil or #todo == 0 then
		done({ imported = 0, failed = 0 })
		return
	end
	M.importing:set(true)
	local at, imported, failed = 0, 0, 0
	local fresh = M.found:peek()
	local added: { [string]: boolean } = {}
	local function step()
		at += 1
		if at > #todo then
			M.importing:set(false)
			-- The ones added are projects now: take them off the list. A
			-- failure stays, so it can be tried again.
			local left: { Candidate } = {}
			for _, c in fresh do
				if not added[key(c.path)] then
					table.insert(left, c)
				end
			end
			M.found:set(left)
			local now = table.clone(M.selected:peek())
			for path in added do
				now[path] = nil
			end
			M.selected:set(now)
			done({ imported = imported, failed = failed })
			return
		end
		projects.create(device, todo[at].path, true, nil):after(function()
			imported += 1
			added[key(todo[at].path)] = true
			M.imported:set_key(key(todo[at].path), true)
			step()
		end, function()
			failed += 1
			step()
		end)
	end
	step()
end

return M
