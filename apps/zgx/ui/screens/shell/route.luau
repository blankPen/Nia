-- Where the main window is: a new chat (`home`), a session
-- (`session/:id`) or a page of settings (`settings/:page`), in one
-- `ui.router` with the history behind and ahead (the title bar's arrows,
-- the mouse's back and forward buttons, ⌘[ and ⌘]; a trackpad's swipe
-- doesn't step it).
-- The other screens read where it is from here and move it from here:
--
--   route.make()            the router made (the shell, as it's built)
--   route.can_back()        a step back to take (`can_forward`, ahead)
--   route.current:get()     { name = "home" | "session" | "settings",
--                             project?, session?, page? } (ids)
--   route.project:get()     the project worked in: { id, device, path, name },
--                           nil for none (a new chat's choice, or the open
--                           session's)
--   route.session:get()     the session open: { id, device, cwd?, title,
--                           project? }, nil on a new chat or settings
--   route.device:get()      the device it runs on: the session's, the
--                           project's, else this Mac's (an id)
--   route.projects:get()    the projects a new chat can work in, as
--                           ds.Composer takes them ({ value, label, hue? })
--   route.open_session(id)  to that session
--   route.keep_keys()       the next arrival leaves the keys where they are
--                           (a tab strip's arrows; `take_keys_kept()`)
--   route.new_chat(project?, device?) to a new chat (in that project, a
--                           space id; "none" for none; nil, the one the
--                           sidebar's project filter narrows to, else the
--                           one chosen last), on that device if given (a device id):
--                           the composer's device picked for it (a project
--                           not there: its namesake there, else the
--                           composer's pick there; `placed`)
--   route.device_pick:get() that device, until the new chat's composer takes
--                           it ({ device }; `take_device()` reads and clears)
--   route.project_pick:get() the project a new chat was asked for (a
--                           project's "+"), until its composer takes it
--                           ({ project }; `take_project()` reads and clears);
--                           otherwise the composer keeps the one last
--                           picked on the new-chat page
--   route.settings(page?)   to settings (a page's id; else the one shown
--                           last, General at first)
--   route.leave_settings()  back where the chats were
--   route.plugin_page(plugin, page)  to a plugin's page (`plugin`, `page`:
--                           ids); the chats stay as they were under it
--   route.chat:get()        the chat route (as `current`), held while
--                           settings shows: `project` and `session` follow it
--   route.choose_project(id?) the project a new chat starts in
--
-- What it shows changes in place: each state above keeps its table while
-- what it says is the same, so a session's state moving (working, done)
-- reaches the sidebar's row, not everything that reads where you are.
-- The place survives a reload of the scripts (kept in a named state), and
-- a relaunch too: the window opens where it was left (a session, a new
-- chat in the project chosen, a plugin's page), as it is saved with each
-- move (`M.launched`).

local sessions = require("@account/sessions")
local look = require("@app/screens/shell/project_look")

local M = {}

export type Current = { name: string, project: string?, session: string?, page: string?, plugin: string?, tab: string? }
export type Project = { id: string, device: string?, path: string?, name: string? }
export type Session = { id: string, device: string?, cwd: string?, title: string?, project: string? }
export type Choice = { value: string, label: string, hue: string?, src: string?, emoji: string?, project: string? }

local ROUTES = {
	home = "/",
	session = "/session/:id",
	settings = "/settings/:page",
	plugin = "/plugin/:plugin/:page",
	bots = "/bots/:tab",
	usage = "/usage",
	scheduled = "/scheduled",
}
-- The router, made by the shell as it's built (`M.make`, from the app's
-- script, which runs again on every reload) rather than as this module
-- loads: a router declares commands and a deep-link handler, which a
-- module kept across a reload couldn't carry. Until it's made, where it
-- is reads the kept path, and a move writes it (the router starts there).
type Route = { name: string, params: { [string]: string }, path: string }
local router: any = nil
-- Bumped as a router is made: what reads where it is follows the new one.
local made = ui.state("shell_route_made", 0)

-- `path` as the router would read it (one it doesn't know is home's).
local function parse(path: string): Route
	local id = string.match(path, "^/session/([^/]+)$")
	if id then
		return { name = "session", params = { id = id }, path = path }
	end
	local page = string.match(path, "^/settings/([^/]+)$")
	if page then
		return { name = "settings", params = { page = page }, path = path }
	end
	local plugin, ppage = string.match(path, "^/plugin/([^/]+)/([^/]+)$")
	if plugin then
		return { name = "plugin", params = { plugin = plugin, page = ppage }, path = path }
	end
	local tab = string.match(path, "^/bots/([^/]+)$")
	if tab then
		return { name = "bots", params = { tab = tab }, path = path }
	end
	if path == "/usage" then
		return { name = "usage", params = {}, path = path }
	end
	if path == "/scheduled" then
		return { name = "scheduled", params = {}, path = path }
	end
	return { name = "home", params = {}, path = "/" }
end
-- Where it was left, across a relaunch: the chats' route as a path (a
-- session, a new chat, a plugin's page; never settings, which is over the
-- chats: their place under it stands), saved as it moves. Nil before any.
local last = ui.persist("shell_last_route", nil :: string?)
-- The ticket whose worker chat `id` is, if it is one: a worker chat is a
-- tab of its Bot's home chat, not a session of the left page, and is never
-- what the window comes back to on launch (screens/bots/worker_left opens
-- it on the left as a temporary view).
local function worker_ticket(id: string?): any?
	if type(id) ~= "string" or id == "" then
		return nil
	end
	local ok, bots = pcall(require, "@account/bots")
	if not ok or not bots then
		return nil
	end
	for _, t in bots.tickets:peek() do
		if t.workerChatId == id then
			return t
		end
	end
	return nil
end
-- Where the launch started: where it was left (nil, never saved), read
-- once a launch (a named state: a reload keeps the launch's), so the launch
-- can tell whether it has moved since (`M.launched`).
local function saved(): string?
	local p = last:peek()
	if type(p) ~= "string" then
		return nil
	end
	local r = parse(p)
	return if r.name == "settings" or r.name == "bots" or r.name == "usage" or r.name == "scheduled" then nil else r.path
end
local start = ui.state("shell_launch_start", saved() or "")
-- Where it is, across a reload of the scripts; a launch starts where it
-- was left, so a session opens on it at once, never on another first.
local kept = ui.state("shell_route_path", if start:peek() ~= "" then start:peek() else "/")
-- Where it is, tracked (`route:get()`), or not (`peek`).
local function here(): Route
	made:get()
	return if router then router.route:get() else parse(kept:get())
end
local function at(): Route
	return if router then router.route:peek() else parse(kept:peek())
end
-- The history behind and ahead, as the router keeps it, kept across a
-- reload of the scripts too (`ui.router` starts again from one place; its
-- history is replayed into the one made after a reload: `M.make`). Each
-- move the router makes is followed here: a step back or forward (the
-- title bar's arrows, ⌘[ ⌘], a swipe), a new place (a path past where it
-- stands, what was ahead dropped), or one in place of where it stands.
type History = { entries: { string }, at: number }
local history = ui.state("shell_route_history", { entries = { kept:peek() }, at = 1 } :: History)
-- The longest it keeps (the oldest let go first).
local HISTORY_MAX = 100
-- (Set as the next move replaces where it stands; and while a history is
-- replayed, its moves aren't new ones.)
local replacing = false
local replaying = false

-- To route `name` (`replace`: in place of where it is).
local function go(name: string, params: { [string]: string }?, replace: boolean?)
	if router then
		if replace then
			replacing = true
			router.replace(name, params)
		else
			router.navigate(name, params)
		end
		return
	end
	local path = (ROUTES :: any)[name] :: string
	for k, v in params or {} do
		path = string.gsub(path, `:{k}`, v)
	end
	kept:set(path)
end

-- The window's router, made as the shell is built (the app's script runs
-- it on every load): history behind and ahead, ⌘[ and ⌘], `nia://` links.
function M.make()
	-- (The history it had, made again: from its first place, through each
	-- after it, then back to where it stood, so what was ahead is too.)
	local h = history:peek()
	local entries = h.entries
	if #entries == 0 or entries[h.at] ~= kept:peek() then
		entries, h = { kept:peek() }, { entries = { kept:peek() }, at = 1 }
		history:set(h)
	end
	router = ui.router {
		routes = ROUTES,
		initial = entries[1],
		scheme = "nia",
		-- Back steps through every place since launch, however many (zgx
		-- keeps the last 100 unless told). What a reload replays is
		-- `HISTORY_MAX`'s.
		history = math.huge,
	}
	replaying = true
	ui.batch(function()
		for i = 2, #entries do
			router.open(entries[i])
		end
		for _ = h.at + 1, #entries do
			router.back()
		end
	end)
	replaying = false
	made:set(made:peek() + 1)
end
-- Each move the router makes, followed.
ui.effect(function()
	local path = here().path
	if not router or replaying then
		return
	end
	local h = history:peek()
	local entries, at = table.clone(h.entries), h.at
	if entries[at] == path then
		return
	end
	if replacing then
		replacing = false
		entries[at] = path
	elseif at > 1 and entries[at - 1] == path and router.can_forward:peek() then
		at -= 1
	elseif at < #entries and entries[at + 1] == path then
		at += 1
	else
		-- A new place: past where it stands, what was ahead dropped.
		for i = #entries, at + 1, -1 do
			table.remove(entries, i)
		end
		table.insert(entries, path)
		at = #entries
		while #entries > HISTORY_MAX do
			table.remove(entries, 1)
			at -= 1
		end
	end
	history:set({ entries = entries, at = at })
end)
-- Its place kept across a reload of the scripts.
ui.effect(function()
	local path = here().path
	if kept:peek() ~= path then
		kept:set(path)
	end
end)
-- The title bar's arrows.
function M.can_back(): boolean
	made:get()
	return router ~= nil and router.can_back:get()
end
function M.can_forward(): boolean
	made:get()
	return router ~= nil and router.can_forward:get()
end

-- The project a new chat starts in (a space id; "none", none).
local chosen = ui.persist("shell_project", nil :: string?)

-- `next`, or `last` where they say the same (so what reads it hears
-- nothing).
local function same(a: any, b: any): boolean
	if type(a) ~= "table" or type(b) ~= "table" then
		return a == b
	end
	for k, v in a do
		if not same(v, b[k]) then
			return false
		end
	end
	for k in b do
		if a[k] == nil then
			return false
		end
	end
	return true
end
local function steady<T>(f: () -> T): any
	local last: any = nil
	return ui.computed(function(): T
		local next = f()
		if last ~= nil and same(last, next) then
			return last
		end
		last = next
		return next
	end)
end

local function chat_of(id: string?): sessions.Chat?
	if not id then
		return nil
	end
	local now = sessions.now:get()
	for _, c in now.chats do
		if c.id == id then
			return c
		end
	end
	-- (An archived one opens too: from Settings, or the palette.)
	for _, c in now.archived or {} do
		if c.id == id then
			return c
		end
	end
	return nil
end
local function project_of(id: string?): sessions.Project?
	if not id or id == "none" then
		return nil
	end
	for _, p in sessions.projects:get() do
		if p.id == id then
			return p
		end
	end
	return nil
end

-- The route's ids, read once a change.
local where = steady(function(): Current
	local r = here()
	if r.name == "session" then
		local c = chat_of(r.params.id)
		return { name = "session", session = r.params.id, project = if c then c.project else nil }
	elseif r.name == "settings" then
		return { name = "settings", page = r.params.page }
	elseif r.name == "plugin" then
		return { name = "plugin", plugin = r.params.plugin, page = r.params.page }
	elseif r.name == "bots" then
		return { name = "bots", tab = r.params.tab }
	elseif r.name == "usage" then
		return { name = "usage" }
	elseif r.name == "scheduled" then
		return { name = "scheduled" }
	end
	local p = chosen:get()
	-- A chosen project since deleted: none chosen.
	if p and p ~= "none" and sessions.state:get() == "ready" and not project_of(p) then
		p = nil
	end
	return { name = "home", project = p }
end)
M.current = where

-- A route over the chats (settings' pages, the Bots screens): a page of its
-- own, its chat route held under it.
local function over(r: Current): boolean
	return r.name == "settings" or r.name == "bots" or r.name == "usage" or r.name == "scheduled"
end
-- Where the chats are: the route's, or, while settings shows (a page of
-- its own over the window), the chat route it was opened from, held, so
-- what shows a chat (the page, the composer, the files pane) keeps it. A
-- plugin's page is a route of its own, as a chat is: no chat is open on it.
-- (Held in a named state, so a reload of the scripts in settings still
-- has the chats where they were under it.)
local held = ui.state("shell_chat_route", { name = "home" } :: Current)
ui.effect(function()
	local now = where:get()
	if not over(now) and not same(now, held:peek()) then
		held:set(now)
	end
end)
M.chat = steady(function(): Current
	local now = where:get()
	if not over(now) then
		return now
	end
	return held:get()
end)

-- The plugin's page shown (`{ plugin, id }`), as the chats' route has it
-- (held under settings too); none on a chat. Its panel's tabs are its own.
M.page = steady(function(): { plugin: string, id: string }?
	local c = M.chat:get()
	if c.name ~= "plugin" or not c.plugin or not c.page then
		return nil
	end
	return { plugin = c.plugin, id = c.page }
end)

-- What a new chat's composer has picked: where its panel works. (Not `chosen`: that's
-- what someone chose, which a first launch with no projects asks them for.)
-- On a new chat it's the composer's pick, the route's until it has made one.
M.new_chat_project = ui.state("shell_new_chat_project", nil :: string?)
M.project = steady(function(): Project?
	local c = M.chat:get()
	local p = project_of(if c.name == "home" then (M.new_chat_project:get() or c.project) else c.project)
	if not p then
		return nil
	end
	return { id = p.id, device = p.device, path = p.path, name = p.name }
end)

M.session = steady(function(): Session?
	local c = chat_of(M.chat:get().session)
	if not c then
		return nil
	end
	return { id = c.id, device = c.device, cwd = c.cwd, title = c.title, project = c.project }
end)

M.device = steady(function(): string?
	local s = M.session:get()
	if s and s.device then
		return s.device
	end
	local p = M.project:get()
	if p and p.device then
		return p.device
	end
	return sessions.here:get()
end)

-- A new chat with nowhere to work yet (Nia's first launch): no project,
-- and none not chosen ("No project"). Its page asks for one in the
-- composer's place.
M.needs_project = ui.computed(function(): boolean
	return sessions.state:get() == "ready" and #sessions.projects:get() == 0 and M.chat:get().name == "home" and chosen:get() ~= "none"
end)

-- A project's hue: one of the palette's, the same for it every time (a
-- hue its people chose aside: `M.look`).
M.hue = look.hue
-- A project's tile, as it is now: { hue, emoji?, src? } (screens/shell/
-- project_look), nil for none.
M.look = look.by_id

M.projects = steady(function(): { Choice }
	local out: { Choice } = {}
	for _, p in sessions.projects:get() do
		local l = look.of(p)
		table.insert(out, { value = p.id, label = p.name, hue = l.hue, src = l.src, emoji = l.emoji, project = p.id })
	end
	return out
end)

-- What a session opened here is told before the route moves (the chat page's
-- store sets it: it watches that chat), in one step with the move: what
-- follows both, the route and the chat shown (the composer, the page), then
-- sees them change together and runs once, rather than once for the route and
-- again as the chat follows it. (The page goes on watching what its route
-- says: opened another way, back or by a link, the chat follows a step later.)
M.opening = nil :: ((id: string) -> ())?

function M.open_session(id: string)
	-- (No empty id: a ticket without a worker carries "", and navigating to
	-- an empty session id would leave the page loading a chat that can't
	-- exist.)
	if type(id) ~= "string" or id == "" then
		return
	end
	local r = at()
	if r.name == "session" and r.params.id == id then
		return
	end
	local opening = M.opening
	if not opening then
		go("session", { id = id })
		return
	end
	ui.batch(function()
		opening(id)
		go("session", { id = id })
	end)
end

-- Opens a project in the sidebar: narrows the list to it (the sidebar's
-- own filter), and comes home. The palette's project rows do this. The
-- sidebar registers the narrowing (it requires this module, so this one
-- can't require it back).
local show_in_sidebar: ((id: string) -> ())? = nil
function M.open_project_in_sidebar(show: (id: string) -> ())
	show_in_sidebar = show
end
function M.open_project(id: string)
	if show_in_sidebar then
		show_in_sidebar(id)
	end
	if at().name ~= "home" then
		go("home")
	end
end

-- Launched (not the scripts reloaded), it starts where it was left (see
-- `kept`), and once the chats have come, settles: a session left open
-- that's still there stays open; one archived or gone since, and a first
-- launch with nothing saved, give way to the session most recently active,
-- as Nia opens on it (shell/tabs.rs); none, a new chat. A session not
-- among the chats yet is given a moment (`GRACE_MS`) to arrive, as an
-- engine just started may list them late. Gone somewhere meanwhile (a
-- `nia://` link, a click), it stays there. (Kept in a named state, so a
-- reload, which keeps it, never moves the window; a fixture that wants its
-- start as it is sets it first.)
M.launched = ui.state("shell_launch_opened", false)
local GRACE_MS = 2000
-- (The saved session not among the chats as they came, and whether its
-- moment to arrive has passed.)
local awaiting = ui.state("shell_launch_awaiting", false)
local given_up = ui.state("shell_launch_given_up", false)
ui.effect(function()
	if awaiting:get() and not given_up:peek() then
		ui.after(GRACE_MS, function()
			given_up:set(true)
		end)
	end
end)
ui.effect(function()
	-- (The chats read first: an early return keeps following them.)
	local now = sessions.now:get()
	local late = given_up:get()
	if M.launched:peek() then
		return
	end
	if now.state ~= "ready" then
		return
	end
	local from = start:peek()
	-- Moved since it started: it stays.
	if at().path ~= (if from ~= "" then from else "/") then
		M.launched:set(true)
		return
	end
	local r = parse(from)
	if from ~= "" and r.name ~= "session" then
		-- (A new chat, a plugin's page: as it was left.)
		M.launched:set(true)
		return
	end
	if r.name == "session" then
		local id = r.params.id
		-- (A worker chat left open is not restored as the page's session:
		-- back to its Bot's main chat, with the worker's tab in the panel.)
		local ticket = worker_ticket(id)
		if ticket then
			local ok, open_worker = pcall(require, "@app/screens/bots/open_worker")
			if ok and open_worker and open_worker.open(ticket) then
				M.launched:set(true)
				return
			end
		end
		for _, c in now.chats do
			if c.id == id then
				M.launched:set(true)
				return
			end
		end
		local archived = false
		for _, c in now.archived or {} do
			if c.id == id then
				archived = true
			end
		end
		if not archived and not late then
			if not awaiting:peek() then
				awaiting:set(true)
			end
			return
		end
	end
	M.launched:set(true)
	local latest: sessions.Chat? = nil
	for _, c in now.chats do
		if latest == nil or c.updated > (latest :: sessions.Chat).updated then
			latest = c
		end
	end
	-- (In place of where it started: no step back to a new chat it never
	-- showed, or a session gone.)
	if latest then
		go("session", { id = latest.id }, true)
	elseif r.name == "session" then
		go("home", nil, true)
	end
end)
-- Where it is, saved as it moves (settings aside: it's over the chats),
-- once the launch has settled (until then it is where it was left, or
-- somewhere it will settle from).
ui.effect(function()
	local r = here()
	if not M.launched:get() or over(r) then
		return
	end
	-- (A worker chat shown on the left is temporary: never saved as where
	-- the window was left, so a relaunch never reopens it as a session.)
	if r.name == "session" and worker_ticket(r.params.id) then
		return
	end
	if last:peek() ~= r.path then
		last:set(r.path)
	end
end)

local settings_page = ui.persist("shell_settings_page", nil :: string?)
ui.effect(function()
	local r = here()
	local page: string = r.params.page
	if r.name ~= "settings" then
		return
	end
	if settings_page:peek() ~= page then
		settings_page:set(page)
	end
end)

-- A device asked of the next new chat (a device's "+" in the sidebar):
-- held until its composer takes it (`take_device`), so it lands whether
-- the composer is there already or arrives with the move home. (A named
-- state: a reload in between keeps it.)
M.device_pick = ui.state("shell_device_pick", nil :: { device: string }?)
M.project_pick = ui.state("shell_project_pick", nil :: { project: string? }?)
function M.take_project(): { project: string? }?
	local pick = M.project_pick:peek()
	if pick then
		M.project_pick:set(nil)
	end
	return pick
end
-- An arrival that leaves the keys where they are: a tab strip's arrows
-- choose a tab and keep the focus on it. `keep_keys()` just before the
-- move; the composer's arrival takes it (`take_keys_kept()`) and leaves
-- the keys alone. Unclaimed (a move that changed nothing), it lapses on
-- the next turn.
local keys_kept = false
function M.keep_keys()
	keys_kept = true
	ui.after(0, function()
		keys_kept = false
	end)
end
function M.take_keys_kept(): boolean
	local kept = keys_kept
	keys_kept = false
	return kept
end
function M.take_device(): string?
	local pick = M.device_pick:peek()
	if pick then
		M.device_pick:set(nil)
		return pick.device
	end
	return nil
end

-- Where a new chat in `project` on `device` can start, as the composer's
-- picker allows (a project is a folder on one device): a computer the
-- project isn't on, the same project there (its repository, its name or
-- its path), else none: the composer picks one there (as the panel home's
-- side chats' "+" does).
local function placed(project: string?, device: string): (string?, string)
	local now = sessions.now:peek()
	local p = project_of(project)
	if p == nil or p.device == device then
		return project, device
	end
	local named: sessions.Project? = nil
	for _, q in now.projects do
		if q.device == device then
			if p.repository and q.repository == p.repository then
				return q.id, device
			elseif p.github and q.github == p.github then
				return q.id, device
			elseif q.name == p.name or q.path == p.path then
				named = named or q
			end
		end
	end
	return if named then named.id else nil, device
end

-- registered by screens/shell/sidebar: it requires this module, so this one
-- can't require it back to read the project its filter narrows to
local narrowed_to: () -> string? = function(): string?
	return nil
end
function M.narrowed_project(get: () -> string?)
	narrowed_to = get
end

-- The chat last open, until a new chat is started (the one open on a
-- chat's route, held under settings too). A new chat asked for in no
-- project starts where it was, when the list isn't narrowed to one.
local last_chat = ui.state("shell_last_chat", nil :: string?)
ui.effect(function()
	local c = M.chat:get()
	if c.name == "session" and c.session and c.session ~= last_chat:peek() then
		last_chat:set(c.session)
	end
end)

function M.new_chat(project: string?, device: string?)
	if project == nil and device == nil then
		project = narrowed_to()
		if project == nil then
			-- (Its project, on its device; a chat in none, "No project" on its
			-- device. One gone, or no chat open before: the project chosen stays.)
			local c = chat_of(last_chat:peek())
			if c and c.device then
				project, device = c.project or "none", c.device
			end
		end
	end
	last_chat:set(nil)
	local on: string? = nil
	-- (None of the project's there: none chosen, so the composer picks.)
	local unchosen = false
	if device then
		local asked = project
		project, on = placed(project, device)
		unchosen = asked ~= nil and project == nil
	end
	ui.batch(function()
		if project then
			chosen:set(project)
		elseif unchosen then
			chosen:set(nil)
		end
		-- (Asked for: the new chat's composer takes it over the project
		-- last picked there. A fresh table each time, so the same one asked
		-- again is heard.)
		if project or unchosen then
			M.project_pick:set({ project = project })
		end
		if on then
			-- (A fresh table each time, so the same device asked again is
			-- heard.)
			M.device_pick:set({ device = on })
		end
		if at().name ~= "home" then
			go("home")
		end
	end)
end

function M.choose_project(id: string?)
	chosen:set(id)
end

-- The new chat this window's own (⌘⇧N, and the palette's "New chat"): in the
-- project it is in (the chat open's, or the one the new chat's composer
-- picked), in none where it is in none. Not where the list is narrowed to, as
-- a new chat asked for in no project starts.
function M.new_chat_here()
	local project = M.project:peek()
	M.new_chat(if project then project.id else "none", if project then project.device else nil)
end

local function reopened(): string
	local list: any = (require :: any)("@app/screens/shell/settings")
	local shown = settings_page:peek()
	return if shown and list.page(shown) then shown else "general"
end

-- To settings (a page's id; the one open, else the one shown last, else
-- General). Its pages take one step of the history between them (one
-- replaces another), so a step back from any of them is back to the chats.
function M.settings(page: string?)
	local r = at()
	local to = page or (if r.name == "settings" then r.params.page else nil) or reopened()
	if r.name == "settings" then
		if r.params.page ~= to then
			go("settings", { page = to }, true)
		end
		return
	end
	go("settings", { page = to })
end

-- A `nia://` link the system handed the app (a clicked banner, a chat's
-- link), read by the host (src/links.rs): `{ seq, chat?, settings? }`, `seq`
-- moving with each. Followed once each, never on a reload.
local link = ui.shared("app.link", { seq = 0 } :: { seq: number, chat: string?, settings: string? })
local followed = ui.state("shell_link_followed", 0)
ui.effect(function()
	local l = link:get()
	if l.seq == 0 or l.seq == followed:peek() then
		return
	end
	followed:set(l.seq)
	if l.chat then
		M.open_session(l.chat)
	elseif l.settings then
		M.settings(l.settings)
	end
end)

-- To a plugin's page ("pages.add", listed in the sidebar). One replaces
-- another, so a step back from any is back to the chats.
function M.plugin_page(plugin: string, page: string)
	local r = at()
	if r.name == "plugin" then
		if r.params.plugin ~= plugin or r.params.page ~= page then
			go("plugin", { plugin = plugin, page = page }, true)
		end
		return
	end
	go("plugin", { plugin = plugin, page = page })
end

-- Out of settings, back where the chats were: a step back (so forward
-- opens settings again), or, with none to take (it opened there), to the
-- chat route it holds.
function M.leave_settings()
	if at().name ~= "settings" then
		return
	end
	if router and router.can_back:peek() then
		router.back()
		return
	end
	local c = M.chat:peek()
	if c.name == "session" and c.session then
		go("session", { id = c.session })
	else
		go("home")
	end
end

-- To the Bots screens (a tab: "bots", "board" or "inbox"; the one open,
-- else the one shown last, else the list). One tab replaces another, so a
-- step back from any of them is back to the chats.
local bots_tab = ui.persist("shell_bots_tab", nil :: string?)
function M.bots(tab: string?)
	local r = at()
	local to = tab or (if r.name == "bots" then r.params.tab else nil) or bots_tab:peek() or "bots"
	bots_tab:set(to)
	if r.name == "bots" then
		if r.params.tab ~= to then
			go("bots", { tab = to }, true)
		end
		return
	end
	go("bots", { tab = to })
end

-- Out of the Bots screens, back where the chats were (a step back, so
-- forward opens them again; or, with none to take, to the held chat).
function M.leave_bots()
	if at().name ~= "bots" then
		return
	end
	if router and router.can_back:peek() then
		router.back()
		return
	end
	local c = M.chat:peek()
	if c.name == "session" and c.session then
		go("session", { id = c.session })
	else
		go("home")
	end
end

-- To the usage page, over the chats (in the page's place: the sidebar stays
-- beside it). One page, a step back from it is back to the chats.
function M.usage()
	if at().name == "usage" then
		return
	end
	go("usage")
end

-- To the scheduled tasks page, over the chats (the sidebar stays beside it):
-- one page, a step back from it is back to the chats.
function M.scheduled()
	if at().name == "scheduled" then
		return
	end
	go("scheduled")
end

-- Out of the scheduled tasks page, back where the chats were.
function M.leave_scheduled()
	if at().name ~= "scheduled" then
		return
	end
	if router and router.can_back:peek() then
		router.back()
		return
	end
	local c = M.chat:peek()
	if c.name == "session" and c.session then
		go("session", { id = c.session })
	else
		go("home")
	end
end

-- Out of the usage page, back where the chats were (a step back, so forward
-- opens it again; or, with none to take, to the held chat).
function M.leave_usage()
	if at().name ~= "usage" then
		return
	end
	if router and router.can_back:peek() then
		router.back()
		return
	end
	local c = M.chat:peek()
	if c.name == "session" and c.session then
		go("session", { id = c.session })
	else
		go("home")
	end
end

function M.back()
	if router then
		router.back()
	end
end

function M.forward()
	if router then
		router.forward()
	end
end

-- A mouse's side buttons (X1 back, X2 forward: `button` 4 and 5 of an
-- `on_aux_click`) as a browser takes them. Whether it was one. (A
-- trackpad's swipe never steps it; Alt+←/→ are zgx's own `router.back`
-- and `router.forward` commands.)
function M.aux_click(e: { button: any }): boolean
	if e.button == 4 then
		M.back()
		return true
	elseif e.button == 5 then
		M.forward()
		return true
	end
	return false
end

return M
