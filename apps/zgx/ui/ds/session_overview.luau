--!strict
-- Session overview: T3 Code's overview card, floating at a session's right
-- beside its conversation, opened and closed by the title bar's overview
-- button (screens/shell/title_bar).
--
--   Overlay { id?, width? }   the card, placed in a session page's root
--                     (absolute, beside the conversation's column); nothing
--                     while it is closed
--   Panel { id?, width? }     the card itself
--   open() / toggle() the remembered switch; `open` is persisted, so it
--                     stays as it was across a reload and a relaunch
--
-- It reads what Nia knows: the session's device and project, its branch,
-- the project's git status (the watched worktree's `files.git`), its side
-- chats and subagents (the "Previous agents" list). What Nia doesn't report
-- per session (a pull request, a commit title, line counts) is shown as a
-- quiet placeholder and says so when clicked; counts of changed files are
-- the real ones the files watcher reports.

local ds = require("@ds")
local sessions = require("@app/account/sessions")
local store = require("@app/screens/chat/store")
local boundary = require("@app/screens/shell/boundary")
local files = require("@app/screens/files/api")
local control = require("@ds/control")
local motion = require("@ds/motion")
local toast = require("@ds/toast")
local status = require("@ds/status")
local prefs = require("@app/screens/settings/prefs")

local M = {}

local ICON = 18
local CHEVRON = 14
local ROW_H = 36
local WIDTH = 340
local PAD = "$space.2"
local ROW_RADIUS = "$radius.sm"
local PANEL_ID = "session-overview"
-- How much wider than the conversation's measure the transcript runs (its
-- side, each way, so text fades as it passes behind): screens/chat/session.
local COLUMN_SIDE = 24
-- The conversation settings button (an `sm` IconButton, at the chat's top
-- right: screens/shell/page) and the room the card keeps clear of it.
local GEAR = 22
local GAP = 8
local INSET = 12
-- T3 Code's breathing room between the card and the conversation's
-- column: inline only when both fit.
local CLEARANCE = 32
-- The card is pinned to the chat's right edge, under the conversation
-- settings button.
local CARD_TOP = INSET + GEAR + GAP

-- The remembered switch and folds. A reload keeps them (module state kept
-- across a reload of the scripts, as ui.persist keeps them across launches).
M.open = ui.persist("session_overview_open", true)
-- Narrow chats (too narrow to hold the card beside the conversation): the
-- card becomes a popover, hidden until the switch opens it, and gone when
-- the pointer or the window leaves it (T3 Code's inline vs popover).
local popover_open = ui.state("session_overview_popover_open", false)
local inline = ui.state("session_overview_inline", false)
local dismissed_at = 0
local diff_state = ui.state("session_overview_diff", nil :: any)
local commits_state = ui.state("session_overview_commits", nil :: any)
local agents_open = ui.persist("session_overview_agents_open", false)
local commit_open = ui.persist("session_overview_commit_open", false)
local changes_open = ui.persist("session_overview_changes_open", false)

-- Whether the chat `w` across leaves room for the card beside its
-- conversation column (centred at the conversation's measure).
function M.fits(w: number): boolean
	if w <= 0 then
		return false
	end
	local column = prefs.conversation_measure() + COLUMN_SIDE
	local column_right = w / 2 + column / 2
	return w - INSET - WIDTH - CLEARANCE >= column_right
end

-- Whether the card shows now (docked when the chat leaves room, else as
-- an open popover).
function M.shown(): boolean
	if inline:get() then
		return M.open:get()
	end
	return popover_open:get()
end

function M.toggle()
	if inline:peek() then
		M.open:set(not M.open:get())
	else
		-- A press on this switch while the popover is open closes it
		-- (the popover's own outside press) just before the click; don't
		-- let that same press open it again.
		if ui.now() - dismissed_at < 250 then
			dismissed_at = 0
			return
		end
		popover_open:set(not popover_open:get())
	end
end

local function say(title: string, tone: string?)
	toast.show { title = title, tone = tone or "neutral" }
end

local function copy(text: string, what: string)
	if not text or text == "" then
		return
	end
	ui.clipboard.write(text)
	say(what .. " copied")
end

local function chat_of(id: string?): sessions.Chat?
	if not id then
		return nil
	end
	for _, c in sessions.now:get().chats do
		if c.id == id then
			return c
		end
	end
	return nil
end

local function device_of(s: sessions.Chat?): sessions.Device?
	if not s then
		return nil
	end
	for _, d in sessions.devices:get() do
		if d.id == s.device then
			return d
		end
	end
	return nil
end

local function project_of(s: sessions.Chat?): sessions.Project?
	if not s or not s.project then
		return nil
	end
	for _, p in sessions.projects:get() do
		if p.id == s.project then
			return p
		end
	end
	return nil
end

local function root_of(s: sessions.Chat?, p: sessions.Project?): string?
	-- The session's own folder (its worktree) first, as the files pane
	-- looks at it; the project's folder only when it has none.
	local root = if s and s.cwd and s.cwd ~= "" then s.cwd else if p and p.path and p.path ~= "" then p.path else nil
	if not root or root == "" then
		return nil
	end
	return root
end

local function target_of(s: sessions.Chat?, p: sessions.Project?): any?
	local root = root_of(s, p)
	if not s or not root then
		return nil
	end
	return { chat = s.id, device = s.device, root = root }
end

-- The files watcher's key for a folder (as screens/files/init names it).
local function key_of(target: any): string
	return `{target.device or "here"}:{target.root or target.chat or target.space}`
end

local function device_icon(d: sessions.Device?): any
	if not d then
		return "monitor"
	elseif d.here then
		return "laptop"
	elseif d.platform == "linux" then
		return "remote-server"
	elseif d.platform == "ios" or d.platform == "android" then
		return "smartphone"
	end
	return "monitor"
end

-- A row of the card: flat, hover wash, rounded as the card is with its
-- inset. Clickable when given `on_click`, with the control ring and keys.
local function Row(props: { [any]: any }, ...: any): Node
	local box: { [any]: any } = {
		id = props.id,
		w_full = true,
		min_h = props.h or ROW_H,
		shrink = 0,
		px = PAD,
		py = "$space.1",
		gap = "$space.3",
		items = "center",
		rounded = ROW_RADIUS,
		color = props.color or "$text.primary",
	}
	if props.active then
		box.bg = function(): any
			return if props.active() then "$hover" else nil
		end
	end
	local children = table.pack(...)
	for i = 1, children.n do
		if children[i] ~= nil then
			box[#box + 1] = children[i]
		end
	end
	if props.on_click then
		box.role = "button"
		box.label = props.name or props.label
		box.focusable = true
		box.cursor = "pointer"
		box.hover = { bg = "$hover", color = "$text.primary" }
		box.focus = control.ring
		local click = props.on_click
		box.on_click = click
		box.on_key = function(e: any): boolean?
			if (e.key == "Enter" or e.key == " ") and not (e.cmd or e.ctrl or e.alt) then
				click()
				return true
			end
			return nil
		end
	else
		box.label = props.name or props.label
	end
	return ui.row(box)
end

local function glyph(name: any, color: string?): Node
	-- An icon by name, or a name taken each time it is drawn (`ds.Icon`'s
	-- own way): the device's glyph follows the session, so it comes as one.
	local inside: any = if type(name) == "string" or type(name) == "function" then ds.Icon { name = name, size = ICON, color = color or "$text.secondary" } else name
	return ui.row {
		w = ICON,
		h = ICON,
		shrink = 0,
		items = "center",
		justify = "center",
		inside,
	}
end

local function label(text: string | (() -> string), props: { [any]: any }?): Node
	local p: { [any]: any } = {
		text,
		grow = 1,
		min_w = 0,
		truncate = true,
		text_size = "$font.size.md",
		color = "$text.primary",
	}
	if props then
		for k, v in props do
			p[k] = v
		end
	end
	return ui.text(p)
end

local function chevron(down: any): Node
	return ds.Icon {
		name = function(): string
			local shown = if type(down) == "function" then down() elseif type(down) == "table" and down.get then down:get() else down
			return if shown then "alt-arrow-down" else "alt-arrow-right"
		end,
		size = CHEVRON,
		color = "$text.tertiary",
	}
end

local function divider(): Node
	return ui.row {
		w_full = true,
		py = "$space.2",
		px = PAD,
		ui.div { w_full = true, h = 1, bg = "$nia.group.rule" },
	}
end

-- Finder's blue tile, as near as tokens allow: the smiley is Nia's folder
-- mark on the Finder blue.
local function finder_glyph(): Node
	return ui.row {
		w = ICON,
		h = ICON,
		shrink = 0,
		items = "center",
		justify = "center",
		rounded = ui.raw(5, "concentric with the card's 12 at its 8-point inset, a Finder icon's own square"),
		bg = "$info",
		ds.Icon { name = "folder", size = 11, color = "$background" },
	}
end

-- An agent's mark: the orange starburst, with the green dot at its corner.
local function agent_glyph(active: boolean): Node
	return ui.row {
		relative = true,
		w = ICON,
		h = ICON,
		shrink = 0,
		items = "center",
		justify = "center",
		ds.Icon { name = "star-bold", size = 16, color = "$warning" },
		ui.div {
			absolute = true,
			right = ui.raw(0, "the dot's corner on the mark, T3 Code's own"),
			bottom = ui.raw(0, "the dot's corner on the mark, T3 Code's own"),
			w = 7,
			h = 7,
			rounded = "$radius.full",
			bg = if active then "$success" else "$text.tertiary",
			border = 1,
			border_color = "$nia.menu.solid",
		},
	}
end

-- The agents under a session: its side chats and its live subagents,
-- newest first. Each carries how to open it (a lane).
type Agent = {
	id: string,
	kind: "side_chat" | "subagent",
	title: string,
	at: number?,
	active: boolean,
	item: any,
}

local function agents_of(s: sessions.Chat?): { Agent }
	if not s then
		return {}
	end
	local out: { Agent } = {}
	for _, c in sessions.children(s.id) do
		local working = c.status == "working" or c.status == "connecting" or c.status == "waiting" or c.status == "input" or c.status == "approval" or c.status == "plan"
		out[#out + 1] = {
			id = c.id,
			kind = "side_chat",
			title = if c.title and c.title ~= "" then c.title else "Side chat",
			at = if c.since then c.since else if c.updated then c.updated else c.created,
			active = working,
			item = c,
		}
	end
	local lanes = boundary.load("@app/screens/chat/lanes")
	local subs: { any } = if lanes and (lanes.subagents :: any) then (lanes.subagents :: any)() else {}
	for _, sub in subs do
		out[#out + 1] = {
			id = tostring(sub.ref or sub.id or #out),
			kind = "subagent",
			title = if sub.title and sub.title ~= "" then sub.title else "Subagent",
			at = sub.at,
			active = sub.status ~= "done" and sub.status ~= "failed",
			item = sub,
		}
	end
	table.sort(out, function(a: Agent, b: Agent): boolean
		return (a.at or 0) > (b.at or 0)
	end)
	return out
end

local function open_agent(s: sessions.Chat, a: Agent)
	local lanes = boundary.load("@app/screens/chat/lanes")
	if not lanes or not lanes.opener then
		say("No right panel to open this agent in")
		return
	end
	if a.kind == "side_chat" then
		(lanes.open :: any)(s.id, { kind = "side_chat", id = a.id, title = a.title })
	else
		(lanes.open_subagent :: any)(s.id, a.item)
	end
end

export type PanelProps = {
	id: (() -> string?)?,
	-- The room the chat has (its page's width), followed as the panel opens,
	-- the sidebar folds or the window splits: the card sits at the
	-- conversation's right edge with it, not at the window's.
	width: (() -> number)?,
}

function M.Panel(id: (() -> string?)?, width: (() -> number)?, floating: boolean?): Node
	-- Inline, the card pins to the chat's right edge under the settings
	-- button (T3 Code's card, right-aligned); floating (popover), the
	-- popover places it.
	local function sid(): string?
		if id then
			local got = id()
			if got and got ~= "" then
				return got
			end
		end
		local s = store.session:get() :: any
		if s and s.id and s.state ~= "missing" then
			return s.id
		end
		return nil
	end
	local function session(): sessions.Chat?
		return chat_of(sid())
	end
	local function project(): sessions.Project?
		return project_of(session())
	end
	local function device(): sessions.Device?
		return device_of(session())
	end
	local function branch(): string?
		local s = session()
		if not s then
			return nil
		end
		if s.branch and s.branch ~= "" then
			return s.branch
		end
		return nil
	end

	-- Follow the session's worktree for its git status while the panel is
	-- open (the files watcher shares one watch per folder).
	ui.effect(function()
		local t = target_of(session(), project())
		if not t or not files.watch then
			return
		end
		local key = key_of(t)
		local ok, req = pcall(function()
			return files.watch(key, t)
		end)
		if not ok then
			return
		end
		if req and req.after then
			req:after(function() end, function() end)
		end
		return function()
			pcall(function()
				local gone = files.unwatch(key)
				if gone and gone.after then
					gone:after(function() end, function() end)
				end
			end)
		end
	end)

	local changes = ui.computed(function(): any?
		local t = target_of(session(), project())
		if not t then
			return nil
		end
		local all = files.git:get()
		local map = all and all[key_of(t)]
		if not map then
			return nil
		end
		local added, deleted, modified, renamed = 0, 0, 0, 0
		local list: { { path: string, kind: string } } = {}
		for path, kind in map do
			if kind == "added" or kind == "untracked" then
				added += 1
			elseif kind == "deleted" then
				deleted += 1
			elseif kind == "renamed" then
				renamed += 1
			else
				modified += 1
			end
			list[#list + 1] = { path = path, kind = kind }
		end
		table.sort(list, function(a, b)
			return a.path < b.path
		end)
		return { added = added, deleted = deleted, modified = modified + renamed, total = #list, list = list }
	end)

	local agents = ui.computed(function(): { Agent }
		return agents_of(session())
	end)

	local function target_key(): string
		local s = session()
		local t = target_of(s, project())
		if not t then
			return ""
		end
		local b = if s and s.branch then s.branch else ""
		return `{key_of(t)}|{b}`
	end

	-- The checkout's diff summary and recent commits, asked of the
	-- session's device; asked again as the watched files change.
	ui.effect(function()
		local t = target_of(session(), project())
		local tk = target_key()
		if not t or tk == "" then
			return
		end
		-- (Follows the git status watch beside the files watch.)
		local _ = files.git:get()
		local live = true
		if files.git_diff then
			local req = files.git_diff(t)
			if req and req.after then
				req:after(function(res: any)
					if live then
						diff_state:set({ key = tk, data = res })
					end
				end, function(err: any)
					if live then
						diff_state:set({ key = tk, error = if type(err) == "table" and err.message then tostring(err.message) else tostring(err) })
					end
				end)
			end
		end
		if files.git_commits then
			local req = files.git_commits(t, 6)
			if req and req.after then
				req:after(function(res: any)
					if live then
						commits_state:set({ key = tk, data = res })
					end
				end, function(err: any)
					if live then
						commits_state:set({ key = tk, error = if type(err) == "table" and err.message then tostring(err.message) else tostring(err) })
					end
				end)
			end
		end
		return function()
			live = false
		end
	end)

	local diff = ui.computed(function(): any?
		local st = diff_state:get()
		if st and st.key == target_key() then
			return st.data
		end
		return nil
	end)

	local diff_settled = ui.computed(function(): boolean
		local st = diff_state:get()
		return st ~= nil and st.key == target_key()
	end)

	local commits = ui.computed(function(): { { sha: string, subject: string, author: string?, at: string? } }
		local st = commits_state:get()
		if st and st.key == target_key() and st.data and st.data.commits then
			return st.data.commits
		end
		return {}
	end)

	local latest_commit = ui.computed(function(): any?
		local list = commits:get()
		return list[1]
	end)

	local commits_settled = ui.computed(function(): boolean
		local st = commits_state:get()
		return st ~= nil and st.key == target_key()
	end)

	local function is_here(): boolean
		local s = session()
		if not s then
			return true
		end
		local d = device_of(s)
		if d then
			return d.here == true
		end
		local now = sessions.now:get()
		return s.device == now.here
	end

	local function reveal()
		local s = session()
		local t = target_of(s, project())
		if not s or not t then
			say("No project folder for this session", "warning")
			return
		end
		if not files.reveal then
			say("Can't open folders from here", "warning")
			return
		end
		local req = files.reveal(t, "")
		if req and req.after then
			req:after(function() end, function(err: any)
				say(if err and err.message then tostring(err.message) else "Couldn't open in Finder", "danger")
			end)
		end
	end

	local function add_script()
		local s = session()
		local p = project_of(s)
		if p and p.run_actions and #p.run_actions == 0 then
			say("This project has no scripts yet", "neutral")
			return
		end
		say("Project scripts live in the panel home", "info")
	end

	local function copy_branch()
		local b = branch()
		if not b then
			say("This session isn't on a branch")
			return
		end
		copy(b, "Branch")
	end

	local function device_copy()
		local s = session()
		local p = project_of(s)
		local root = root_of(s, p)
		if not root then
			say("No project path to copy", "warning")
			return
		end
		copy(root, "Project path")
	end

	local function commit_copy()
		local s = session()
		local lines = {
			`session: {if s then s.id else "—"}`,
			`branch: {branch() or "—"}`,
		}
		copy(table.concat(lines, "\n"), "Session details")
	end

	local function changes_text(): string
		local c = changes:get()
		if not c then
			return "—"
		end
		if c.total == 0 then
			return "Clean"
		end
		return `{c.total} changed`
	end

	local card = ds.Glass {
		id = PANEL_ID,
		absolute = not floating,
		top = if floating then nil else ui.raw(CARD_TOP, "the card's inset from the chat's top"),
		right = if floating then nil else ui.raw(INSET, "the card's inset from the chat's right edge"),
		w = if floating then nil else WIDTH,
		w_full = floating == true,
		kind = "menu",
		rounded = "$radius.xl",
		p = PAD,
		gap = 0,
		-- The device: where the session runs, with the copy button.
		Row(
			{ id = "overview-device", label = "Device", color = "$text.secondary" },
			glyph(function(): any
				return device_icon(device())
			end, "$text.secondary"),
			label(function(): string
				local d = device()
				if d then
					return d.name
				end
				local s = session()
				return if s then s.device else "This device"
			end, { color = "$text.secondary" }),
			ds.IconButton {
				id = "overview-device-copy",
				label = "Copy project path",
				size = "sm",
				tone = "quiet",
				tooltip_side = "left",
				on_click = device_copy,
				ds.Icon { name = "copy", size = 15 },
			}
		),
		-- Finder: reveal the project's folder on this Mac (a session on
		-- another device has no Finder here to open it in).
		ui.show(function(): boolean
			return is_here()
		end, Row(
			{
				id = "overview-finder",
				label = "Open in Finder",
				on_click = reveal,
			},
			finder_glyph(),
			label("Open in Finder"),
			chevron()
		)),
		-- Project scripts.
		Row(
			{
				id = "overview-add-script",
				label = "Add project script",
				on_click = add_script,
			},
			glyph("plus", "$text.secondary"),
			label("Add project script")
		),
		divider(),
		-- Branch.
		Row(
			{
				id = "overview-branch",
				label = "Branch",
				name = function(): string
					local b = branch()
					return if b then `Branch {b}, copy` else "Branch, none"
				end,
				on_click = copy_branch,
			},
			glyph("git-branch", "$text.secondary"),
			label(function(): string
				return branch() or "No branch"
			end, { color = function(): string
				return if branch() then "$text.primary" else "$text.tertiary"
			end }),
			chevron()
		),
		-- The checkout's latest commit.
		Row(
			{
				id = "overview-commit-title",
				h = 44,
				label = "Commit message",
				on_click = commit_copy,
			},
			glyph("git-commit", "$success"),
			label(function(): string
				local c = latest_commit:get()
				if c and c.subject and c.subject ~= "" then
					return c.subject
				end
				if not commits_settled:get() then
					return "…"
				end
				return "No commits yet"
			end, { wrap = true, color = "$text.secondary" })
		),
		-- Commit: folds to explain what Nia knows.
		Row(
			{
				id = "overview-commit",
				label = "Commit",
				on_click = function()
					commit_open:set(not commit_open:get())
				end,
				active = function(): boolean
					return commit_open:get()
				end,
			},
			glyph("git-commit", "$text.tertiary"),
			label("Commit", { color = "$text.tertiary" }),
			chevron(commit_open)
		),
		ui.show(commit_open, ui.column {
			w_full = true,
			px = "$space.2",
			pb = "$space.2",
			gap = "$space.1",
			ui.each(commits, function(c: any): Node
				return ui.row {
					w_full = true,
					h = 24,
					items = "center",
					gap = "$space.2",
					ui.text {
						if c.sha and #c.sha > 7 then string.sub(c.sha, 1, 7) else (c.sha or ""),
						shrink = 0,
						text_size = "$font.size.sm",
						color = "$text.tertiary",
						font = "$font.mono",
					},
					ui.text {
						c.subject or "",
						grow = 1,
						min_w = 0,
						truncate = true,
						text_size = "$font.size.sm",
						color = "$text.secondary",
					},
				}
			end, {
				key = function(c: any): string
					return c.sha or ""
				end,
			}),
			ui.show(function(): boolean
				return #commits:get() == 0
			end, ui.text {
				"Couldn't read this folder's commits",
				w_full = true,
				wrap = true,
				text_size = "$font.size.sm",
				color = "$text.tertiary",
			}),
		}),
		-- Changes: the watched worktree's real git status counts.
		Row(
			{
				id = "overview-changes",
				label = "Changes",
				on_click = function()
					changes_open:set(not changes_open:get())
				end,
				active = function(): boolean
					return changes_open:get()
				end,
			},
			glyph("file-diff", "$text.secondary"),
			label("Changes"),
			ui.text { "vs worktree…", shrink = 0, text_size = "$font.size.md", color = "$text.tertiary" },
			ui.row {
				shrink = 0,
				items = "center",
				gap = "$space.2",
				ui.show(
					function(): boolean
						local d = diff:get()
						return d ~= nil and (d.additions or 0) > 0
					end,
					ui.text {
						function(): string
							local d = diff:get()
							return if d then `+{d.additions}` else ""
						end,
						text_size = "$font.size.md",
						color = "$success",
						tabular = true,
					}
				),
				ui.show(
					function(): boolean
						local d = diff:get()
						return d ~= nil and (d.deletions or 0) > 0
					end,
					ui.text {
						function(): string
							local d = diff:get()
							return if d then `−{d.deletions}` else ""
						end,
						text_size = "$font.size.md",
						color = "$danger",
						tabular = true,
					}
				),
				ui.show(
					function(): boolean
						local d = diff:get()
						return d ~= nil and (d.additions or 0) == 0 and (d.deletions or 0) == 0
					end,
					ui.text {
						"Clean",
						text_size = "$font.size.sm",
						color = "$text.tertiary",
						tabular = true,
					}
				),
				ui.show(
					function(): boolean
						return diff:get() == nil
					end,
					ui.text {
						function(): string
							local c = changes:get()
							if c then
								return changes_text()
							end
							return if diff_settled:get() then "—" else "…"
						end,
						text_size = "$font.size.sm",
						color = "$text.tertiary",
						tabular = true,
					}
				),
			}
		),
		ui.show(changes_open, ui.column {
			w_full = true,
			px = "$space.2",
			pb = "$space.2",
			gap = "$space.1",
			ui.each(ui.computed(function(): { { path: string, kind: string, added: number?, deleted: number? } }
				local d = diff:get()
				if d and d.files then
					local out: { { path: string, kind: string, added: number?, deleted: number? } } = {}
					for _, f in d.files do
						out[#out + 1] = { path = f.path, kind = f.status or "modified", added = f.additions, deleted = f.deletions }
					end
					return out
				end
				local c = changes:get()
				return if c then c.list else {}
			end), function(f: { path: string, kind: string, added: number?, deleted: number? }): Node
				local hue = if f.kind == "added" or f.kind == "untracked" or f.kind == "Added"
					then "$success"
					elseif f.kind == "deleted" or f.kind == "Deleted" then "$danger"
					elseif f.kind == "modified" or f.kind == "renamed" or f.kind == "Modified" or f.kind == "Renamed" then "$warning"
					else "$text.secondary"
				return ui.row {
					w_full = true,
					h = 24,
					items = "center",
					gap = "$space.2",
					ui.div { w = 6, h = 6, shrink = 0, rounded = "$radius.full", bg = hue },
					ui.text {
						f.path,
						grow = 1,
						min_w = 0,
						truncate = true,
						text_size = "$font.size.sm",
						color = "$text.secondary",
					},
					ui.show(
						function(): boolean
							return f.added ~= nil or f.deleted ~= nil
						end,
						ui.row {
							shrink = 0,
							items = "center",
							gap = "$space.1",
							ui.show(function(): boolean
								return (f.added or 0) > 0
							end, ui.text {
								function(): string
									return `+{f.added}`
								end,
								text_size = "$font.size.xs",
								color = "$success",
								tabular = true,
							}),
							ui.show(function(): boolean
								return (f.deleted or 0) > 0
							end, ui.text {
								function(): string
									return `−{f.deleted}`
								end,
								text_size = "$font.size.xs",
								color = "$danger",
								tabular = true,
							}),
						}
					),
				}
			end, {
				key = function(f: { path: string, kind: string }): string
					return f.path
				end,
			}),
			ui.show(
				function(): boolean
					local d = diff:get()
					if d ~= nil then
						return #(d.files or {}) == 0
					end
					local c = changes:get()
					return c ~= nil and c.total == 0
				end,
				ui.text { "Working tree clean", text_size = "$font.size.sm", color = "$text.tertiary" }
			),
			ui.show(
				function(): boolean
					return changes:get() == nil and diff:get() == nil
				end,
				ui.text { "No git status yet for this folder", text_size = "$font.size.sm", color = "$text.tertiary" }
			),
		}),
		divider(),
		-- Previous agents: side chats and subagents, folded.
		Row(
			{
				id = "overview-agents-head",
				label = "Previous agents",
				on_click = function()
					agents_open:set(not agents_open:get())
				end,
				active = function(): boolean
					return agents_open:get()
				end,
			},
			glyph("bot", "$text.secondary"),
			label("Previous agents"),
			ui.show(
				function(): boolean
					return not agents_open:get() and #agents:get() > 0
				end,
				ui.text {
					function(): string
						return tostring(#agents:get())
					end,
					shrink = 0,
					text_size = "$font.size.md",
					color = "$text.tertiary",
					tabular = true,
				}
			),
			chevron(agents_open)
		),
		ui.show(agents_open, ui.column {
			w_full = true,
			gap = 0,
			ui.each(agents, function(a: Agent): Node
				local s = session()
				return Row(
					{
						id = `overview-agent-{a.kind}-{a.id}`,
						h = 30,
						label = a.title,
						name = `Open {a.title}`,
						on_click = function()
							if s then
								open_agent(s, a)
							end
						end,
					},
					agent_glyph(a.active),
					ui.text { a.title, grow = 1, min_w = 0, truncate = true, text_size = "$font.size.md", color = "$text.primary" },
					ui.show(
						function(): boolean
							return a.at ~= nil
						end,
						function(): Node
							return ui.text {
								function(): string
									return if a.at then status.ago(status.since(a.at)) else ""
								end,
								shrink = 0,
								text_size = "$font.size.sm",
								color = "$text.tertiary",
								tabular = true,
							}
						end
					)
				)
			end, {
				key = function(a: Agent): string
					return `{a.kind}:{a.id}`
				end,
			}),
			ui.show(
				function(): boolean
					return #agents:get() == 0
				end,
				ui.text {
					"No earlier agents for this session",
					w_full = true,
					px = "$space.2",
					py = "$space.2",
					text_size = "$font.size.sm",
					color = "$text.tertiary",
				}
			),
		}),
	}
	return card
end

function M.Overlay(id: (() -> string?)?, width: (() -> number)?): Node
	-- Which presentation the chat's width allows (T3 Code's inline vs
	-- popover): followed as the chat resizes, the sidebar folds or the
	-- window splits. Returning to inline closes a popover left open, so it
	-- can't reopen unasked when the chat narrows again.
	ui.effect(function()
		local w = if width then width() else 0
		local now = M.fits(w)
		if inline:peek() ~= now then
			inline:set(now)
			if now and popover_open:peek() then
				popover_open:set(false)
			end
		end
	end)
	-- A popover closed by a press away (zgx closes it by putting its open
	-- state false, without `on_close`): remember when, so the same press
	-- on the title bar's switch doesn't open it right back.
	local was_open = popover_open:peek()
	ui.effect(function()
		local open_now = popover_open:get()
		if was_open and not open_now then
			dismissed_at = ui.now()
		end
		was_open = open_now
	end)
	return ui.div {
		absolute = true,
		left = 0,
		top = 0,
		right = 0,
		bottom = 0,
		pointer_events = "none",
		ui.presence(function(): string
			return if inline:get() then "inline" else "popover"
		end, function(kind: string): Node
			if kind == "inline" then
				return ui.show(M.open, M.Panel(id, width, false))
			end
			return ui.popover(motion.pop_in {
				open = popover_open,
				on_close = function()
					if popover_open:peek() then
						popover_open:set(false)
						dismissed_at = ui.now()
					end
				end,
				autofocus = false,
				-- Right-aligned under the conversation settings button, at
				-- the chat's right edge (the anchor is a point).
				anchor = ui.div {
					absolute = true,
					right = INSET,
					top = CARD_TOP,
					w = 1,
					h = 0,
					pointer_events = "none",
				},
				placement = { side = "bottom", align = "end", offset = 0 },
				w = WIDTH,
				p = 0,
				gap = 0,
				build = function(): Node
					return M.Panel(id, width, true)
				end,
			})
		end, { w_full = true, h_full = true, pointer_events = "none" }),
	}
end

return M
