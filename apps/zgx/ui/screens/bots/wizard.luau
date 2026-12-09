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
		elseif step:get() == 4 then #chosen_projects() > 0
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
			failed:set(if type(err) == "table" and err.message then err.message else "couldn't make it")
		end)
		toast.show { title = "The Bot wasn't made", body = "The engine said why in the last step.", tone = "danger" }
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
		ds.Text { "What is it called?", style = "heading" },
		ds.TextField {
			value = name,
			label = "Name",
			placeholder = "Repo keeper",
			autofocus = true,
		},
	}
end

local function step_soul(): Node
	return ui.column {
		gap = "$space.3",
		w_full = true,
		ds.Text { "What is it for?", style = "heading" },
		ds.Text { "A line or two: what it does, how it works, what it must never do. This is its `SOUL.md`, and you can edit it later in the Bot's settings.", style = "caption", tone = "secondary" },
		ds.TextArea {
			value = soul,
			label = "Persona",
			rows = 4,
			placeholder = "Keeps the relay's tests green. Works in worktrees, never on main.",
		},
	}
end

local function step_brain(): Node
	return ui.column {
		gap = "$space.3",
		w_full = true,
		ds.Text { "Which agent?", style = "heading" },
		ds.Segmented {
			value = harness,
			options = HARNESSES,
		},
		ds.TextField {
			value = model,
			label = "Model (optional)",
			placeholder = "the agent's default",
		},
	}
end

local function step_projects(): Node
	return ui.column {
		gap = "$space.2",
		w_full = true,
		ds.Text { "Which projects?", style = "heading" },
		ds.Text { "Every ticket gets its own worktree of one of these. Projects are this account's Spaces.", style = "caption", tone = "secondary" },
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
		ds.Text { "How much at once?", style = "heading" },
		ds.TextField {
			value = concurrency,
			label = "Tickets running together (1–8)",
			inputmode = "numeric",
		},
		ds.Text { "A ticket that blocks asks you in the inbox; one that fails goes back to the queue, three times at most.", style = "caption", tone = "secondary" },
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
		ds.Text { "Ready", style = "heading" },
		ds.Settings.Group {
			ds.Settings.Row { label = "Name", description = name },
			ds.Settings.Row { label = "Agent", description = harness },
			ds.Settings.Row { label = "Projects", description = table.concat(names, ", ") },
			ds.Settings.Row { label = "At once", description = concurrency },
		},
		ui.show(function(): boolean
			return failed:get() ~= ""
		end, ds.Callout {
			tone = "danger",
			title = "It wasn't made",
			body = failed,
		}),
	}
end

local STEPS_VIEW = { step_name, step_soul, step_brain, step_projects, step_limits, step_done }

function M.view(): Node
	local bodies = {}
	for i, view in STEPS_VIEW do
		local at = i
		table.insert(bodies, ui.show(function(): boolean
			return step:get() == at
		end, view()))
	end
	return ds.Dialog {
		open = open,
		title = function(): string
			return string.format("New Bot · %d of %d", step:get(), STEPS)
		end,
		size = "md",
		confirm = {
			label = function(): string
				return if step:get() < STEPS then "Continue" else "Make the Bot"
			end,
			on_click = advance,
			busy = function(): boolean
				return creating:get()
			end,
			disabled = function(): boolean
				return not valid()
			end,
		},
		cancel = "Cancel",
		ui.column { gap = "$space.3", w_full = true, table.unpack(bodies) },
	}
end

return M
