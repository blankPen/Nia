-- New Bot, in six steps: what it is called, what it is for (its persona),
-- which agent it thinks with, the projects it may work in, how much it may
-- run at once, and a last look. Making it writes its folder (`SOUL.md`,
-- `MEMORY.md`, `home/`), its ledger row and its main chat in the engine;
-- the screens see it through `WatchBots` once it's made.

local ds = require("@ds")
local toast = require("@ds/toast")
local sessions = require("@account/sessions")
local bots = require("@account/bots")

local M = {}

local STEPS = 6

local open = ui.state("bots_wizard_open", false)
local step = ui.state("bots_wizard_step", 1)
local name = ui.state("bots_wizard_name", "")
local soul = ui.state("bots_wizard_soul", "")
local harness = ui.state("bots_wizard_harness", "claude-code")
local model = ui.state("bots_wizard_model", "")
local picked = ui.state("bots_wizard_projects", {} :: { [string]: boolean })
local concurrency = ui.state("bots_wizard_concurrency", "5")
local creating = ui.state("bots_wizard_creating", false)
local failed = ui.state("bots_wizard_failed", "")

local HARNESSES = {
	{ value = "claude-code", label = "Claude Code" },
	{ value = "codex", label = "Codex" },
	{ value = "cursor", label = "Cursor" },
}

function M.open()
	ui.batch(function()
		name:set("")
		soul:set("")
		harness:set("claude-code")
		model:set("")
		picked:set({})
		concurrency:set("5")
		step:set(1)
		failed:set("")
		open:set(true)
	end)
end

local function chosen_projects(): { sessions.Project }
	local chosen = picked:get()
	local out = {}
	for _, project in sessions.projects:get() do
		if chosen[project.id] then
			table.insert(out, project)
		end
	end
	return out
end

local function valid(): boolean
	local n = tonumber(concurrency:get()) or 0
	return if step:get() == 1
		then name:get() ~= ""
		elseif step:get() == 2 then soul:get() ~= ""
		elseif step:get() == 5 then n >= 1 and n <= 8
		else true
end

local function create()
	local n = math.floor(tonumber(concurrency:get()) or 5)
	local projects = {}
	for _, project in chosen_projects() do
		table.insert(projects, {
			spaceId = project.id,
			alias = project.name,
			baseBranch = "main",
			checkout = "worktree",
			instructions = "",
		})
	end
	creating:set(true)
	bots.call("CreateBot", {
		name = name:get(),
		soul = soul:get(),
		harness = harness:get(),
		model = if model:get() ~= "" then model:get() else nil,
		policy = {
			maxConcurrentTickets = n,
			maxOpenTickets = 20,
			access = "full-access",
			sandbox = "workspace-write",
		},
		projects = projects,
	}):after(function()
		ui.batch(function()
			creating:set(false)
			open:set(false)
		end)
		bots.refresh()
	end, function(err: any)
		ui.batch(function()
			creating:set(false)
			failed:set(if type(err) == "table" and err.message then err.message else ui.t("bots.wizard.failed"):get())
		end)
		toast.show {
			title = ui.t("bots.wizard.toast_title"):get(),
			body = ui.t("bots.wizard.toast_body"):get(),
			tone = "danger",
		}
	end)
end

local function advance()
	local at = step:get()
	if at < STEPS then
		step:set(at + 1)
		return
	end
	create()
end

local function step_name(): Node
	return ui.column {
		gap = "$space.3",
		w_full = true,
		ds.Text { ui.t("bots.wizard.step_name_title"):get(), style = "heading" },
		ds.TextField {
			value = name,
			label = ui.t("bots.wizard.step_name_label"):get(),
			placeholder = ui.t("bots.wizard.step_name_placeholder"):get(),
			autofocus = true,
		},
	}
end

local function step_soul(): Node
	return ui.column {
		gap = "$space.3",
		w_full = true,
		ds.Text { ui.t("bots.wizard.step_soul_title"):get(), style = "heading" },
		ds.Text {
			ui.t("bots.wizard.step_soul_hint"):get(),
			style = "caption",
			tone = "secondary",
		},
		ds.TextArea {
			value = soul,
			label = ui.t("bots.wizard.step_soul_label"):get(),
			rows = 4,
			placeholder = ui.t("bots.wizard.step_soul_placeholder"):get(),
		},
	}
end

local function step_brain(): Node
	return ui.column {
		gap = "$space.3",
		w_full = true,
		ds.Text { ui.t("bots.wizard.step_brain_title"):get(), style = "heading" },
		ds.Segmented {
			value = harness,
			options = HARNESSES,
		},
		ds.TextField {
			value = model,
			label = ui.t("bots.wizard.step_brain_model_label"):get(),
			placeholder = ui.t("bots.wizard.step_brain_model_placeholder"):get(),
		},
	}
end

local function step_projects(): Node
	return ui.column {
		gap = "$space.2",
		w_full = true,
		ds.Text { ui.t("bots.wizard.step_projects_title"):get(), style = "heading" },
		ds.Text {
			ui.t("bots.wizard.step_projects_hint"):get(),
			style = "caption",
			tone = "secondary",
		},
		ui.show(function(): boolean
			return #sessions.projects:get() == 0
		end, ds.Text {
			ui.t("bots.wizard.step_projects_empty"):get(),
			style = "caption",
			tone = "tertiary",
		}),
		ui.each(sessions.projects, function(project: sessions.Project): Node
			return ds.Checkbox {
				label = project.name,
				description = project.path,
				bare = false,
				value = function(): boolean
					return picked:get()[project.id] == true
				end,
				on_change = function(on: boolean)
					local next = table.clone(picked:get())
					next[project.id] = if on then true else nil
					picked:set(next)
				end,
			}
		end, {
			key = function(project: sessions.Project): string
				return project.id
			end,
		}),
	}
end

local function step_limits(): Node
	return ui.column {
		gap = "$space.3",
		w_full = true,
		ds.Text { ui.t("bots.wizard.step_limits_title"):get(), style = "heading" },
		ds.TextField {
			value = concurrency,
			label = ui.t("bots.wizard.step_limits_label"):get(),
			inputmode = "numeric",
		},
		ds.Text {
			ui.t("bots.wizard.step_limits_hint"):get(),
			style = "caption",
			tone = "secondary",
		},
	}
end

local function step_done(): Node
	local names = {}
	for _, project in chosen_projects() do
		table.insert(names, project.alias)
	end
	return ui.column {
		gap = "$space.3",
		w_full = true,
		ds.Text { ui.t("bots.wizard.step_done_title"):get(), style = "heading" },
		ds.Settings.Group {
			ds.Settings.Row { label = ui.t("bots.wizard.row_name"):get(), description = name },
			ds.Settings.Row { label = ui.t("bots.wizard.row_agent"):get(), description = harness },
			ds.Settings.Row {
				label = ui.t("bots.wizard.row_projects"):get(),
				description = if #names > 0 then table.concat(names, ", ") else ui.t("bots.wizard.step_projects_empty"):get(),
			},
			ds.Settings.Row { label = ui.t("bots.wizard.row_at_once"):get(), description = concurrency },
		},
		ui.show(function(): boolean
			return failed:get() ~= ""
		end, ds.Callout {
			tone = "danger",
			title = ui.t("bots.wizard.failed_title"):get(),
			body = failed,
		}),
	}
end

local STEPS_VIEW = { step_name, step_soul, step_brain, step_projects, step_limits, step_done }

-- (Every step is the same height: the dialog keeps its size as it goes, so
-- its buttons stay where they are and a step's key never lands somewhere
-- else.)
local BODY_H = 230

function M.view(): Node
	local body = ui.presence(function(): number
		return step:get()
	end, function(): Node
		return ui.column {
			w_full = true,
			h = BODY_H,
			STEPS_VIEW[step:get()](),
		}
	end)
	return ds.Dialog {
		open = open,
		title = function(): string
			return ui.t("bots.wizard.title", { n = step:get(), total = STEPS }):get()
		end,
		size = "md",
		confirm = {
			label = function(): string
				return if step:get() < STEPS
					then ui.t("bots.wizard.continue"):get()
					else ui.t("bots.wizard.make"):get()
			end,
			on_click = advance,
			-- (Six steps in one dialog: it stays open until the Bot is made
			-- (the last step closes it) or the person cancels.)
			keep_open = true,
			busy = function(): boolean
				return creating:get()
			end,
			disabled = function(): boolean
				return not valid()
			end,
		},
		cancel = ui.t("bots.wizard.cancel"):get(),
		ui.column { gap = "$space.3", w_full = true, body },
	}
end

return M
