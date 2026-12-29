-- One Bot's background tasks (subagent-like long work that is not a ticket),
-- as the right panel's Tasks tab shows them: newest first, each with its
-- status, a short result excerpt, and click-to-open into the task's own chat
-- where the whole run and result live. Running tasks can be cancelled here.
--
--   TasksTab.view(bot_id, open_task)   the tab's page (a Node)
--
-- `open_task(task)` is the panel's: the task chat's tab in the same panel.

local ds = require("@ds")
local toast = require("@ds/toast")
local bots = require("@account/bots")
local ListRow = require("@ds/list_row").ListRow

local M = {}

local GLYPH = {
	running = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><circle cx="12" cy="12" r="2.5" fill="currentColor" stroke="none"/></svg>',
	done = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><path d="m8.2 12.3 2.5 2.5 5.1-5.4"/></svg>',
	failed = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><circle cx="12" cy="12" r="9"/><path d="M12 7.5v5.5m0 3.5h.01"/></svg>',
	cancelled = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><circle cx="12" cy="12" r="9"/><path d="m9.2 9.2 5.6 5.6m0-5.6-5.6 5.6"/></svg>',
}
local COLOR = {
	running = "$palette.orange.400",
	done = "$success",
	failed = "$danger",
	cancelled = "$text.tertiary",
}

local function status_glyph(status: string, size: number): Node
	return ui.svg {
		code = GLYPH[status] or GLYPH.running,
		w = size,
		h = size,
		shrink = 0,
		tint = "currentColor",
		color = COLOR[status] or "$text.tertiary",
		aria_hidden = true,
	}
end

local function status_name(status: string): string
	return ui.t("bots.tasks.status_" .. status):get()
end

local function cancel(task: bots.BotTaskSummary)
	bots.call("CancelBotTask", { taskId = task.id }):after(function()
		bots.refresh()
	end, function()
		toast.show {
			title = ui.t("bots.tasks.cancel_failed"):get(),
			tone = "danger",
		}
	end)
end

local function row(task: bots.BotTaskSummary, open_task: (any) -> ()): Node
	local status = task.status or "running"
	local code = if task.id and task.id ~= "" then task.id else `bg-{task.number}`
	local title = `{code} · {task.title}`
	local meta = status_name(status)
	if task.project and task.project ~= "" and status == "running" then
		meta = `{meta} · {task.project}`
	end
	return ListRow {
		id = `bots-task-{task.id}`,
		class = "bot-task-row",
		label = title,
		h = 52,
		on_click = function()
			if task.chatId and task.chatId ~= "" then
				open_task(task)
			else
				toast.show { title = ui.t("bots.tasks.no_chat"):get() }
			end
		end,
		ui.row {
			w_full = true,
			items = "center",
			gap = "$space.2",
			pl = "$space.2",
			pr = "$space.2",
			status_glyph(status, 16),
			ui.column {
				grow = 1,
				min_w = 0,
				gap = ui.raw(2, "tight title and result"),
				ui.row {
					w_full = true,
					items = "center",
					gap = "$space.2",
					ui.text {
						string.upper(code),
						shrink = 0,
						text_size = "$font.size.sm",
						color = "$text.tertiary",
						tabular = true,
					},
					ds.FadeText {
						task.title,
						grow = 1,
						min_w = 0,
						text_size = "$font.size.md",
						weight = "$font.weight.medium",
						color = "$text.primary",
					},
					ui.text {
						meta,
						shrink = 0,
						text_size = "$font.size.sm",
						color = "$text.tertiary",
					},
				},
				if task.resultSummary and task.resultSummary ~= ""
					then ds.FadeText {
						task.resultSummary,
						w_full = true,
						text_size = "$font.size.sm",
						color = "$text.secondary",
					}
					else nil,
			},
			if status == "running"
				then ds.IconButton {
					label = ui.t("bots.tasks.cancel"):get(),
					icon = "close-circle",
					size = "sm",
					tone = "quiet",
					on_click = function()
						cancel(task)
					end,
				}
				else nil,
		},
	}
end

function M.view(bot_id: string, open_task: (any) -> ()): Node
	local tasks = ui.computed(function(): { bots.BotTaskSummary }
		local list: { bots.BotTaskSummary } = {}
		for _, task in bots.tasks:get() do
			if task.botId == bot_id then
				table.insert(list, task)
			end
		end
		table.sort(list, function(a: bots.BotTaskSummary, b: bots.BotTaskSummary): boolean
			local aa, bb = a.updatedAt or "", b.updatedAt or ""
			if aa == bb then
				return (a.number or 0) > (b.number or 0)
			end
			return aa > bb
		end)
		return list
	end)
	return ui.column {
		id = "bots-tasks",
		w_full = true,
		h_full = true,
		min_h = 0,
		ui.row {
			w_full = true,
			shrink = 0,
			items = "center",
			gap = "$space.2",
			px = "$space.3",
			pt = "$space.3",
			pb = "$space.2",
			ui.text {
				ui.t("bots.tasks.heading"):get(),
				grow = 1,
				text_size = "$font.size.sm",
				color = "$text.secondary",
			},
			ds.IconButton {
				label = ui.t("bots.tasks.refresh"):get(),
				icon = "refresh",
				size = "md",
				tone = "quiet",
				on_click = function()
					bots.refresh()
				end,
			},
		},
		ui.scroll {
			id = "bots-tasks-scroll",
			grow = 1,
			w_full = true,
			min_h = 0,
			ui.column {
				w_full = true,
				gap = "$space.1",
				px = "$space.2",
				pt = "$space.1",
				pb = "$space.5",
				ui.show(function(): boolean
					return bots.tasks_now:get().state == "ready" and #tasks:get() == 0
				end, ds.EmptyState {
					icon = "list",
					size = "sm",
					title = ui.t("bots.tasks.empty_title"):get(),
					body = ui.t("bots.tasks.empty_body"):get(),
				}),
				ui.each(tasks, function(task: bots.BotTaskSummary): Node
					return row(task, open_task)
				end, {
					key = function(task: bots.BotTaskSummary): string
						return task.id
					end,
					w_full = true,
				}),
			},
		},
	}
end

return M
