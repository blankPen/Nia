-- New Bot, in one dialog: what it is called, who it is, which agent it
-- thinks with, and where it works (this Mac). Everything else has a default
-- and stays out of the way — five tickets at once, its own worktree per
-- ticket — so the dialog is four fields and a button.
--
-- Making it writes its folder (`SOUL.md`, `MEMORY.md`, `home/`), its ledger
-- row and its main chat in the engine; the screens see it through `WatchBots`
-- once it's made.

local ds = require("@ds")
local bots = require("@account/bots")

local M = {}

local open = ui.state("bots_wizard_open", false)
local name = ui.state("bots_wizard_name", "")
local soul = ui.state("bots_wizard_soul", "")
local harness = ui.state("bots_wizard_harness", "claude-code")
local slim = ui.state("bots_wizard_slim", true)
local creating = ui.state("bots_wizard_creating", false)
local failed = ui.state("bots_wizard_failed", "")
local choosing = ui.state("bots_wizard_choosing", false)

local HARNESSES = {
	{ value = "claude-code", label = "Claude Code" },
	{ value = "codex", label = "Codex" },
	{ value = "cursor", label = "Cursor" },
	{ value = "pi", label = "Pi" },
}

-- The starters a person may begin from. Each one is a line of persona; the
-- rest is theirs to write.
local function templates(): { { title: string, soul: string } }
	return {
		{
			title = ui.t("bots.wizard.template_repo"):get(),
			soul = ui.t("bots.wizard.template_repo_body"):get(),
		},
		{
			title = ui.t("bots.wizard.template_docs"):get(),
			soul = ui.t("bots.wizard.template_docs_body"):get(),
		},
	}
end

local resume = false

function M.open()
	if creating:peek() then
		return
	end
	ui.batch(function()
		if not resume then
			name:set("")
			soul:set("")
			harness:set("claude-code")
			slim:set(true)
		end
		resume = false
		failed:set("")
		choosing:set(false)
		open:set(true)
	end)
end

local function create()
	if creating:peek() or not open:peek() or name:peek() == "" then
		return
	end
	failed:set("")
	creating:set(true)
	local slim_claude = harness:get() == "claude-code" and slim:get()
	bots.call("CreateBot", {
		name = name:get(),
		soul = soul:get(),
		harness = harness:get(),
		policy = {
			runtime = {
				slimClaude = slim_claude,
				reasoning = if slim_claude then "low" else nil,
			},
			maxConcurrentTickets = 5,
			maxOpenTickets = 20,
			access = "full-access",
			sandbox = "workspace-write",
		},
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
	end)
end

local function body(): Node
	return ui.column {
		gap = "$space.3",
		w_full = true,
		ds.TextField {
			value = name,
			label = ui.t("bots.wizard.name_label"):get(),
			placeholder = ui.t("bots.wizard.name_placeholder"):get(),
			autofocus = true,
			w_full = true,
		},
		ds.TextArea {
			value = soul,
			label = ui.t("bots.wizard.soul_label"):get(),
			placeholder = ui.t("bots.wizard.soul_placeholder"):get(),
			rows = 5,
			w_full = true,
		},
		-- (Where to start from: the button stands above what it opens, so
		-- the click that opens the chooser does not move it out from under
		-- the pointer; the chooser grows in place under it.)
		ui.row {
			w_full = true,
			items = "center",
			justify = "end",
			ds.Button {
				ui.t("bots.wizard.template"):get(),
				tone = "ghost",
				size = "sm",
				on_click = function()
					choosing:set(not choosing:get())
				end,
			},
		},
		ds.Reveal {
			open = choosing,
			duration = 220,
			ui.column {
				gap = "$space.1",
				w_full = true,
				ds.Text {
					ui.t("bots.wizard.templates_title"):get(),
					style = "caption",
					tone = "secondary",
				},
				(function(): Node
					local buttons = {}
					for _, template in templates() do
						local body = template.soul
						table.insert(buttons, ds.Button {
							template.title,
							tone = "ghost",
							size = "sm",
							on_click = function()
								ui.batch(function()
									soul:set(body)
									choosing:set(false)
								end)
							end,
						})
					end
					return ui.row {
						gap = "$space.1",
						w_full = true,
						table.unpack(buttons),
					}
				end)(),
			},
		},
		-- (Two facts side by side: the computer it already runs on (fixed)
		-- and the agent it thinks with (a choice). Both labels sit on one
		-- line and both values on the next, in fields of one height.)
		ui.row {
			gap = "$space.3",
			w_full = true,
			items = "end",
			ui.column {
				grow = 1,
				min_w = 0,
				gap = "$nia.space.tight",
				ui.text {
					ui.t("bots.wizard.computer_label"):get(),
					text_size = "$font.size.sm",
					line_height = "$font.line.sm",
					weight = "$font.weight.medium",
					color = "$text.secondary",
				},
				ui.row {
					w_full = true,
					h = 32,
					items = "center",
					ui.text {
						ui.t("bots.wizard.computer_local"):get(),
						text_size = "$font.size.md",
						line_height = "$font.line.md",
						color = "$text.primary",
					},
				},
			},
			ui.column {
				grow = 1,
				min_w = 0,
				gap = "$nia.space.tight",
				ds.Select {
					value = harness,
					options = HARNESSES,
					label = ui.t("bots.wizard.agent_label"):get(),
					w_full = true,
				},
			},
		},
		-- (A boolean in a form applied on Create is a checkbox, with its
		-- line under it — not a switch, which would say it saved itself.)
		ds.Reveal {
			open = function(): boolean
				return harness:get() == "claude-code"
			end,
			ds.Checkbox {
				value = slim,
				label = ui.t("bots.settings.slim"):get(),
				description = ui.t("bots.settings.slim_new_hint"):get(),
			},
		},
		ds.Reveal {
			open = function(): boolean
				return failed:get() ~= ""
			end,
			ds.Callout {
				tone = "danger",
				title = ui.t("bots.wizard.failed_title"):get(),
				body = failed,
			},
		},
	}
end

function M.view(): Node
	return ds.Dialog {
		open = open,
		title = ui.t("bots.wizard.title"):get(),
		on_dismiss = function()
			resume = true
		end,
		hold = function()
			return creating:get()
		end,
		size = "md",
		confirm = {
			label = ui.t("bots.wizard.create"):get(),
			on_click = create,
			keep_open = true,
			busy = creating,
			disabled = function(): boolean
				return name:get() == ""
			end,
		},
		cancel = ui.t("bots.wizard.cancel"):get(),
		body(),
	}
end

return M
