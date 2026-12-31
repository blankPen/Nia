-- One Bot's issues (its tickets), as the right panel's Issues tab shows
-- them: a search field and a status filter over groups (waiting on you, in
-- progress, todo, completed, cancelled, archived), each group folding away
-- with a count. A row opens its worker chat in the panel beside the Bot's
-- main chat (never on the main page); archiving puts a ticket away without
-- changing its status or stopping its worker.
--
-- A person moves a ticket among 待办, 已完成 and 已取消 by hand, two ways:
-- dragging the row onto a status group (the empty ones show up while a
-- ticket is carried, so every target can be dropped on), or picking from
-- the menu that opens on its status mark. 进行中 and 等你决定 belong to the
-- worker (a running worker, a question waiting on a person), so neither is
-- a hand target; archived tickets stay put. A ticket synced from another
-- device is edited the same way here: its request names that device as
-- `targetDeviceId`, so the owning device changes its ledger and the new
-- row syncs back.
--
--   IssuesTab.view(bot_id, open_worker)   the tab's page (a Node)
--
-- `open_worker(ticket)` is the panel's: the worker chat's tab in the same
-- panel.

local ds = require("@ds")
local Icon = require("@ds/icon")
local Links = require("@ds/links")
local toast = require("@ds/toast")
local bots = require("@account/bots")
local details = require("@app/screens/bots/ticket_details").new("issues")
local route = require("@app/screens/shell/route")
local ListRow = require("@ds/list_row").ListRow

local M = {}

local query = ui.state("bots_issues_query", "")
local filter = ui.state("bots_issues_filter", "all")
local folded = ui.state("bots_issues_folded", {} :: { [string]: boolean })

-- The state a person may put a ticket in by hand (a drag or the status
-- menu), and the ticket being dragged, the group it is over and the last
-- pick in a status menu (shared by every row's menu; cleared after a pick).
local TARGETS = { "todo", "done", "cancelled" }
local TARGET: { [string]: boolean } = { todo = true, done = true, cancelled = true }
local dragging = ui.state("bots_issues_dragging", "")
local drop_over = ui.state("bots_issues_drop_over", "")
local status_pick = ui.state("bots_issues_status_pick", "")
local manual_open = ui.state("bots_issue_manual_open", false)
local manual_target = ui.state("bots_issue_manual_target", {} :: any)
local manual_pr = ui.state("bots_issue_manual_pr", "")
local manual_note = ui.state("bots_issue_manual_note", "")
local manual_error = ui.state("bots_issue_manual_error", "")
local manual_busy = ui.state("bots_issue_manual_busy", false)

-- The groups, in the order the tab stacks them. `waiting` (a question for a
-- person) first, as Multica puts Awaiting Decision over the work underway;
-- the archived pile last and folded until asked for.
local GROUPS = {
	{ key = "waiting" },
	{ key = "waiting-external" },
	{ key = "running" },
	{ key = "todo" },
	{ key = "done" },
	{ key = "cancelled" },
	{ key = "archived" },
}
local GROUP = {}
for _, g in GROUPS do
	GROUP[g.key] = g
end

local FILTERS = {
	{ value = "all" },
	{ value = "waiting" },
	{ value = "waiting-external" },
	{ value = "running" },
	{ value = "todo" },
	{ value = "done" },
	{ value = "cancelled" },
	{ value = "archived" },
}

-- The archived pile's mark, drawn here (not from the UI set) so the box
-- reads at 16 points the way the issue list's do. Every status mark is
-- ds.StatusIcon, the same glyph and hue the main chat's ticket rows use.
local ARCHIVED_GLYPH = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M4 5.5h16v3.5H4z"/><path d="M6 9v9a1 1 0 0 0 1 1h10a1 1 0 0 0 1-1V9"/><path d="M10 12.5h4"/></svg>'

-- Each group's status, as the main chat's ticket rows name it: running
-- works, waiting asks for input, todo waits, done is checked, cancelled
-- stops.
local STATUS_KIND = {
	running = "working",
	waiting = "input",
	["waiting-external"] = "waiting",
	todo = "waiting",
	done = "done",
}

local function status_glyph(key: string, size: number): Node
	local kind = STATUS_KIND[key]
	if kind then
		return ds.StatusIcon { kind = kind, size = size }
	elseif key == "cancelled" then
		return ui.div { shrink = 0, color = "$text.tertiary", ds.Icon { name = "close-circle", size = size } }
	end
	return ui.svg {
		code = ARCHIVED_GLYPH,
		w = size,
		h = size,
		shrink = 0,
		tint = "currentColor",
		color = "$text.tertiary",
		aria_hidden = true,
	}
end

local function title_of(key: string): string
	if key == "waiting-external" then
		return ui.t("bots.outcome.waiting_external"):get()
	end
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

-- Move a ticket to another status by hand (the engine's SetTicketStatus):
-- the row lands in its new group once the list reads again. A ticket from
-- another device names that device as `targetDeviceId`, so its engine
-- forwards the call there and the change syncs back as the new row. A
-- failed move says so and leaves the ticket where it was.
local function change_status(ticket_id: string, status: string, wanted: string, device: string?)
	if not TARGET[wanted] or wanted == status then
		return
	end
	bots.call("SetTicketStatus", {
		ticketId = ticket_id,
		status = wanted,
		targetDeviceId = device,
		prepareManual = if wanted == "done" then true else nil,
	}):after(function(result: any)
		if result and result.manualConfirmationRequired then
			manual_target:set({ ticket = ticket_id, device = device, preview = result })
			manual_pr:set(result.pullRequest or "")
			manual_note:set("")
			manual_error:set("")
			manual_open:set(true)
		else
			bots.refresh()
		end
	end, function()
		toast.show {
			title = ui.t("bots.issues.status_failed"):get(),
			tone = "danger",
		}
	end)
end

local function manual_dialog(): Node
	return ds.Dialog {
		id = "bots-issue-manual-completion",
		open = manual_open,
		title = ui.t("bots.issues.manual_title"):get(),
		size = "sm",
		ui.column {
			gap = "$space.2",
			ds.Text { ui.t("bots.issues.manual_hint"):get(), wrap = true },
			ds.TextField { value = manual_pr, placeholder = ui.t("bots.issues.manual_pr"):get(), w_full = true },
			ds.TextArea { value = manual_note, placeholder = ui.t("bots.issues.manual_note"):get(), rows = 2, w_full = true },
			ds.Text { manual_error, tone = "danger", wrap = true },
		},
		confirm = {
			label = ui.t("bots.issues.manual_confirm"):get(),
			busy = manual_busy,
			disabled = ui.computed(function(): boolean
				return manual_pr:get():match("%S") == nil or manual_note:get():match("%S") == nil
			end),
			on_click = function()
				local target = manual_target:get()
				manual_busy:set(true)
				manual_error:set("")
				bots.call("SetTicketStatus", {
					ticketId = target.ticket,
					targetDeviceId = target.device,
					status = "done",
					goalRevision = target.preview.goalRevision,
					controlRevision = target.preview.controlRevision,
					resultRevision = target.preview.resultRevision,
					pullRequest = manual_pr:get(),
					note = manual_note:get(),
				}):after(function()
					manual_busy:set(false)
					manual_open:set(false)
					bots.refresh()
				end, function(err: any)
					manual_busy:set(false)
					manual_error:set(if type(err) == "string" and err ~= "" then err else ui.t("bots.issues.status_failed"):get())
				end)
			end,
		},
	}
end

-- Whether a carried ticket can land on `key`'s group: only a ticket this
-- screen drags and only on a status a person may pick, other than the one
-- it is already in.
local function can_drop(key: string, payload: any): boolean
	if not TARGET[key] or type(payload) ~= "table" then
		return false
	end
	local id = payload.bot_issue
	return type(id) == "string" and id ~= "" and payload.status ~= key
end

local function archive(ticket: bots.TicketSummary)
	local want = not (ticket.archived == true)
	bots.call("ArchiveTicket", {
		ticketId = ticket.id,
		archived = want,
		targetDeviceId = bots.owner_device(ticket),
	}):after(function()
		bots.refresh()
	end, function()
		toast.show {
			title = ui.t(if want then "bots.issues.archive_failed" else "bots.issues.restore_failed"):get(),
			tone = "danger",
		}
	end)
end

-- What sits before a row's actions: the canonical status of a waiting
-- issue (what it waits for is in its need), the alias on something
-- underway, or the state an archived issue had.
local function meta_of(ticket: bots.TicketSummary): string
	if ticket.archived == true then
		return if ticket.status and ticket.status ~= ""
			then ui.t("bots.issues.archived_status", { status = status_name(ticket.status) }):get()
			else ""
	end
	if ticket.status == "waiting" then
		if bots.ticket_state(ticket) == "waiting-external" then
			return ui.t("bots.outcome.waiting_external"):get()
		end
		return status_name("waiting")
	end
	if ticket.status == "running" then
		return ticket.alias or ""
	end
	return ""
end

-- Placeholder links such as `https://github.com/example/repo/pull/7` (or
-- example hosts) are not a real pull request and never render as a PR chip.
local function placeholder_host(host: string): boolean
	if host == "localhost" or host == "127.0.0.1" or host == "0.0.0.0" then
		return true
	end
	for _, suffix in ipairs({ ".invalid", ".test", ".example", ".localhost" }) do
		if #host > #suffix and string.sub(host, #host - #suffix + 1) == suffix then
			return true
		end
	end
	for _, bad in ipairs({ "example.com", "example.org", "example.net", "example.invalid" }) do
		if host == bad then
			return true
		end
	end
	return false
end

local function placeholder_repo(owner: string, repo: string): boolean
	for _, bad in ipairs({
		"example",
		"example-org",
		"owner",
		"placeholder",
		"your-name",
		"your-org",
		"your-username",
		"yourname",
		"username",
	}) do
		if owner == bad then
			return true
		end
	end
	for _, bad in ipairs({ "example", "your-repo", "your_repo", "placeholder", "repository" }) do
		if repo == bad then
			return true
		end
	end
	return false
end

-- A ticket's pull request link and its short name ("PR #186").
local function pr_of(ticket: bots.TicketSummary): (string?, string?)
	local url = ticket.pullRequest
	if type(url) ~= "string" then
		return nil, nil
	end
	url = string.match(url, "^%s*(.-)%s*$") or ""
	local rest = string.match(url, "^[Hh][Tt][Tt][Pp][Ss]?://(.+)$")
	if not rest then
		return nil, nil
	end
	local authority, path = string.match(rest, "^([^/?#]*)(.*)$")
	if not authority or authority == "" or string.find(authority, "@", 1, true) then
		return nil, nil
	end
	local host = string.lower((string.gsub(authority, ":%d+$", "")))
	host = (string.gsub(host, "%.$", ""))
	if not string.find(host, ".", 1, true) or placeholder_host(host) then
		return nil, nil
	end
	local parts: { string } = {}
	for part in string.gmatch(string.match(path or "", "^[^?#]*") or "", "[^/]+") do
		table.insert(parts, part)
	end
	local marker: number? = nil
	local number: string? = nil
	for index = 1, #parts - 1 do
		local next_part = parts[index + 1]
		if
			(
				parts[index] == "pull"
				or parts[index] == "merge_requests"
				or parts[index] == "pull-requests"
			)
			and string.match(next_part, "^%d+$")
			and tonumber(next_part)
			and tonumber(next_part) > 0
		then
			marker = index
			number = next_part
			break
		end
	end
	if not marker or not number then
		return nil, nil
	end
	local repo_index = if parts[marker - 1] == "-" then marker - 2 else marker - 1
	local owner_index = repo_index - 1
	if owner_index < 1 then
		return nil, nil
	end
	if placeholder_repo(string.lower(parts[owner_index]), string.lower(parts[repo_index])) then
		return nil, nil
	end
	return url, `PR #{number}`
end

-- The PR a ticket's worker opened, as a link that goes where a PR link in
-- the chat goes (the app's browser tab when Nia takes links, else the
-- system's browser). Clicking it never opens the worker row underneath.
local function pr_chip(ticket: bots.TicketSummary, url: string, label: string): Node
	return ui.button {
		id = `bots-issue-pr-{ticket.id}`,
		class = "bot-issue-pr",
		label = label,
		h = 22,
		shrink = 0,
		items = "center",
		gap = "$space.1",
		px = "$space.1",
		rounded = "$radius.sm",
		bg = "$nia.tone.accent.wash",
		hover = { opacity = 0.85 },
		active = { bg = "$pressed" },
		cursor = "pointer",
		focus = { outline = 2, outline_color = "$accent" },
		tooltip = url,
		on_click = function()
			Links.open(url)
		end,
		ds.Icon { name = "pull-request", size = 11, color = "$nia.tone.accent.ink" },
		ui.text {
			label,
			text_size = "$font.size.xs",
			weight = "$font.weight.medium",
			color = "$nia.tone.accent.ink",
			tabular = true,
		},
	}
end

-- A ticket's status mark, as the button that opens the status menu:
-- the states a person may pick (the ticket's own is left out), each named
-- as its group is.
local function status_menu(ticket: bots.TicketSummary, group: any): Node
	local label = ui.t("bots.issues.change_status"):get()
	return ds.Dropdown {
		value = status_pick,
		items = function(): { any }
			local out: { any } = {}
			for _, key in TARGETS do
				if key ~= ticket.status then
					table.insert(out, { value = key, label = title_of(key) })
				end
			end
			return out
		end,
		search = false,
		row_style = "plain",
		width = 168,
		placement = { side = "bottom", align = "start", offset = 6 },
		label = label,
		on_choose = function(value: string)
			-- (The panel writes its pick to the shared state; only this row's
			-- move matters, so clear it before the next menu opens.)
			status_pick:set("")
			change_status(ticket.id, ticket.status, value, bots.owner_device(ticket))
		end,
		trigger = function(menu: any): Node
			return ui.button {
				id = `bots-issue-status-{ticket.id}`,
				class = "bot-issue-status",
				label = label,
				-- (As wide as the glyph it replaces, so titles stay lined up
				-- under the group's title; a little taller to aim at.)
				w = 16,
				h = 22,
				shrink = 0,
				items = "center",
				justify = "center",
				rounded = "$radius.sm",
				bg = "#00000000",
				hover = { bg = "$hover" },
				active = { bg = "$pressed" },
				cursor = "pointer",
				focus = { outline = 2, outline_color = "$accent" },
				expanded = function(): boolean
					return menu.open:get()
				end,
				on_click = menu.toggle,
				status_glyph(group.key, 16),
			}
		end,
	}
end

local function row(ticket: bots.TicketSummary, id_w: number, open_worker: (any) -> ()): Node
	local group = GROUP[if ticket.archived then "archived" else bots.ticket_state(ticket)] or GROUP.todo
	local archived = ticket.archived == true
	local action_label = if archived then ui.t("bots.issues.restore"):get() else ui.t("bots.issues.archive"):get()
	local code = bots.code(ticket)
	local title = `{code} · {ticket.title}`
	local shown = meta_of(ticket)
	local pr_url, pr_label = pr_of(ticket)
	-- An unarchived row is carried by the pointer to a status group; archived
	-- rows stay put.
	local draggable = not archived and group.key ~= "waiting-external"
	local on_drag: (() -> any)? = nil
	local drag_preview: ((any) -> Node)? = nil
	local on_drag_end: ((any, boolean) -> ())? = nil
	if draggable then
		on_drag = function(): any
			drop_over:set("")
			dragging:set(ticket.id)
			return { bot_issue = ticket.id, status = ticket.status, device = bots.owner_device(ticket) }
		end
		drag_preview = function(_payload: any): Node
			return ui.row {
				h = 34,
				px = "$space.2",
				gap = "$space.2",
				shrink = 0,
				items = "center",
				rounded = "$radius.md",
				bg = "$surface.overlay",
				border = 1,
				border_color = "$border",
				shadow = "$shadow.sm",
				status_glyph(group.key, 16),
				ds.FadeText {
					title,
					max_w = 260,
					text_size = "$font.size.sm",
					weight = "$font.weight.medium",
					color = "$text.primary",
				},
			}
		end
		on_drag_end = function(payload: any, _accepted: boolean)
			if type(payload) == "table" and payload.bot_issue ~= ticket.id then
				return
			end
			dragging:set("")
			drop_over:set("")
		end
	end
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
		on_drag = on_drag,
		drag_preview = drag_preview,
		drag_preview_anchor = { 0, 0.5 },
		drag_preview_offset = { 12, 0 },
		on_drag_end = on_drag_end,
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
			if draggable
				then status_menu(ticket, group)
				else status_glyph(group.key, 16),
			ds.FadeText {
				ticket.title,
				grow = 1,
				min_w = 0,
				text_size = "$font.size.md",
				weight = "$font.weight.medium",
				color = if archived then "$text.secondary" else "$text.primary",
			},
			if pr_url and pr_label then pr_chip(ticket, pr_url, pr_label) else nil,
			if shown ~= ""
				then ui.text {
					shown,
					shrink = 0,
					text_size = "$font.size.sm",
					color = "$text.tertiary",
				}
				else nil,
			-- (Archive and delete act on the ticket's own ledger: a ticket
			-- synced from another device forwards there, naming that device.)
			ui.row {
				shrink = 0,
				items = "center",
				gap = "$space.1",
				ds.IconButton {
					label = ui.t("bots.outcome.details"):get(),
					icon = "list",
					size = "sm",
					tone = "quiet",
					on_click = function() details.open(ticket) end,
				},
				ds.IconButton {
					label = action_label,
					icon = if archived then "archive-up-minimalistic" else "archive-minimalistic",
					size = "sm",
					tone = "quiet",
					on_click = function()
						archive(ticket)
					end,
				},
			},
		},
	}
end

local function group_head(group: any, count: number, lit: () -> boolean): Node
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
		-- (Under a carried ticket: the group it would drop into lights up.)
		border = 1,
		border_color = function(): string
			return if lit() then "$accent" else "#00000000"
		end,
		bg = function(): string
			return if lit() then "$nia.selected.flat.bg" else "$nia.sidebar.tint"
		end,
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
		status_glyph(group.key, 16),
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
	}
end

function M.view(bot_id: string, open_worker: (any) -> ()): Node
	local groups = ui.computed(function(): { any }
		local needle = string.lower(string.match(query:get() or "", "^%s*(.-)%s*$") or "")
		local only = filter:get() or "all"
		-- (Read here so the groups follow a drag: while one is carried, the
		-- empty target groups show up to be dropped on.)
		local carrying = dragging:get() ~= ""
		-- (Read the Bot list here too, so the rows follow it: a ticket whose
		-- row carries no deviceId of its own still finds the device its Bot
		-- lives on through bots.owner_device.)
		local _bots = bots.bots:get()
		local by: { [string]: { bots.TicketSummary } } = {}
		for _, g in GROUPS do
			by[g.key] = {}
		end
		local total = 0
		local id_chars = 0
		for _, ticket in bots.tickets:get() do
			if ticket.botId == bot_id then
				total += 1
				local code = bots.code(ticket)
				id_chars = math.max(id_chars, string.len(string.upper(code)))
				local key = if ticket.archived then "archived" else bots.ticket_state(ticket)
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
			if #list > 0 or (carrying and TARGET[g.key]) then
				table.insert(out, { key = g.key, items = list, id_w = id_w })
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
				label = ui.t(if f.value == "waiting-external" then "bots.outcome.waiting_external" else "bots.issues.filter_" .. f.value):get(),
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
		details.dialog(),
		manual_dialog(),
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
				icon = function(): Icon.Name
					return if any_open:get() then "collapse-arrows" else "expand-arrows"
				end,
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
						id = `bots-issues-drop-{group.key}`,
						w_full = true,
						gap = "$space.1",
						drop_when = function(payload: any): boolean
							return can_drop(group.key, payload)
						end,
						on_drag_over = function(_payload: any)
							if drop_over:peek() ~= group.key then
								drop_over:set(group.key)
							end
						end,
						on_drag_leave = function(_payload: any)
							if drop_over:peek() == group.key then
								drop_over:set("")
							end
						end,
						on_drop = function(payload: any)
							drop_over:set("")
							dragging:set("")
							if can_drop(group.key, payload) then
								change_status(payload.bot_issue, payload.status, group.key, payload.device)
							end
						end,
						group_head(group, #group.items, function(): boolean
							return drop_over:get() == group.key
						end),
						-- (Shown only while a ticket is carried: a target with no
						-- tickets yet says where to let it go.)
						ui.show(function(): boolean
							return #group.items == 0
						end, ui.row {
							w_full = true,
							h = 38,
							shrink = 0,
							items = "center",
							pl = ui.raw(52, "lines up with a row's title"),
							rounded = "$radius.md",
							border = 1,
							border_color = "#00000000",
							ui.text {
								ui.t("bots.issues.drop_here", { status = title_of(group.key) }):get(),
								text_size = "$font.size.sm",
								color = "$text.tertiary",
							},
						}),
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
