-- Settings → Workspace cleanup: which workspaces Nia may remove, and when
-- it does so on its own.
--
-- The rules live in the engine: it reads the worktrees on this device's disk
-- and removes the folders. This page asks the engine what would go and shows
-- it — the person picks, or lets the rules run.
--
-- Nothing is removed without being said first: the preview lists what
-- matches, and the removal is a second word.

local host = require("@app/screens/settings/host")
local ds = require("@ds")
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
local preview = ui.state("settings_workspaces_preview", nil :: Preview?)
local preview_open = ui.state("settings_workspaces_preview_open", false)
local picked = ui.state("settings_workspaces_picked", {} :: { [string]: boolean })
local failed = ui.state("settings_workspaces_failed", nil :: string?)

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

local function load()
	engine("GetWorktreeCleanup"):after(function(v: any)
		status:set(v)
		failed:set(nil)
	end, function(err: any)
		failed:set(err.message)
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
		toast.show { title = ui.t("settings.engine.couldnt_save"):get(), body = says(err.message):get(), tone = "danger" }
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

-- What the rules would take: the list, and the picks in it.
local function look(rule: Rule?, all: boolean)
	local params: { [string]: any } = {}
	if rule ~= nil then
		params.rule = rule
	end
	if all then
		params.all = true
	end
	engine("PreviewWorktreeCleanup", params):after(function(v: any)
		preview:set(v)
		picked:set({})
		preview_open:set(true)
	end, function(err: any)
		toast.show {
			title = ui.t("settings.workspaces.toast.couldnt_preview"):get(),
			body = says(err.message):get(),
			tone = "danger",
		}
	end)
end

local function chosen(): { string }
	local out: { string } = {}
	for path, on in pairs(picked:peek()) do
		if on then
			table.insert(out, path)
		end
	end
	table.sort(out)
	return out
end

local function delete_chosen()
	local paths = chosen()
	if #paths == 0 then
		return
	end
	engine("DeleteWorktrees", { paths = paths }):after(function(result: any)
		preview_open:set(false)
		picked:set({})
		local deleted = result and result.deleted and #result.deleted or 0
		local kept = result and result.kept and #result.kept or 0
		local failed_count = result and result.failed and #result.failed or 0
		toast.show {
			title = ui.t("settings.workspaces.toast.deleted", { n = deleted }):get(),
			body = locale.s("settings.workspaces.toast.kept", { n = kept }),
			tone = if failed_count > 0 then "danger" else "success",
		}
		load()
	end, function(err: any)
		toast.show {
			title = ui.t("settings.workspaces.toast.couldnt_preview"):get(),
			body = says(err.message):get(),
			tone = "danger",
		}
	end)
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

-- One row of the list in the dialog: its box, its name, what says for and
-- against removing it.
local function candidate_row(candidate: Candidate): Node
	local notes: { string } = {}
	if candidate.busy then
		table.insert(notes, locale.s("settings.workspaces.candidate.busy"))
	end
	if candidate.dirty then
		table.insert(notes, locale.s("settings.workspaces.candidate.dirty"))
	end
	if candidate.agentCreated then
		table.insert(notes, locale.s("settings.workspaces.candidate.agent"))
	end
	local rules: { string } = {}
	for _, rule in candidate.rules do
		table.insert(rules, rule_name(rule))
	end
	return ui.row {
		w_full = true,
		gap = "$space.2",
		items = "start",
		ui.component(function(): Node
			local on = ui.use_state(false)
			ui.effect(function()
				local map = picked:get()
				local value = map[candidate.path] == true
				if value ~= on:peek() then
					on:set(value)
				end
			end)
			return ds.Checkbox {
				value = on,
				disabled = candidate.busy,
				name = candidate.name,
				on_change = function(value: boolean)
					local map = picked:peek()
					map[candidate.path] = value
					local next: { [string]: boolean } = {}
					for path, on in pairs(map) do
						next[path] = on
					end
					next[candidate.path] = value
					picked:set(next)
				end,
			}
		end)({}),
		ui.column {
			gap = "$space.1",
			ui.text {
				candidate.name,
				text_size = "$font.size.md",
				weight = "$font.weight.medium",
				color = "$text.primary",
			},
			ui.text {
				candidate.path,
				text_size = "$font.size.xs",
				color = "$text.tertiary",
			},
			ui.text {
				locale.s("settings.workspaces.candidate.detail", {
					branch = candidate.branch,
					size = size_text(candidate.sizeBytes),
					when = activity_text(candidate),
				}),
				text_size = "$font.size.xs",
				color = "$text.secondary",
			},
			ui.show(#rules > 0, ui.text {
				locale.s("settings.workspaces.candidate.rules", { rules = table.concat(rules, ", ") }),
				text_size = "$font.size.xs",
				color = "$text.secondary",
			}),
			ui.show(#notes > 0, ui.text {
				table.concat(notes, " · "),
				text_size = "$font.size.xs",
				color = "$danger",
			}),
		},
	}
end

-- The dialog: what matches, with a box beside each.
-- What the dialog lists. Its own component, because the dialog's body is
-- built as it opens: what the engine answers lands a beat later, and this is
-- what follows it.
local PreviewList = ui.component(function(): Node
	local list = preview:get()
	local candidates = list and list.candidates or {}
	local rows: { Node } = {}
	for _, candidate in candidates do
		table.insert(rows, candidate_row(candidate))
	end
	if #rows == 0 then
		table.insert(rows, ds.EmptyState {
			icon = "inbox",
			title = ui.t("settings.workspaces.preview.empty"),
			size = "sm",
		})
	end
	return ui.column {
		w_full = true,
		gap = "$space.3",
		ui.text {
			locale.s("settings.workspaces.dialog.note", { n = #candidates }),
			text_size = "$font.size.sm",
			color = "$text.secondary",
		},
		table.unpack(rows),
	}
end)

local function preview_dialog(): Node
	return ds.Dialog {
		open = preview_open,
		title = ui.t("settings.workspaces.preview.title"),
		size = "lg",
		w = 640,
		confirm = {
			label = ui.t("settings.workspaces.dialog.confirm"),
			on_click = delete_chosen,
			disabled = function()
				return #chosen() == 0
			end,
		},
		cancel = ui.t("common.cancel"),
		PreviewList({}),
	}
end

-- A rule's own row: what it means, its switch, and what it would take.
local function rule_row(rule: Rule, description: Message, badge: Node?): Node
	return ds.Settings.Row {
		label = function(): string
			return rule_name(rule)
		end,
		description = description,
		badge = badge,
		control_wide = true,
		control = ui.row {
			w_full = true,
			gap = "$space.2",
			items = "center",
			rule_switch(rule),
			ds.Button {
				label = ui.t("settings.workspaces.preview.button"),
				size = "sm",
				tone = "secondary",
				on_click = function()
					look(rule, false)
				end,
			},
		},
	}
end

function M.view(): Node
	visits.once("workspaces", function()
		load()
	end)

	-- What the timer will do next, in words. A computed holds plain values,
	-- so the words are fetched here, not later.
	local auto_description = ui.computed(function(): string
		local current = status:get()
		if not current then
			return ui.t("settings.workspaces.auto.off"):get()
		end
		if not current.settings.enabled then
			return ui.t("settings.workspaces.auto.off"):get()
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
	end)

	return ds.Settings.Page {
		title = ui.t("settings.workspaces.title"),
		description = ui.t("settings.workspaces.description"),
		ds.Settings.Section {
			title = ui.t("settings.workspaces.manual.label"),
			ds.Settings.Group {
				ds.Settings.Row {
					label = ui.t("settings.workspaces.manual.row_label"),
					description = ui.t("settings.workspaces.manual.row_description"),
					control = ds.Button {
						label = ui.t("settings.workspaces.manual.button"),
						size = "sm",
						tone = "secondary",
						on_click = function()
							look(nil, true)
						end,
					},
				},
			},
		},
		ds.Settings.Section {
			title = ui.t("settings.workspaces.auto.label"),
			ds.Settings.Group {
				ds.Settings.Row {
					label = ui.t("settings.workspaces.auto.row_label"),
					description = function(): string
						return auto_description:get()
					end,
					control = auto_switch(),
				},
				ds.Settings.Row {
					label = ui.t("settings.workspaces.run_now.label"),
					description = ui.t("settings.workspaces.run_now.description"),
					control = ds.Button {
						label = ui.t("settings.workspaces.run_now.button"),
						size = "sm",
						tone = "secondary",
						on_click = function()
							engine("RunWorktreeCleanup"):after(function(result: any)
								local deleted = result and result.deleted and #result.deleted or 0
								toast.show {
									title = ui.t("settings.workspaces.toast.deleted", { n = deleted }):get(),
									tone = "success",
								}
								load()
							end, function(err: any)
								toast.show {
									title = ui.t("settings.workspaces.toast.couldnt_preview"):get(),
									body = says(err.message):get(),
									tone = "danger",
								}
							end)
						end,
					},
				},
				rule_row(
					"merged",
					ui.t("settings.workspaces.merged.description"),
					ds.Badge { ui.t("settings.workspaces.merged.badge"), tone = "accent", size = "sm" }
				),
				rule_row("unchanged", ui.t("settings.workspaces.unchanged.description"), nil),
				rule_row("inactive", ui.t("settings.workspaces.inactive.description"), nil),
				ds.Settings.Row {
					label = ui.t("settings.workspaces.agent.label"),
					description = ui.t("settings.workspaces.agent.description"),
					control = agent_switch(),
				},
				ds.Settings.Row {
					label = ui.t("settings.workspaces.note.label"),
					description = ui.t("settings.workspaces.note.description"),
				},
			},
		},
		preview_dialog(),
	}
end

return M
