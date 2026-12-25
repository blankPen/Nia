-- Settings → Workspace cleanup: which workspaces Nia may remove, and when
-- it does so on its own.
--
-- The rules live in the engine: it reads the worktrees on this device's disk
-- and removes the folders. This page asks the engine what would go and shows
-- it — the person picks, or lets the rules run.
--
-- Nothing is removed without being said first: a rule says how many it hits
-- now (and, opened, which), the panel lists every workspace with the ones it
-- can't take set apart, and the removal is a second word.

local host = require("@app/screens/settings/host")
local ds = require("@ds")
local FoldButton = require("@ds/fold_button").FoldButton
local locale = require("@ds/locale")
local toast = require("@ds/toast")
local search = require("@app/screens/settings/search")
local visits = require("@app/screens/settings/visits")

local M = {}

M.ID = "workspaces"
M.TITLE = "Workspace cleanup"

search.index(M.ID, ui.t("settings.workspaces.title"), ui.t("settings.workspaces.terms"), {
	{ key = "manual", title = ui.t("settings.workspaces.manual.label"), terms = ui.t("settings.workspaces.manual.terms") },
	{ key = "auto", title = ui.t("settings.workspaces.auto.label"), terms = ui.t("settings.workspaces.auto.terms") },
	{ key = "merged", title = ui.t("settings.workspaces.merged.label"), terms = ui.t("settings.workspaces.merged.terms") },
	{ key = "unchanged", title = ui.t("settings.workspaces.unchanged.label"), terms = ui.t("settings.workspaces.unchanged.terms") },
	{ key = "inactive", title = ui.t("settings.workspaces.inactive.label"), terms = ui.t("settings.workspaces.inactive.terms") },
	{ key = "agent", title = ui.t("settings.workspaces.agent.label"), terms = ui.t("settings.workspaces.agent.terms") },
})

type Rule = "merged" | "unchanged" | "inactive"
type Tab = "clean" | "files" | "blocked"

type Settings = {
	enabled: boolean,
	merged: boolean,
	unchanged: boolean,
	inactive: boolean,
	inactiveDays: number,
	intervalMinutes: number,
	includeAgentWorktrees: boolean,
}

type Candidate = {
	path: string,
	repoPath: string,
	repoName: string,
	branch: string,
	name: string,
	defaultBranch: string?,
	rules: { Rule },
	dirty: boolean,
	dirtyFiles: number,
	sizeBytes: number,
	lastActivityAt: number?,
	busy: boolean,
	agentCreated: boolean,
	blocked: string?,
	chatCount: number,
}

type Preview = { candidates: { Candidate }, scanned: number }
type Outcome = { path: string, branch: string, rules: { Rule }, deleted: boolean, error: string? }
type RunResult = { deleted: { Outcome }, kept: { Outcome }, failed: { Outcome } }
type Status = {
	settings: Settings,
	nextRunAt: number?,
	lastRunAt: number?,
	lastRun: RunResult?,
}

local status = ui.state("settings_workspaces_status", nil :: Status?)
-- What the scan said when it could not read the disk, said in the panel.
local scan_error = ui.state("settings_workspaces_scan_error", nil :: string?)
-- What the engine says it can see right now, every workspace in it: the
-- rules' counts, the panel's list, and nothing removed by it.
local scan = ui.state("settings_workspaces_scan", nil :: Preview?)
local scanned_at = ui.state("settings_workspaces_scanned_at", nil :: number?)
local panel = ui.state("settings_workspaces_panel", false)
local tab = ui.state("settings_workspaces_tab", "clean" :: Tab)
local query = ui.state("settings_workspaces_query", "")
local picked = ui.state("settings_workspaces_picked", {} :: { [string]: boolean })
-- The paths a word to delete was said over, while the second word is asked:
-- they hold edits, or a rule held them back, so the removal is said twice.
local pending = ui.state("settings_workspaces_pending", {} :: { string })
-- The second word that dialog stands open for.
local asking = ui.state("settings_workspaces_asking", false)
local opened = ui.state("settings_workspaces_opened", {} :: { [string]: boolean })
local fold = ui.state("settings_workspaces_fold", {} :: { [string]: boolean })
local advanced = ui.state("settings_workspaces_advanced", false)
local failed = ui.state("settings_workspaces_failed", nil :: string?)
-- A scan is on its way: from the click until the engine answers.
local scan_active = ui.state("settings_workspaces_scanning", false)
-- What a delete said about the ones it kept or couldn't remove, by path:
-- they stay in the list, with the reason said under the name.
local outcomes = ui.state("settings_workspaces_outcomes", {} :: { [string]: { kind: string, error: string? } })
-- A delete on its way: the panel's buttons wait for it.
local deleting = ui.state("settings_workspaces_deleting", false)

local function engine(method: string, params: { [string]: any }?): any
	return host.call("settings.engine", { method = method, params = params or {} })
end

local function says(word: string?): Message
	if word == "outdated" then
		return ui.t("settings.engine.outdated")
	elseif word == "offline" then
		return ui.t("settings.engine.offline")
	end
	return ui.t("common.something_went_wrong")
end

-- What the engine said, as words: a bridge answer is a table with a message,
-- a script's own refusal is the string itself.
local function why(err: any): string
	if type(err) == "table" then
		return tostring(err.message or err)
	end
	return tostring(err)
end

local function load()
	engine("GetWorktreeCleanup"):after(function(v: any)
		status:set(v)
		failed:set(nil)
	end, function(err: any)
		failed:set(why(err))
	end)
end

-- What the engine can see, asked again: every workspace it knows, whether the
-- rules take it, whether something stands in the way. The page's counts and
-- the panel read this one answer. While it is out looking the old answer
-- stays on screen (dimmed, under a spinner) — a rescan never blanks the list.
local scan_generation = 0
local function rescan()
	scan_generation += 1
	local generation = scan_generation
	scan_active:set(true)
	scan_error:set(nil)
	engine("PreviewWorktreeCleanup", { all = true }):after(function(v: any)
		if generation ~= scan_generation then
			return
		end
		scan_active:set(false)
		scan:set(v)
		scanned_at:set(os.time())
		-- Picks and folds of a workspace that is gone (deleted, or removed
		-- elsewhere) would otherwise stay in the maps for ever.
		local here: { [string]: boolean } = {}
		for _, candidate in (v :: Preview).candidates or {} do
			here[candidate.path] = true
		end
		local function only_live(map: { [string]: any }): { [string]: any }
			local kept: { [string]: any } = {}
			for path, value in map do
				if here[path] then
					kept[path] = value
				end
			end
			return kept
		end
		picked:set(only_live(picked:peek()))
		opened:set(only_live(opened:peek()))
		outcomes:set(only_live(outcomes:peek()))
	end, function(err: any)
		if generation ~= scan_generation then
			return
		end
		scan_active:set(false)
		scan_error:set(why(err))
		toast.show {
			title = ui.t("settings.workspaces.toast.couldnt_preview"):get(),
			body = why(err),
			tone = "danger",
		}
	end)
end

-- A change to the rules: shown now, back as they were if refused.
local function change(next: Settings)
	local before = status:peek()
	if not before then
		return
	end
	status:set({ settings = next, nextRunAt = before.nextRunAt, lastRunAt = before.lastRunAt, lastRun = before.lastRun })
	engine("SetWorktreeCleanup", { settings = next }):after(function(v: any)
		if v ~= nil then
			status:set(v)
		end
	end, function(err: any)
		status:set(before)
		toast.show { title = ui.t("settings.engine.couldnt_save"):get(), body = why(err), tone = "danger" }
	end)
end

-- The rules as they are, copied. Luau has no table spread, and a copy says
-- the rules out loud anyway.
local function copy_settings(current: Settings): Settings
	return {
		enabled = current.enabled,
		merged = current.merged,
		unchanged = current.unchanged,
		inactive = current.inactive,
		inactiveDays = current.inactiveDays,
		intervalMinutes = current.intervalMinutes,
		includeAgentWorktrees = current.includeAgentWorktrees,
	}
end

local function with_rule(current: Settings, rule: Rule, on: boolean): Settings
	local next = copy_settings(current)
	if rule == "merged" then
		next.merged = on
	elseif rule == "unchanged" then
		next.unchanged = on
	else
		next.inactive = on
	end
	return next
end

local function toggled(map: { [string]: boolean }, key: string): { [string]: boolean }
	local next: { [string]: boolean } = {}
	for name, value in pairs(map) do
		next[name] = value
	end
	next[key] = not map[key]
	return next
end

local function chosen(): { string }
	local out: { string } = {}
	for path, on in pairs(picked:get()) do
		if on then
			table.insert(out, path)
		end
	end
	table.sort(out)
	return out
end

-- The ones among `paths` that would lose something: edits in the checkout, or
-- a reason the rules would not take them. These go only when the word is said
-- twice.
local function risky(paths: { string }): { Candidate }
	local out: { Candidate } = {}
	local list = scan:get()
	if not list then
		return out
	end
	local want: { [string]: boolean } = {}
	for _, path in paths do
		want[path] = true
	end
	for _, candidate in list.candidates do
		if want[candidate.path] == true and (candidate.dirty or candidate.blocked ~= nil) then
			table.insert(out, candidate)
		end
	end
	return out
end

-- What a delete said about a workspace, in words: the engine's reasons that
-- have a translation are said in it, the rest as the engine put them.
local function outcome_reason(word: string?): string
	if word == nil or word == "" then
		return ""
	end
	local lower = string.lower(word)
	if string.find(lower, "session", 1, true) then
		return locale.s("settings.workspaces.candidate.busy")
	elseif string.find(lower, "uncommitted", 1, true) then
		return locale.s("settings.workspaces.candidate.dirty")
	elseif string.find(lower, "default branch", 1, true) then
		return locale.s("settings.workspaces.candidate.why_no_branch")
	elseif string.find(lower, "agent", 1, true) then
		return locale.s("settings.workspaces.candidate.why_agent")
	end
	return word
end

-- Take the folders away, and say what came of it. The panel stays open: what
-- was deleted leaves the list at once (counts and picks with it), what was
-- kept or failed stays with its reason, and a rescan in the background only
-- corrects the list after.
local function remove(paths: { string }, strong: boolean)
	if #paths == 0 or deleting:peek() then
		return
	end
	deleting:set(true)
	engine("DeleteWorktrees", { paths = paths, force = strong }):after(function(result: any)
		deleting:set(false)
		local removed = (result and result.deleted) or {}
		local kept_list = (result and result.kept) or {}
		local failed_list = (result and result.failed) or {}
		local gone: { [string]: boolean } = {}
		local touched: { [string]: boolean } = {}
		for _, o in removed do
			gone[o.path] = true
			touched[o.path] = true
		end
		for _, o in kept_list do
			touched[o.path] = true
		end
		for _, o in failed_list do
			touched[o.path] = true
		end
		local next_outcomes: { [string]: any } = {}
		for path, o in pairs(outcomes:peek()) do
			if not gone[path] then
				next_outcomes[path] = o
			end
		end
		for _, o in kept_list do
			next_outcomes[o.path] = { kind = "kept", error = o.error }
		end
		for _, o in failed_list do
			next_outcomes[o.path] = { kind = "failed", error = o.error }
		end
		outcomes:set(next_outcomes)
		-- Point by point in the list now, so the person sees at once what went.
		local cur = scan:peek()
		if cur then
			local rest = {}
			for _, candidate in cur.candidates do
				if not gone[candidate.path] then
					table.insert(rest, candidate)
				end
			end
			scan:set({ scanned = math.max(0, (cur.scanned or 0) - #removed), candidates = rest })
		end
		local function without(map: { [string]: any }, drop: { [string]: boolean }): { [string]: any }
			local kept_map: { [string]: any } = {}
			for path, value in map do
				if not drop[path] then
					kept_map[path] = value
				end
			end
			return kept_map
		end
		picked:set(without(picked:peek(), touched))
		opened:set(without(opened:peek(), gone))
		local deleted_n = #removed
		local kept_n = #kept_list
		local failed_n = #failed_list
		local tone = "success"
		if failed_n > 0 then
			tone = "danger"
		elseif kept_n > 0 then
			tone = "warning"
		end
		local body = locale.s("settings.workspaces.toast.kept", { n = kept_n })
		if failed_n > 0 then
			body = body .. " · " .. locale.s("settings.workspaces.toast.failed", { n = failed_n })
		end
		toast.show {
			title = ui.t("settings.workspaces.toast.deleted", { n = deleted_n }):get(),
			body = body,
			tone = tone,
		}
		-- The engine's own word on what is left, once it is back.
		rescan()
		load()
	end, function(err: any)
		deleting:set(false)
		toast.show {
			title = ui.t("settings.workspaces.toast.couldnt_preview"):get(),
			body = why(err),
			tone = "danger",
		}
	end)
end

-- The person said delete. Nothing at stake: it goes. Edits in it, or a rule
-- holding it back: ask once more, over the ones that are at stake.
local function ask_delete(paths: { string })
	if #paths == 0 then
		return
	end
	if #risky(paths) > 0 then
		pending:set(paths)
		asking:set(true)
		return
	end
	remove(paths, false)
end

-- How much disk a folder takes, as a person reads it.
local function size_text(bytes: number): string
	local units = { "B", "KB", "MB", "GB", "TB" }
	local value = bytes
	local unit = 1
	while value >= 1024 and unit < #units do
		value = value / 1024
		unit += 1
	end
	if unit == 1 then
		return string.format("%d %s", value, units[unit])
	end
	return string.format("%.1f %s", value, units[unit])
end

local function rule_name(rule: Rule): string
	if rule == "merged" then
		return locale.s("settings.workspaces.merged.label")
	elseif rule == "unchanged" then
		return locale.s("settings.workspaces.unchanged.label")
	end
	return locale.s("settings.workspaces.inactive.label")
end

local function activity_text(candidate: Candidate): string
	local at = candidate.lastActivityAt
	if at == nil then
		return locale.s("settings.workspaces.candidate.no_activity")
	end
	return locale.s("settings.workspaces.candidate.activity", { when = locale.ago(os.time() - at) })
end

local function hits(rule: Rule): { Candidate }
	local out: { Candidate } = {}
	local list = scan:get()
	if not list then
		return out
	end
	for _, candidate in list.candidates do
		for _, hit in candidate.rules do
			if hit == rule then
				table.insert(out, candidate)
				break
			end
		end
	end
	return out
end

-- A workspace's place in the panel: what the person can take, what they
-- can't, and what they'd lose — kept apart so a busy one is never beside a
-- free one without saying so.
local function bucket(candidate: Candidate): Tab
	if candidate.busy or candidate.blocked ~= nil then
		return "blocked"
	elseif candidate.dirty or #candidate.rules == 0 then
		return "files"
	end
	return "clean"
end

local function matches(candidate: Candidate, where: Tab, words: string): boolean
	if bucket(candidate) ~= where then
		return false
	end
	local needle = string.lower(words)
	if needle == "" then
		return true
	end
	local hay = string.lower(
		candidate.name .. "\n" .. candidate.repoName .. "\n" .. candidate.branch .. "\n" .. candidate.path
	)
	return string.find(hay, needle, 1, true) ~= nil
end

local function oldest_first(a: Candidate, b: Candidate): boolean
	return (a.lastActivityAt or 0) < (b.lastActivityAt or 0)
end

-- What the panel shows: the tab's own, narrowed by the search words.
local visible = ui.computed(function(): { Candidate }
	local out: { Candidate } = {}
	local list = scan:get()
	if not list then
		return out
	end
	local here = tab:get()
	local words = query:get()
	for _, candidate in list.candidates do
		if matches(candidate, here, words) then
			table.insert(out, candidate)
		end
	end
	table.sort(out, oldest_first)
	return out
end)

-- How many each tab stands over.
local counts = ui.computed(function(): { [string]: number }
	local out: { [string]: number } = { clean = 0, files = 0, blocked = 0 }
	local list = scan:get()
	if list then
		for _, candidate in list.candidates do
			out[bucket(candidate)] += 1
		end
	end
	return out
end)

-- How many of what shows are chosen.
local selected = ui.computed(function(): number
	local map = picked:get()
	local n = 0
	for _, candidate in visible:get() do
		if map[candidate.path] == true then
			n += 1
		end
	end
	return n
end)

-- A scan in flight: asked for and not yet answered. Until the first answer
-- lands the list is not empty, it is not known yet, and the panel says so;
-- a rescan over an old list marks that list as being refreshed.
local scanning = ui.computed(function(): boolean
	return scan_active:get() or (scan:get() == nil and scan_error:get() == nil)
end)

-- A switch on one of the rules: it follows what the engine says, and a flip
-- goes to it.
local function rule_switch(rule: Rule): Node
	return ui.component(function(): Node
		local on = ui.use_state(false)
		ui.effect(function()
			local current = status:get()
			local value = current ~= nil and current.settings[rule] == true
			if value ~= on:peek() then
				on:set(value)
			end
		end)
		return ds.Switch {
			value = on,
			label = rule_name(rule),
			on_change = function(value: boolean)
				local current = status:get()
				if current then
					change(with_rule(current.settings, rule, value))
				end
			end,
		}
	end)({})
end

-- The switch for the cleanup as a whole.
local function auto_switch(): Node
	return ui.component(function(): Node
		local on = ui.use_state(false)
		ui.effect(function()
			local current = status:get()
			local value = current ~= nil and current.settings.enabled == true
			if value ~= on:peek() then
				on:set(value)
			end
		end)
		return ds.Switch {
			value = on,
			label = ui.t("settings.workspaces.auto.row_label"),
			on_change = function(value: boolean)
				local current = status:get()
				if current then
					local next = copy_settings(current.settings)
					next.enabled = value
					change(next)
				end
			end,
		}
	end)({})
end

-- The switch for the worktrees an agent asked for.
local function agent_switch(): Node
	return ui.component(function(): Node
		local on = ui.use_state(false)
		ui.effect(function()
			local current = status:get()
			local value = current ~= nil and current.settings.includeAgentWorktrees == true
			if value ~= on:peek() then
				on:set(value)
			end
		end)
		return ds.Switch {
			value = on,
			label = ui.t("settings.workspaces.agent.label"),
			on_change = function(value: boolean)
				local current = status:get()
				if current then
					local next = copy_settings(current.settings)
					next.includeAgentWorktrees = value
					change(next)
				end
			end,
		}
	end)({})
end

-- Whether the cleanup stands on (the word beside its name).
local function auto_badge(): Node
	local function stands(): boolean
		local current = status:get()
		return current ~= nil and current.settings.enabled == true
	end
	-- A chip of this page's own: ds.Badge keeps its dot 4 past the word and
	-- its line 2 short of the one beside it, and the reference has both a
	-- little roomier.
	local function chip(word: Message, live: boolean): Node
		return ui.row {
			items = "center",
			gap = "$space.2",
			px = "$space.2",
			py = "$space.1",
			rounded = "$radius.sm",
			bg = "$nia.workspace.tag",
			ui.show(function(): boolean
				return live
			end, ui.div { w = 6, h = 6, rounded = "$radius.full", bg = "$success" }),
			ui.text { word, text_size = "$font.size.xs", color = "$text.secondary" },
		}
	end
	return ui.row {
		items = "center",
		ui.show(stands, chip(ui.t("settings.workspaces.auto.on"), true)),
		ui.show(function(): boolean
			return not stands()
		end, chip(ui.t("settings.workspaces.auto.off"), false)),
	}
end

-- When the rules run themselves next, in words (or what stands instead of it).
local function next_run(): () -> string
	return function(): string
		local current = status:get()
		if not current or not current.settings.enabled then
			return ui.t("settings.workspaces.auto.off_description"):get()
		end
		local next_at = current.nextRunAt
		if next_at == nil then
			return ui.t("settings.workspaces.auto.on"):get()
		end
		local minutes = math.max(0, math.floor((next_at - os.time()) / 60))
		if minutes <= 0 then
			return ui.t("settings.workspaces.auto.next_run_now"):get()
		end
		return ui.t("settings.workspaces.auto.next_run", { n = minutes }):get()
	end
end

-- One workspace, said small: its name, its branch, when it last moved.
local function small_row(candidate: Candidate): Node
	return ui.row {
		w_full = true,
		items = "center",
		gap = "$space.2",
		ds.Icon { name = "worktree", size = 14, color = "$text.tertiary" },
		ui.text {
			candidate.name,
			text_size = "$font.size.sm",
			color = "$text.primary",
			grow = 1,
			truncate = true,
		},
		ui.text {
			activity_text(candidate),
			text_size = "$font.size.xs",
			color = "$text.tertiary",
		},
	}
end

-- What a rule hits, opened under its row. Its own component: the answer to
-- the scan lands a beat after the page asked.
local function hits_list(rule: Rule): Node
	return ui.component(function(): Node
		local found = hits(rule)
		local rows: { Node } = {}
		for _, candidate in found do
			table.insert(rows, small_row(candidate))
		end
		if #rows == 0 then
			table.insert(rows, ui.text {
				locale.s("settings.workspaces.matching_none"),
				text_size = "$font.size.sm",
				color = "$text.tertiary",
			})
		end
		return ui.column {
			w_full = true,
			gap = "$space.1",
			py = "$space.2",
			table.unpack(rows),
		}
	end)({})
end

-- The chip under a rule: how many it hits now, and the list on a click.
local function matching(rule: Rule): Node
	local function is_open(): boolean
		local map = fold:get()
		return map[rule] == true
	end
	return ui.column {
		w_full = true,
		gap = "$space.1",
		-- A row of its own, so the chip hugs its words instead of the card.
		ui.row {
			w_full = true,
			items = "center",
			FoldButton {
				label = function(): string
					return ui.t("settings.workspaces.matching", { n = #hits(rule) }):get()
				end,
				open = is_open,
				on_click = function()
					fold:set(toggled(fold:peek(), rule))
				end,
			},
		},
		ds.Reveal { open = is_open, hits_list(rule) },
	}
end

-- A rule's own row: what it means, how many it hits, its switch.
-- A block's name over what it names: the same inset as the card's own text,
-- so it stands over the rows it belongs to.
local function section_label(...: Child): Node
	return ui.row {
		w_full = true,
		items = "center",
		gap = "$space.2",
		px = ds.Settings.inset(),
		...
	}
end

-- A line of a block: a name, a word under it, and whatever sits at its right.
local function name_and_word(name: Message, word: Message, ...: Child): Node
	return ui.column {
		grow = 1,
		min_w = 0,
		gap = "$space.1",
		ui.text {
			name,
			text_size = "$font.size.lg",
			weight = "$font.weight.semibold",
			color = "$text.primary",
		},
		ui.text {
			word,
			text_size = "$font.size.sm",
			color = "$text.secondary",
		},
		...
	}
end

-- How long "inactive" means, in days: a few chips rather than a field, so
-- it is one click to the usual answers.
local DAY_CHOICES: { number } = { 7, 14, 30, 60, 90 }

local function day_chip(days: number): Node
	local function chosen(): boolean
		local now = status:get()
		return now ~= nil and now.settings.inactiveDays == days
	end
	local function pick()
		local now = status:peek()
		if now == nil then
			return
		end
		local next = copy_settings(now.settings)
		next.inactiveDays = days
		change(next)
	end
	local word = locale.s("settings.workspaces.inactive.days_unit", { n = days })
	return ui.row {
		items = "center",
		ui.show(chosen, ds.Button { word, tone = "accent", size = "xs", on_click = pick }),
		ui.show(function(): boolean
			return not chosen()
		end, ds.Button { word, tone = "ghost", size = "xs", on_click = pick }),
	}
end

local function days_row(): Node
	local chips: { Node } = {}
	for _, days in DAY_CHOICES do
		table.insert(chips, day_chip(days))
	end
	return ui.row {
		items = "center",
		gap = "$space.1",
		mt = "$space.1",
		ui.text {
			ui.t("settings.workspaces.inactive.days"),
			text_size = "$font.size.sm",
			color = "$text.secondary",
			mr = "$space.1",
		},
		table.unpack(chips),
	}
end

local function rule_row(rule: Rule, description: Message, badge: Node?): Node
	return ui.column {
		w_full = true,
		gap = "$space.3",
		px = ds.Settings.inset(),
		pt = "$space.4",
		pb = "$space.4",
		ui.row {
			w_full = true,
			items = "start",
			gap = "$space.3",
			ui.column {
				grow = 1,
				min_w = 0,
				gap = "$space.1",
				ui.row {
					items = "center",
					gap = "$space.2",
					ui.text {
						rule_name(rule),
						text_size = "$font.size.md",
						weight = "$font.weight.semibold",
						color = "$text.primary",
					},
					badge,
				},
				ui.text {
					description,
					text_size = "$font.size.sm",
					color = "$text.secondary",
				},
				ui.show(rule == "inactive", days_row()),
			},
			rule_switch(rule),
		},
		matching(rule),
	}
end

-- One workspace in the panel: a box, its name and the repo it is of, why it
-- stands where it does right under the name, and — opened — what it is on
-- this disk and the word to go look at it.
local function panel_row(candidate: Candidate): Node
	local rules: { string } = {}
	for _, rule in candidate.rules do
		table.insert(rules, rule_name(rule))
	end

	local function is_open(): boolean
		return opened:get()[candidate.path] == true
	end
	local function turn()
		opened:set(toggled(opened:peek(), candidate.path))
	end
	local function pick(value: boolean)
		local next: { [string]: boolean } = {}
		for path, on in pairs(picked:peek()) do
			next[path] = on
		end
		next[candidate.path] = value
		picked:set(next)
	end
	local function here(): boolean
		return picked:get()[candidate.path] == true
	end

	-- Why it stands where it does: an edit in the checkout first, then
	-- whatever holds it back, then the rules it hit.
	-- Every reason at once, in the order they would stop the cleanup.
	local function reason(): string
		local why: { string } = {}
		if candidate.busy then
			table.insert(why, locale.s("settings.workspaces.candidate.busy"))
		end
		if candidate.dirty then
			if (candidate.dirtyFiles or 0) > 0 then
				table.insert(why, locale.s("settings.workspaces.candidate.edits", { n = candidate.dirtyFiles }))
			else
				table.insert(why, locale.s("settings.workspaces.candidate.dirty"))
			end
		end
		-- The engine's own word is only added where the two above said nothing:
		-- it names the busiest reason, so repeating it would say it twice.
		if candidate.blocked ~= nil and not candidate.busy and not candidate.dirty then
			table.insert(why, candidate.blocked)
		end
		if #why > 0 then
			return table.concat(why, " · ")
		end
		if #rules == 0 then
			return locale.s("settings.workspaces.candidate.no_rule")
		end
		return table.concat(rules, " · ")
	end
	local function at_stake(): boolean
		return candidate.busy or candidate.dirty or candidate.blocked ~= nil
	end

	-- A line of the opened table: what it is called, and what it is.
	local function line(label: string, value: string, mono: boolean?): Node
		return ui.row {
			w_full = true,
			items = "start",
			gap = "$space.4",
			ui.text {
				label,
				w = 128,
				shrink = 0,
				text_size = "$font.size.sm",
				line_height = "$font.line.sm",
				color = "$text.tertiary",
			},
			ui.text {
				value,
				grow = 1,
				min_w = 0,
				font = if mono then "$font.mono" else "$font.sans",
				text_size = "$font.size.sm",
				line_height = "$font.line.sm",
				color = "$text.primary",
				truncate = true,
			},
		}
	end

	local table_rows: { Node } = {
		line(locale.s("settings.workspaces.candidate.path_label"), candidate.path, true),
		line(locale.s("settings.workspaces.candidate.branch_label"), candidate.branch, true),
		line(
			locale.s("settings.workspaces.candidate.rules_label"),
			#rules > 0 and table.concat(rules, ", ") or locale.s("settings.workspaces.candidate.no_rule")
		),
		line(
			locale.s("settings.workspaces.candidate.git_label"),
			candidate.dirty and locale.s("settings.workspaces.candidate.git_dirty")
				or locale.s("settings.workspaces.candidate.git_clean")
		),
		line(locale.s("settings.workspaces.candidate.active_label"), activity_text(candidate)),
		line(locale.s("settings.workspaces.candidate.size_label"), size_text(candidate.sizeBytes), true),
		line(locale.s("settings.workspaces.candidate.chats_label"), tostring(candidate.chatCount), true),
		line(
			locale.s("settings.workspaces.candidate.source_label"),
			candidate.agentCreated and locale.s("settings.workspaces.candidate.source_agent")
				or locale.s("settings.workspaces.candidate.source_user")
		),
	}
	-- Every reason it is held back, not just the one the engine names first:
	-- a rule that only said the first would hide the rest.
	local reasons: { string } = {}
	if candidate.busy then
		table.insert(reasons, locale.s("settings.workspaces.candidate.why_busy"))
	end
	if (candidate.dirtyFiles or 0) > 0 then
		table.insert(reasons, locale.s("settings.workspaces.candidate.why_dirty", { n = candidate.dirtyFiles }))
	end
	if type(candidate.defaultBranch) ~= "string" or candidate.defaultBranch == "" then
		table.insert(reasons, locale.s("settings.workspaces.candidate.why_no_branch"))
	end
	if candidate.agentCreated then
		table.insert(reasons, locale.s("settings.workspaces.candidate.why_agent"))
	end
	for _, each in ipairs(reasons) do
		table.insert(table_rows, line(locale.s("settings.workspaces.candidate.blocked_label"), each))
	end

	-- Open the workspace's folder in Finder (its whole path, on this Mac).
	local function open_it()
		local path = candidate.path
		if type(path) ~= "string" or path == "" then
			toast.show {
				title = ui.t("settings.workspaces.toast.couldnt_open"):get(),
				body = locale.s("settings.workspaces.toast.no_path"),
				tone = "danger",
			}
			return
		end
		host.call("files.reveal_path", { target = { root = path }, path = path }):after(function() end, function(err: any)
			toast.show {
				title = ui.t("settings.workspaces.toast.couldnt_open"):get(),
				body = why(err),
				tone = "danger",
			}
		end)
	end

	return ui.column {
		w_full = true,
		py = "$space.1",
		rounded = "$radius.sm",
		bg = function(): string?
			if here() then
				return "$nia.workspace.current"
			end
			return nil
		end,
		ui.row {
			w_full = true,
			items = "start",
			gap = "$space.3",
			px = "$space.4",
			py = "$space.2",
			ds.Checkbox {
				value = here,
				disabled = candidate.busy,
				bare = true,
				name = candidate.name,
				on_change = pick,
			},
			ui.column {
				grow = 1,
				min_w = 0,
				gap = "$space.1",
				ui.row {
					items = "center",
					gap = "$space.2",
					ui.text {
						candidate.name,
						weight = "$font.weight.semibold",
						color = "$text.primary",
						truncate = true,
					},
					ui.row {
						items = "center",
						gap = "$space.1",
						px = "$space.2",
						rounded = "$radius.sm",
						bg = "$nia.workspace.tag",
						ds.Icon { name = "folder", size = 11, color = "$text.tertiary" },
						ui.text { candidate.repoName, text_size = "$font.size.xs", color = "$text.tertiary" },
					},
				},
				ui.text {
					reason,
					text_size = "$font.size.sm",
					line_height = "$font.line.sm",
					color = function(): string
						if at_stake() then
							return "$warning"
						end
						return "$text.tertiary"
					end,
				},
				-- What the last delete said about this one, if it stayed.
				ui.show(function(): boolean
					return outcomes:get()[candidate.path] ~= nil
				end, ui.text {
					function(): string
						local o = outcomes:get()[candidate.path]
						if o == nil then
							return ""
						end
						local key = if o.kind == "failed" then "settings.workspaces.outcome.failed" else "settings.workspaces.outcome.kept"
						return locale.s(key, { reason = outcome_reason(o.error) })
					end,
					text_size = "$font.size.sm",
					line_height = "$font.line.sm",
					color = function(): string
						local o = outcomes:get()[candidate.path]
						return if o ~= nil and o.kind == "failed" then "$danger" else "$warning"
					end,
				}),
			},
			ui.row {
				items = "center",
				gap = "$space.2",
				ds.IconButton {
					icon = "arrow-up-right",
					size = "sm",
					tone = "quiet",
					label = locale.s("settings.workspaces.candidate.open"),
					on_click = open_it,
				},
				ds.IconButton {
					icon = "trash-bin-minimalistic",
					size = "sm",
					tone = "danger",
					disabled = candidate.busy,
					label = locale.s("settings.workspaces.candidate.delete"),
					on_click = function()
						if deleting:peek() then
							return
						end
						ask_delete({ candidate.path })
					end,
				},
				ui.text { activity_text(candidate), text_size = "$font.size.xs", color = "$text.tertiary", shrink = 0 },
				ui.show(function(): boolean
					return not is_open()
				end, ds.IconButton {
					icon = "alt-arrow-down",
					size = "sm",
					tone = "quiet",
					label = locale.s("settings.workspaces.check.details"),
					on_click = turn,
				}),
				ui.show(is_open, ds.IconButton {
					icon = "alt-arrow-up",
					size = "sm",
					tone = "quiet",
					label = locale.s("settings.workspaces.check.details"),
					on_click = turn,
				}),
			},
		},
		-- Opened: what it is, then the word to go look at it.
		ds.Reveal { open = is_open, ui.row {
			w_full = true,
			items = "start",
			gap = "$space.3",
			px = "$space.4",
			-- A spacer the width of the box above: what opens hangs off the
			-- name's line, not off a number that has to be kept in step.
			ui.div { w = 16, shrink = 0 },
			ui.column {
				grow = 1,
				min_w = 0,
				gap = "$space.2",
				ui.div { w_full = true, h = 1, bg = "$nia.group.rule" },
				ui.column {
					w_full = true,
					gap = "$space.1",
					py = "$space.2",
					table.unpack(table_rows),
				},
				ui.div { w_full = true, h = 1, bg = "$nia.group.rule" },
				ui.row {
					pt = "$space.2",
					ds.Button {
						ui.t("settings.workspaces.candidate.open"),
						tone = "secondary",
						size = "sm",
						on_click = open_it,
					},
				},
			},
		} },
	}
end

-- The box over the list: all of what shows, some of it, or none.
local function all_box(): Node
	return ds.Checkbox {
		value = function(): boolean
			local shown = visible:get()
			if #shown == 0 then
				return false
			end
			local map = picked:get()
			for _, candidate in shown do
				if map[candidate.path] ~= true then
					return false
				end
			end
			return true
		end,
		mixed = function(): boolean
			local shown = visible:get()
			local map = picked:get()
			local on = 0
			for _, candidate in shown do
				if map[candidate.path] == true then
					on += 1
				end
			end
			return on > 0 and on < #shown
		end,
		bare = true,
		name = "all",
		on_change = function(value: boolean)
			local next: { [string]: boolean } = {}
			for path, on in pairs(picked:peek()) do
				next[path] = on
			end
			for _, candidate in visible:peek() do
				if not candidate.busy then
					next[candidate.path] = value
				end
			end
			picked:set(next)
		end,
	}
end

-- The panel's body: the tabs, the box, and the list they stand over. Every
-- part of it reads what it shows in a computed of its own, so a change to any
-- of them redraws that part and nothing else.
local function panel_body(): Node
	local rows = ui.each(visible, function(candidate: Candidate): Node
		return panel_row(candidate)
	end, {
		key = function(candidate: Candidate): string
			return candidate.path
		end,
	})
	return ui.column {
		w_full = true,
		gap = "$space.3",
		-- A scan that failed says so in place, above the list.
		ui.show(function(): boolean
			return scan_error:get() ~= nil
		end, ds.Callout {
			tone = "danger",
			title = ui.t("settings.workspaces.toast.couldnt_preview"),
			body = function(): string
				return scan_error:get() or ""
			end,
		}),
		-- The tabs, and the field over them.
		ui.row {
			w_full = true,
			items = "center",
			gap = "$space.4",
			px = "$space.4",
			ds.Tabs {
				value = tab,
				look = "underline",
				size = "sm",
				options = {
					{
						value = "clean",
						label = ui.t("settings.workspaces.check.tab.clean"),
						count = function(): number
							return counts:get().clean
						end,
					},
					{
						value = "files",
						label = ui.t("settings.workspaces.check.tab.files"),
						count = function(): number
							return counts:get().files
						end,
					},
					{
						value = "blocked",
						label = ui.t("settings.workspaces.check.tab.blocked"),
						count = function(): number
							return counts:get().blocked
						end,
					},
				},
			},
			ds.TextField {
				value = query,
				placeholder = ui.t("settings.workspaces.check.search"),
				icon = "search",
				size = "sm",
				name = ui.t("settings.workspaces.check.search"),
				w = 320,
			},
			ds.Button {
				ui.row {
					items = "center",
					gap = "$space.1",
					ds.Icon { name = "refresh", size = 12 },
					ui.text { ui.t("settings.workspaces.check.refresh"), text_size = "$font.size.sm" },
				},
				tone = "ghost",
				size = "sm",
				busy = scan_active,
				on_click = function()
					rescan()
				end,
			},
		},
		-- The box over the list, what is chosen, and how the list is ordered.
		ui.row {
			w_full = true,
			items = "center",
			gap = "$space.2",
			px = "$space.4",
			all_box(),
			ui.text {
				function(): string
					return locale.s("settings.workspaces.check.selected", { n = selected:get() })
				end,
				text_size = "$font.size.sm",
				color = "$text.secondary",
			},
			-- Taking every pick back, in words, beside the count.
			ui.show(function(): boolean
				return selected:get() > 0
			end, ds.Button {
				ui.t("settings.workspaces.check.clear"),
				tone = "ghost",
				size = "xs",
				on_click = function()
					picked:set({})
				end,
			}),
			ui.div { grow = 1 },
			ui.text {
				ui.t("settings.workspaces.check.sort"),
				text_size = "$font.size.xs",
				color = "$text.tertiary",
			},
		},
		-- While the engine is looking, say so with a spinner — above the old
		-- list on a rescan, in its place on the first look.
		ui.show(scanning, ui.row {
			w_full = true,
			items = "center",
			justify = "center",
			gap = "$space.2",
			py = "$space.6",
			ds.ProgressRing {
				size = 14,
				tone = "neutral",
				label = ui.t("settings.workspaces.check.scanning"),
			},
			ui.text {
				function(): string
					if scan:get() ~= nil and scan_active:get() then
						return locale.s("settings.workspaces.check.rescanning")
					end
					return locale.s("settings.workspaces.check.scanning")
				end,
				text_size = "$font.size.sm",
				color = "$text.secondary",
			},
		}),
		ui.show(function(): boolean
			return #visible:get() > 0
		end, ui.column {
			w_full = true,
			gap = "$space.1",
			opacity = function(): number
				if scan_active:get() then
					return 0.55
				end
				return 1
			end,
			rows,
		}),
		ui.show(function(): boolean
			return not scanning:get() and scan_error:get() == nil and #visible:get() == 0
		end, ds.EmptyState {
			icon = "inbox",
			title = ui.t("settings.workspaces.check.empty"),
			size = "sm",
		}),
	}
end

-- The second word: the ones among the picks that hold edits, or that a rule
-- held back, said by name before they go.
local function force_dialog(): Node
	return ds.Dialog {
		open = asking,
		title = ui.t("settings.workspaces.force.title"),
		body = function(): string
			return locale.s("settings.workspaces.force.body", { n = #risky(pending:get()) })
		end,
		tone = "danger",
		size = "md",
		w = 560,
		confirm = {
			label = ui.t("settings.workspaces.force.confirm"),
			on_click = function()
				if deleting:peek() then
					return
				end
				asking:set(false)
				local paths = pending:get()
				pending:set({})
				remove(paths, true)
			end,
			busy = deleting,
		},
		cancel = ui.t("settings.workspaces.force.cancel"),
		ui.each(ui.computed(function(): { Candidate }
			return risky(pending:get())
		end), function(candidate: Candidate): Node
			return ui.row {
				w_full = true,
				items = "start",
				gap = "$space.2",
				ds.Icon { name = "folder", size = 12, color = "$text.tertiary" },
				ui.column {
					grow = 1,
					min_w = 0,
					gap = "$space.1",
					ui.text {
						candidate.name,
						weight = "$font.weight.semibold",
						truncate = true,
					},
					ui.text {
						candidate.path,
						font = "$font.mono",
						text_size = "$font.size.xs",
						color = "$text.tertiary",
						truncate = true,
					},
					ui.text {
						locale.s("settings.workspaces.candidate.size_line", {
							size = size_text(candidate.sizeBytes),
						}),
						text_size = "$font.size.xs",
						color = "$text.tertiary",
					},
					ui.text {
						function(): string
							if candidate.dirty and (candidate.dirtyFiles or 0) > 0 then
								return locale.s("settings.workspaces.candidate.edits", { n = candidate.dirtyFiles })
							end
							return candidate.blocked or locale.s("settings.workspaces.candidate.dirty")
						end,
						text_size = "$font.size.xs",
						color = "$danger",
					},
				},
			}
		end, {
			key = function(candidate: Candidate): string
				return candidate.path
			end,
		}),
	}
end

-- The panel: every workspace on this device, the ones that can't go set
-- apart, a box beside each.
local function check_panel(): Node
	return ds.Dialog {
		open = panel,
		title = ui.t("settings.workspaces.check.title"),
		body = function(): string
			if scan_active:get() then
				return ui.t("settings.workspaces.check.scanning"):get()
			end
			local at = scanned_at:get()
			if at == nil then
				return ui.t("settings.workspaces.check.scanning"):get()
			end
			return ui.t("settings.workspaces.check.scanned", { when = locale.ago(os.time() - at) }):get()
		end,
		size = "lg",
		w = 880,
		tone = "danger",
		confirm = {
			label = function(): string
				local n = #chosen()
				if n == 1 then
					return ui.t("settings.workspaces.check.confirm_one"):get()
				end
				return ui.t("settings.workspaces.check.confirm", { n = n }):get()
			end,
			on_click = function()
				ask_delete(chosen())
			end,
			busy = deleting,
			disabled = function(): boolean
				return deleting:get() or #chosen() == 0
			end,
		},
		cancel = ui.t("settings.workspaces.check.close"),
		hold = function(): boolean
			return deleting:get()
		end,
		panel_body(),
	}
end

-- The automatic half's head: its name, whether it stands, when it runs next,
-- and the word to run it now — over the card of its rules.
local function auto_head(): Node
	return ui.column {
		w_full = true,
		gap = "$space.1",
		px = ds.Settings.inset(),
		ui.row {
			w_full = true,
			items = "center",
			gap = "$space.3",
			ui.column {
				grow = 1,
				min_w = 0,
				gap = "$space.1",
				ui.row {
					items = "center",
					gap = "$space.2",
					ui.text {
						ui.t("settings.workspaces.auto.label"),
						text_size = "$font.size.md",
						weight = "$font.weight.semibold",
						color = "$text.primary",
					},
					auto_badge(),
				},
				ui.text {
					next_run(),
					text_size = "$font.size.xs",
					color = "$text.tertiary",
				},
			},
			ds.Button {
				ui.t("settings.workspaces.run_now.button"),
				tone = "secondary",
				size = "md",
				on_click = function()
					engine("RunWorktreeCleanup"):after(function(result: any)
						local deleted = result and result.deleted and #result.deleted or 0
						toast.show {
							title = ui.t("settings.workspaces.toast.deleted", { n = deleted }):get(),
							tone = "success",
						}
						rescan()
						load()
					end, function(err: any)
						toast.show {
							title = ui.t("settings.workspaces.toast.couldnt_preview"):get(),
							body = why(err),
							tone = "danger",
						}
					end)
				end,
			},
			auto_switch(),
		},
	}
end

-- The folded foot of the card: the workspaces an agent asked for, which the
-- rules leave alone unless this says otherwise.
local function advanced_row(): Node
	local function opened(): boolean
		return advanced:get()
	end
	return ui.column {
		w_full = true,
		ui.row {
			w_full = true,
			items = "center",
			gap = "$space.2",
			px = ds.Settings.inset(),
			pt = "$space.4",
			pb = "$space.4",
			role = "button",
			label = ui.t("settings.workspaces.advanced.label"),
			on_click = function()
				advanced:set(not advanced:peek())
			end,
			ui.text {
				ui.t("settings.workspaces.advanced.label"),
				text_size = "$font.size.lg",
				weight = "$font.weight.semibold",
				color = "$text.primary",
			},
			ds.Icon { name = "alt-arrow-right", size = 12, color = "$text.tertiary" },
			ui.text {
				ui.t("settings.workspaces.advanced.description"),
				text_size = "$font.size.sm",
				color = "$text.secondary",
			},
		},
		ds.Settings.Later(opened, ui.row {
			w_full = true,
			items = "center",
			gap = "$space.3",
			px = ds.Settings.inset(),
			pt = "$space.3",
			pb = "$space.4",
			name_and_word(
				ui.t("settings.workspaces.agent.label"),
				ui.t("settings.workspaces.agent.description")
			),
			agent_switch(),
		}),
	}
end

function M.view(): Node
	visits.once("workspaces", function()
		load()
		rescan()
	end)

	return ds.Settings.Page {
		title = ui.t("settings.workspaces.title"),
		description = ui.t("settings.workspaces.description"),
		-- A page that couldn't ask the engine says so where it stands.
		ui.show(function(): boolean
			return failed:get() ~= nil
		end, ds.Callout {
			tone = "danger",
			title = ui.t("settings.workspaces.failed.title"),
			body = function(): string
				return says(failed:get()):get()
			end,
		}),
		-- Manual: the panel, where the person picks.
		ui.column {
			w_full = true,
			gap = "$space.3",
			section_label(ui.text {
				ui.t("settings.workspaces.manual.label"),
				text_size = "$font.size.sm",
				weight = "$font.weight.medium",
				color = "$text.tertiary",
			}),
			ds.Settings.Group {
				ui.row {
					w_full = true,
					items = "center",
					gap = "$space.4",
					px = ds.Settings.inset(),
					pt = "$space.4",
					pb = "$space.4",
					name_and_word(
						ui.t("settings.workspaces.manual.row_label"),
						ui.t("settings.workspaces.manual.row_description")
					),
					ds.Button {
						ds.Icon { name = "list", size = 14 },
						ui.t("settings.workspaces.manual.button"),
						tone = "secondary",
						size = "md",
						on_click = function()
							picked:set({})
							panel:set(true)
							rescan()
						end,
					},
				},
			},
		},
		-- Automatic: the rules, each with its switch, its chip of what it
		-- hits now, and the note that says what goes with a workspace.
		ui.column {
			w_full = true,
			gap = "$space.3",
			auto_head(),
			ds.Settings.Group {
				rule_row(
					"merged",
					ui.t("settings.workspaces.merged.description"),
					ds.Badge { ui.t("settings.workspaces.merged.badge"), tone = "accent", size = "sm" }
				),
				rule_row("unchanged", ui.t("settings.workspaces.unchanged.description"), nil),
				rule_row("inactive", ui.t("settings.workspaces.inactive.description"), nil),
				advanced_row(),
				ui.text {
					ui.t("settings.workspaces.note.description"),
					text_size = "$font.size.sm",
					color = "$text.secondary",
					px = ds.Settings.inset(),
					pt = "$space.4",
					pb = "$space.4",
				},
			},
		},
		check_panel(),
		force_dialog(),
	}
end

return M
