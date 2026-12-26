-- One Bot's issues (its tickets), as the right panel's Issues tab shows
-- them: a search field and a status filter over groups (waiting on you, in
-- progress, todo, completed, cancelled, archived), each group folding away
-- with a count. A row opens its worker chat in the panel beside the Bot's
-- main chat (never on the main page); archiving puts a ticket away without
-- changing its status or stopping its worker.
--
--   IssuesTab.view(bot_id, open_worker)   the tab's page (a Node)
--
-- `open_worker(ticket)` is the panel's: the worker chat's tab in the same
-- panel.

local ds = require("@ds")
local toast = require("@ds/toast")
local bots = require("@account/bots")
local route = require("@app/screens/shell/route")
local ListRow = require("@ds/list_row").ListRow

local M = {}

local query = ui.state("bots_issues_query", "")
local filter = ui.state("bots_issues_filter", "all")
local folded = ui.state("bots_issues_folded", {} :: { [string]: boolean })

-- The groups, in the order the tab stacks them. `waiting` (a question for a
-- person) first, as Multica puts Awaiting Decision over the work underway;
-- the archived pile last and folded until asked for.
local GROUPS = {
	{ key = "waiting", color = "$palette.orange.400" },
	{ key = "running", color = "$palette.orange.400" },
	{ key = "todo", color = "$text.tertiary" },
	{ key = "done", color = "$success" },
	{ key = "cancelled", color = "$text.tertiary" },
	{ key = "archived", color = "$text.tertiary" },
}
local GROUP = {}
for _, g in GROUPS do
	GROUP[g.key] = g
end

local FILTERS = {
	{ value = "all" },
	{ value = "waiting" },
	{ value = "running" },
	{ value = "todo" },
	{ value = "done" },
	{ value = "cancelled" },
	{ value = "archived" },
}

-- The status marks, drawn here (not from the UI set) so a ring, its pause
-- bars, dot or check read at 16 points the way the issue list's do.
local GLYPH = {
	waiting = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><path d="M9.5 9v6M14.5 9v6"/></svg>',
	running = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><circle cx="12" cy="12" r="2.5" fill="currentColor" stroke="none"/></svg>',
	todo = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><circle cx="12" cy="12" r="9"/></svg>',
	done = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><path d="m8.2 12.3 2.5 2.5 5.1-5.4"/></svg>',
	cancelled = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><circle cx="12" cy="12" r="9"/><path d="m9.2 9.2 5.6 5.6m0-5.6-5.6 5.6"/></svg>',
	archived = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M4 5.5h16v3.5H4z"/><path d="M6 9v9a1 1 0 0 0 1 1h10a1 1 0 0 0 1-1V9"/><path d="M10 12.5h4"/></svg>',
}

local function status_glyph(key: string, size: number, color: string): Node
	return ui.svg {
		code = GLYPH[key] or GLYPH.todo,
		w = size,
		h = size,
		shrink = 0,
		tint = "currentColor",
		color = color,
		aria_hidden = true,
	}
end

local function title_of(key: string): string
	return ui.t("bots.issues.group_" .. key):get()
end

local function status_name(status: string): string
	local key = "bots.issues.status_" .. status
	return ui.t(key):get()
end

local function is_folded(key: string): boolean
	local saved = folded:get()[key]
	if saved ~= nil then
		return saved
	end
	return key == "archived"
end

local function toggle_group(key: string)
	local now = table.clone(folded:peek())
	now[key] = not is_folded(key)
	folded:set(now)
end

local function matches(ticket: bots.TicketSummary, needle: string): boolean
	if needle == "" then
		return true
	end
	local number = tostring(ticket.number)
	local haystack = string.lower(table.concat({
		ticket.title or "",
		ticket.alias or "",
		ticket.id or "",
		number,
	}, " "))
	return string.find(haystack, needle, 1, true) ~= nil
end

local function archive(ticket: bots.TicketSummary)
	local want = not (ticket.archived == true)
	bots.call("ArchiveTicket", { ticketId = ticket.id, archived = want }):after(function()
		bots.refresh()
	end, function()
		toast.show {
			title = ui.t(if want then "bots.issues.archive_failed" else "bots.issues.restore_failed"):get(),
			tone = "danger",
		}
	end)
end

local function delete(ticket: bots.TicketSummary)
	bots.call("DeleteTicket", { ticketId = ticket.id }):after(function()
		bots.refresh()
	end, function()
		toast.show {
			title = ui.t("bots.issues.delete_failed"):get(),
			tone = "danger",
		}
	end)
end

-- What sits before a row's actions: why a waiting issue is waiting, the
-- alias on something underway, or the state an archived issue had.
-- (Multica's "Working" / "Paused" column, in Nia's words.)
local function meta_of(ticket: bots.TicketSummary): string
	if ticket.archived == true then
		return if ticket.status and ticket.status ~= "" then status_name(ticket.status) else ""
	end
	if ticket.status == "waiting" and ticket.needKind and ticket.needKind ~= "" then
		return ui.t("bots.issues.need_" .. ticket.needKind):get()
	end
	if ticket.status == "running" then
		return ticket.alias or ""
	end
	return ""
end

local function row(ticket: bots.TicketSummary, id_w: number, open_worker: (any) -> ()): Node
	local group = GROUP[if ticket.archived then "archived" else (ticket.status or "todo")] or GROUP.todo
	local archived = ticket.archived == true
	local action_label = if archived then ui.t("bots.issues.restore"):get() else ui.t("bots.issues.archive"):get()
	local code = if ticket.id and ticket.id ~= "" then ticket.id else `tk-{ticket.number}`
	local title = `{code} · {ticket.title}`
	local shown = meta_of(ticket)
	local remote = ticket.deviceId ~= nil and ticket.deviceId ~= ""
	return ListRow {
		id = `bots-issue-{ticket.id}`,
		class = "bot-issue-row",
		label = title,
		h = 38,
		on_click = function()
			if ticket.workerChatId and ticket.workerChatId ~= "" then
				open_worker(ticket)
			elseif ticket.needNote and ticket.needNote ~= "" then
				-- (No worker because it never got dispatched: say why it is
				-- stuck instead of only noting the missing chat.)
				toast.show {
					title = ui.t("bots.issues.blocked_title", { id = code }):get(),
					body = ticket.needNote,
					tone = "danger",
					duration = 8000,
				}
			else
				toast.show { title = ui.t("bots.issues.no_worker"):get() }
			end
		end,
		ui.row {
			w_full = true,
			h_full = true,
			items = "center",
			gap = "$space.2",
			-- (Lines up with the group's title: 8 bar pad + 12 chevron + 8 + 16
			-- mark + 8.)
			pl = ui.raw(52, "the issue ID sits under the group title"),
			pr = "$space.2",
			ui.text {
				string.upper(code),
				w = id_w,
				shrink = 0,
				text_size = "$font.size.sm",
				color = "$text.tertiary",
				tabular = true,
			},
			status_glyph(group.key, 16, group.color),
			ds.FadeText {
				ticket.title,
				grow = 1,
				min_w = 0,
				text_size = "$font.size.md",
				weight = "$font.weight.medium",
				color = if archived then "$text.secondary" else "$text.primary",
			},
			if shown ~= ""
				then ui.text {
					shown,
					shrink = 0,
					text_size = "$font.size.sm",
					color = "$text.tertiary",
				}
				else nil,
			-- (A peer's ticket is read-only here: its ledger and worker live on
			-- the owning device, so the actions sit only on this device's rows.)
			if remote
				then nil
				else ui.row {
					shrink = 0,
					items = "center",
					gap = "$space.1",
					ds.IconButton {
						label = action_label,
						icon = if archived then "archive-up-minimalistic" else "archive-minimalistic",
						size = "sm",
						tone = "quiet",
						on_click = function()
							archive(ticket)
						end,
					},
					ds.IconButton {
						label = ui.t("bots.issues.delete"):get(),
						icon = "trash-bin-minimalistic",
						size = "sm",
						tone = "danger",
						on_click = function()
							delete(ticket)
						end,
					},
				},
		},
	}
end

local function group_head(group: any, count: number, new_issue: () -> ()): Node
	local title = title_of(group.key)
	local open = not is_folded(group.key)
	return ui.row {
		id = `bots-issues-group-{group.key}`,
		role = "button",
		label = title,
		w_full = true,
		h = 40,
		shrink = 0,
		items = "center",
		gap = "$space.2",
		pl = "$space.2",
		pr = "$space.1",
		rounded = "$radius.lg",
		bg = "$nia.sidebar.tint",
		cursor = "pointer",
		hover = { bg = "$hover" },
		active = { bg = "$pressed" },
		focus = { outline = 2, outline_color = "$accent" },
		on_click = function()
			toggle_group(group.key)
		end,
		on_key = function(e: any): boolean?
			if e.key == "Enter" or e.key == " " or e.key == "Space" then
				toggle_group(group.key)
				return true
			end
			return nil
		end,
		ds.Icon { name = if open then "alt-arrow-down" else "alt-arrow-right", size = 12, color = "$text.tertiary" },
		status_glyph(group.key, 16, group.color),
		ui.text {
			title,
			text_size = "$font.size.md",
			weight = "$font.weight.semibold",
			color = "$text.primary",
		},
		ui.text {
			tostring(count),
			text_size = "$font.size.sm",
			color = "$text.tertiary",
			tabular = true,
		},
		ui.div { grow = 1 },
		ds.IconButton {
			label = ui.t("bots.issues.new"):get(),
			icon = "plus",
			size = "sm",
			tone = "quiet",
			on_click = function()
				new_issue()
			end,
		},
	}
end

function M.view(bot_id: string, open_worker: (any) -> ()): Node
	local groups = ui.computed(function(): { any }
		local needle = string.lower(string.match(query:get() or "", "^%s*(.-)%s*$") or "")
		local only = filter:get() or "all"
		local by: { [string]: { bots.TicketSummary } } = {}
		for _, g in GROUPS do
			by[g.key] = {}
		end
		local total = 0
		local id_chars = 0
		for _, ticket in bots.tickets:get() do
			if ticket.botId == bot_id then
				total += 1
				local code = if ticket.id and ticket.id ~= "" then ticket.id else `tk-{ticket.number}`
				id_chars = math.max(id_chars, string.len(string.upper(code)))
				local key = if ticket.archived then "archived" else ticket.status
				if not by[key] then
					key = "todo"
				end
				if only ~= "all" and only ~= key then
					continue
				end
				if not matches(ticket, needle) then
					continue
				end
				table.insert(by[key], ticket)
			end
		end
		local id_w = math.max(40, math.ceil((id_chars * 7 + 4) / 4) * 4)
		local out: { any } = {}
		for _, g in GROUPS do
			local list = by[g.key]
			table.sort(list, function(a: bots.TicketSummary, b: bots.TicketSummary): boolean
				local aa, bb = a.updatedAt or "", b.updatedAt or ""
				if aa == bb then
					return a.number > b.number
				end
				return aa > bb
			end)
			if #list > 0 then
				table.insert(out, { key = g.key, color = g.color, items = list, id_w = id_w })
			end
		end
		return out
	end)
	local total_bot = ui.computed(function(): number
		local n = 0
		for _, ticket in bots.tickets:get() do
			if ticket.botId == bot_id then
				n += 1
			end
		end
		return n
	end)
	local matched = ui.computed(function(): number
		local n = 0
		for _, g in groups:get() do
			n += #g.items
		end
		return n
	end)
	local any_open = ui.computed(function(): boolean
		folded:get()
		for _, g in GROUPS do
			if not is_folded(g.key) then
				return true
			end
		end
		return false
	end)
	local function toggle_all()
		local fold_now = any_open:get()
		local now: { [string]: boolean } = {}
		for _, g in GROUPS do
			now[g.key] = fold_now
		end
		folded:set(now)
	end
	local function new_issue()
		local bot = bots.bot(bot_id)
		if bot and bot.homeChatId and bot.homeChatId ~= "" then
			route.open_session(bot.homeChatId)
		else
			toast.show { title = ui.t("bots.issues.new_hint"):get() }
		end
	end
	local filter_items = function(): { any }
		local out: { any } = {}
		for _, f in FILTERS do
			table.insert(out, {
				value = f.value,
				label = ui.t("bots.issues.filter_" .. f.value):get(),
			})
		end
		return out
	end
	local filter_trigger = function(menu: any): Node
		local label = ui.t("bots.issues.filter"):get()
		local function active(): boolean
			return (filter:get() or "all") ~= "all"
		end
		return ui.button {
			id = "bots-issues-filter",
			label = function(): string
				return if active() then ui.t("bots.issues.filter_" .. (filter:get() or "all")):get() else label
			end,
			h = 32,
			shrink = 0,
			items = "center",
			gap = "$space.2",
			px = "$space.3",
			rounded = "$radius.md",
			border = 1,
			border_color = function(): string
				return if active() then "$accent" else "$border"
			end,
			bg = "$surface.base",
			hover = { bg = "$hover" },
			active = { bg = "$pressed" },
			color = function(): string
				return if active() then "$text.primary" else "$text.secondary"
			end,
			cursor = "pointer",
			on_click = menu.toggle,
			ds.Icon {
				name = "list",
				size = 14,
				color = function(): string
					return if active() then "$accent" else "$text.secondary"
				end,
			},
			ui.text { label, text_size = "$font.size.sm", weight = "$font.weight.medium" },
		}
	end
	return ui.column {
		id = "bots-issues",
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
			ds.SearchField {
				value = query,
				placeholder = ui.t("bots.issues.search"):get(),
				size = "md",
				grow = 1,
				results = function(): number
					return matched:get()
				end,
			},
			ui.div {
				shrink = 0,
				ds.Dropdown {
					value = filter,
					items = filter_items,
					search = false,
					row_style = "plain",
					width = 180,
					placement = { side = "bottom", align = "end", offset = 6 },
					label = ui.t("bots.issues.filter"):get(),
					trigger = filter_trigger,
				},
			},
			ds.IconButton {
				label = function(): string
					return if any_open:get() then ui.t("bots.issues.collapse_all"):get() else ui.t("bots.issues.expand_all"):get()
				end,
				icon = "tuning",
				size = "md",
				tone = "quiet",
				on_click = toggle_all,
			},
		},
		ui.scroll {
			id = "bots-issues-scroll",
			grow = 1,
			w_full = true,
			min_h = 0,
			ui.column {
				w_full = true,
				gap = "$space.4",
				px = "$space.3",
				pt = "$space.1",
				pb = "$space.5",
				ui.show(function(): boolean
					return bots.tickets_now:get().state == "ready" and total_bot:get() == 0
				end, ds.EmptyState {
					icon = "list",
					size = "sm",
					title = ui.t("bots.issues.empty_title"):get(),
					body = ui.t("bots.issues.empty_body"):get(),
					action = {
						label = ui.t("bots.issues.new"):get(),
						on_click = new_issue,
					},
				}),
				ui.show(function(): boolean
					return bots.tickets_now:get().state == "ready" and total_bot:get() > 0 and #groups:get() == 0
				end, ds.EmptyState {
					icon = "search",
					size = "sm",
					title = ui.t("bots.issues.none_title"):get(),
					body = ui.t("bots.issues.none_body"):get(),
				}),
				ui.each(groups, function(group: any): Node
					local rows: { Node } = {}
					for _, ticket in group.items do
						table.insert(rows, row(ticket, group.id_w, open_worker))
					end
					return ui.column {
						w_full = true,
						gap = "$space.1",
						group_head(group, #group.items, new_issue),
						ui.show(function(): boolean
							return not is_folded(group.key)
						end, function(): Node
							return ui.column {
								w_full = true,
								table.unpack(rows),
							}
						end),
					}
				end, {
					key = function(group: any): string
						return group.key
					end,
					w_full = true,
				}),
			},
		},
	}
end

return M
