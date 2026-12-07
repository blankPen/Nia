-- What the composer's `/` and `$` offer: the agent's slash commands and
-- skills for where it works (a chat's folder, or a new chat's project, on
-- its device), as Nia's composer finds them (crates/ui/src/composer.rs):
-- read from the engine by the host (`chat.invocations`, src/completion.rs),
-- commands first in the agent's order, then its enabled skills, each with
-- what it does.
--
-- The list is kept per agent and workspace, not per chat: every chat in one
-- folder shares it. A fresh copy (45s) answers a popup without a read; an
-- older one shows at once while the engine refreshes it off the visible path.
-- The last copy also persists across app restarts, so the first `/` after a
-- launch paints from it instead of waiting for the agent's probe. A read that
-- never lands (a peer offline, an agent wedged) stops being a skeleton after
-- a few seconds; a late answer still replaces it.
--
-- A command or skill picked lands in the draft as its token (`/review`,
-- `$code-review`); what it stands for is remembered, and the send writes
-- each such token as its canonical reference (`[/review](nia-invoke:…)`),
-- which the engine gives each agent in its own form. A token typed by hand,
-- not picked, stays the words it is (Nia's: only references made by
-- completion are read).

local M = {}

export type Row = { kind: "command" | "skill", name: string, label: string, detail: string, link: string }
export type Catalog = {
	state: "loading" | "ready" | "failed" | "saved",
	rows: { Row },
	warning: string?,
	error: string?,
	root: string?,
	fetched_at: number?,
	request: number?,
}
export type Target = { chat: string?, space: string?, device: string?, path: string? }

-- The saved shape; a catalog from another schema is read again, not shown.
local SCHEMA = 1
-- How long a catalog answers without asking the engine again. The engine's
-- own copy has the same lifetime, so this only saves the round trip.
local TTL = 45
-- A read with nothing to show stops being a skeleton after this long.
local STALL = 4
-- Saved workspaces kept for the next launch (recent first).
local KEEP = 8

-- This run's list, by request key (`harness|device|place`).
local CATALOGS = ui.state("chat_invocations", {} :: { [string]: Catalog })
-- The workspace key each request read last (`harness|device|root:…`), so a
-- second chat in that folder shares it and a restart knows where to look.
local PLACES = ui.persist("chat_invocation_places", {} :: { [string]: string })
-- The catalogs themselves, by workspace key: a first paint after a restart.
local SAVED = ui.persist(
	"chat_invocations_saved",
	{ schema = SCHEMA, catalogs = {}, order = {} } :: any
)
-- The most recent workspace each agent, device and project listed (a new
-- chat's space: not a chat id, so a chat never seeds from another folder).
local LATEST = ui.persist("chat_invocation_latest", {} :: { [string]: string })
-- The tokens picked, and the reference each stands for.
local PICKS = ui.state("chat_invocation_picks", {} :: { [string]: string })

-- How a list is read: the host's action (a test puts its own here).
M.read = function(harness: string, target: Target): any
	return ui.call("chat.invocations", { harness = harness, target = target })
end

function M.key(harness: string?, target: Target?): string?
	if not harness or not target then
		return nil
	end
	local place = target.chat or target.space or target.path
	if not place then
		return nil
	end
	return `{harness}|{target.device or "here"}|{place}`
end

local function now(): number
	return os.time()
end

local function as_table(value: any, fallback: any): any
	return if type(value) == "table" then value else fallback
end

local function harness_device(harness: string, target: Target): string
	return `{harness}|{target.device or "here"}`
end

-- The two ends of a request key.
local function key_parts(key: string): (string?, string?)
	local harness, device = string.match(key, "^([^|]*)|([^|]*)")
	return harness, device
end

local function put(key: string, catalog: Catalog)
	local all = table.clone(CATALOGS:peek())
	all[key] = catalog
	CATALOGS:set(all)
end

local function is_fresh(catalog: Catalog?): boolean
	return catalog ~= nil
		and catalog.state ~= "loading"
		and catalog.state ~= "failed"
		and catalog.fetched_at ~= nil
		and now() - catalog.fetched_at < TTL
end

-- The saved copy this request reads from, and the workspace key it lives
-- under: its own last read, else the most recent read in the same project
-- (a new chat, whose place is the project's space).
local function saved_for(key: string, target: Target?): (string?, any?)
	local saved = SAVED:peek()
	if type(saved) ~= "table" or saved.schema ~= SCHEMA or type(saved.catalogs) ~= "table" then
		return nil, nil
	end
	local workspace = as_table(PLACES:peek(), {})[key]
	if not workspace and target and target.space then
		local harness, device = key_parts(key)
		if harness and device then
			workspace = as_table(LATEST:peek(), {})[`{harness}|{device}|space:{target.space}`]
		end
	end
	return workspace, if workspace then saved.catalogs[workspace] else nil
end

-- Keep a successful read for the next popup and the next launch. `space` is
-- the project it belongs to, when the request was a new chat's (the only
-- place a chat that never read may seed from).
local function save_catalog(workspace: string, harness_device: string, space: string?, rows: { Row }, warning: string?, stamp: number)
	local saved = SAVED:peek()
	local catalogs = if type(saved) == "table" and saved.schema == SCHEMA and type(saved.catalogs) == "table"
		then table.clone(saved.catalogs)
		else {}
	local order = if type(saved) == "table" and saved.schema == SCHEMA and type(saved.order) == "table"
		then table.clone(saved.order)
		else {}
	catalogs[workspace] = { rows = rows, warning = warning, fetched_at = stamp }
	local at = table.find(order, workspace)
	if at then
		table.remove(order, at)
	end
	table.insert(order, 1, workspace)
	while #order > KEEP do
		local gone = table.remove(order)
		if gone then
			catalogs[gone] = nil
		end
	end
	SAVED:set({ schema = SCHEMA, catalogs = catalogs, order = order })
	if space then
		local latest = table.clone(as_table(LATEST:peek(), {}))
		latest[`{harness_device}|space:{space}`] = workspace
		LATEST:set(latest)
	end
end

-- Reads the list for `harness` at `target` (again, if it has been), the
-- last one showing until it lands. A fresh kept list is answered as it is.
function M.load(harness: string, target: Target)
	local key = M.key(harness, target)
	if not key then
		return
	end
	local hd = harness_device(harness, target)
	local was = CATALOGS:peek()[key]
	-- A read already on its way (this open, or a prefetch as the composer
	-- took the keys): it answers both.
	if was and was.state == "loading" then
		return
	end
	if is_fresh(was) then
		return
	end
	local _, saved = saved_for(key, target)
	local rows = (if was then was.rows else nil) or (if saved then saved.rows else nil) or {}
	local request = (if was then was.request or 0 else 0) + 1
	put(key, {
		state = "loading",
		rows = rows,
		warning = if was then was.warning else nil,
		root = if was then was.root else nil,
		fetched_at = if was then was.fetched_at else nil,
		request = request,
	})
	local ok, promise = pcall(M.read, harness, target)
	if not ok or not promise then
		put(key, {
			state = "failed",
			rows = rows,
			error = ui.t("chat.invocations.couldnt_list"):get(),
			root = if was then was.root else nil,
			request = request,
		})
		return
	end
	-- A list that never comes says so; a late one still replaces this.
	ui.after(STALL, function()
		local current = CATALOGS:peek()[key]
		if current and current.request == request and current.state == "loading" then
			put(key, {
				state = "failed",
				rows = current.rows,
				root = current.root,
				fetched_at = current.fetched_at,
				request = request,
				error = ui.t("chat.invocations.couldnt_list"):get(),
			})
		end
	end)
	promise:after(function(got: any)
		local got_rows = if type(got) == "table" and type(got.rows) == "table" then got.rows else {}
		local warning = if type(got) == "table" then got.warning else nil
		local root = if type(got) == "table" and type(got.root) == "string" and got.root ~= ""
			then got.root
			else nil
		local stamp = now()
		-- A root makes the copy shared with every chat in that folder; an
		-- engine from before the merged call has none, so the chat's own key
		-- keeps it for the next launch.
		local workspace = if root then `{hd}|root:{root}` else `{hd}|place:{key}`
		local places = table.clone(as_table(PLACES:peek(), {}))
		places[key] = workspace
		PLACES:set(places)
		save_catalog(workspace, hd, target.space, got_rows, warning, stamp)
		put(key, {
			state = "ready",
			rows = got_rows,
			warning = warning,
			root = root,
			fetched_at = stamp,
			request = request,
		})
	end, function(err: any)
		local current = CATALOGS:peek()[key]
		put(key, {
			state = "failed",
			rows = if current then current.rows else rows,
			root = if current then current.root else nil,
			fetched_at = if current then current.fetched_at else nil,
			request = request,
			error = tostring(err),
		})
	end)
end

-- The list ready before the popup opens (the composer took the keys / a chat
-- opened). Same read as an open, and shared with it when it lands.
function M.prefetch(harness: string, target: Target)
	M.load(harness, target)
end

-- The list kept for `key` (followed), this run's or the last launch's.
-- `target` only names a new chat's project, for a place that never read.
function M.catalog(key: string?, target: Target?): Catalog?
	if not key then
		return nil
	end
	local current = CATALOGS:get()[key]
	if current then
		return current
	end
	local _, saved = saved_for(key, target)
	if saved then
		return {
			state = "saved",
			rows = if type(saved.rows) == "table" then saved.rows else {},
			warning = saved.warning,
			fetched_at = saved.fetched_at,
		}
	end
	return nil
end

-- A link to one of the agent's skills: its SKILL.md, wherever the agent
-- keeps it (`…/skills/<name>/SKILL.md`), whose name is in the list for
-- `harness` at `target`: that name; nil otherwise. A list not read yet is
-- read (once): the answer follows it as it lands.
function M.skill_of(link: string, harness: string?, target: Target?): string?
	local name = string.match(link, "/skills/([^/]+)/SKILL%.md$")
	if not name then
		return nil
	end
	local key = M.key(harness, target)
	if not key or not harness or not target then
		return nil
	end
	local catalog = M.catalog(key, target)
	if catalog == nil then
		-- (Not while what asked is being built: once it's done.)
		local h, t = harness, target
		ui.after(0, function()
			if M.catalog(key, t) == nil then
				M.load(h, t)
			end
		end)
		return nil
	end
	for _, r in catalog.rows do
		if r.kind == "skill" and r.name == name then
			return r.name
		end
	end
	return nil
end

-- The composer's rows for a trigger's list (`/` the commands, `$` the
-- skills): nil while the first read is on its way (the list shows its
-- loading rows).
function M.items(catalog: Catalog?, kind: "command" | "skill"): { any }?
	if not catalog or (catalog.state == "loading" and #catalog.rows == 0) then
		return nil
	end
	local out = {}
	for _, r in catalog.rows do
		if r.kind == kind then
			table.insert(out, {
				value = r.name,
				label = r.label,
				detail = if r.detail ~= "" then r.detail else nil,
				icon = if kind == "skill" then "magic-stick" else "command",
				link = r.link,
			})
		end
	end
	return out
end

-- A row picked (the composer's `on_mention`: the item, then the trigger it
-- was typed at): its token in the draft stands for its reference from now
-- on.
-- (`token`: what it is in the draft, when that isn't the trigger and its
-- value: a file's shortest name.)
function M.remember(item: any, trigger: string, token: string?)
	if type(item) ~= "table" or type(item.link) ~= "string" or type(item.value) ~= "string" then
		return
	end
	local picks = table.clone(PICKS:peek())
	picks[token or (trigger .. item.value)] = item.link
	PICKS:set(picks)
end

-- Where a token may stand: at the start, after a space or an opening
-- bracket (as a trigger starts one), and up to a character that can't be
-- part of a name.
local BEFORE = "[%s%(%[{>]"
local NAME = "[%w%./_:%-]"

-- `text` with each picked token written as its reference.
function M.encode(text: string): string
	local picks = PICKS:peek()
	-- Longest first, so `/review` doesn't take the start of `/review-all`
	-- (the boundary check would refuse it anyway).
	local tokens: { string } = {}
	for token in picks do
		table.insert(tokens, token)
	end
	table.sort(tokens, function(a: string, b: string): boolean
		return #a > #b
	end)
	for _, token in tokens do
		local link = picks[token]
		local out = {}
		local at = 1
		while true do
			local s, found = string.find(text, token, at, true)
			if not s or not found then
				break
			end
			local e: number = found
			local prev = if s > 1 then string.sub(text, s - 1, s - 1) else ""
			local next_char = string.sub(text, e + 1, e + 1)
			-- (Not a reference's own label: `[/review](…)`.)
			local labelled = prev == "[" and string.sub(text, e + 1, e + 2) == "]("
			if not labelled and (prev == "" or string.match(prev, BEFORE)) and (next_char == "" or not string.match(next_char, NAME)) then
				table.insert(out, string.sub(text, at, s - 1))
				table.insert(out, link)
			else
				table.insert(out, string.sub(text, at, e))
			end
			at = e + 1
		end
		table.insert(out, string.sub(text, at))
		text = table.concat(out)
	end
	return text
end

-- Forgets every list and pick (a test's fresh start).
function M.forget()
	CATALOGS:set({})
	PICKS:set({})
	PLACES:set({})
	SAVED:set({ schema = SCHEMA, catalogs = {}, order = {} })
	LATEST:set({})
end

return M
