-- Settings' host calls, answered here as the host would (no engine in a
-- test host): this computer's engine settings, its relay and banners. The shell's fixture requires it, so Settings' pages
-- build headless; the tests drive it (tests/settings_in_place.test.luau).
--
-- What was asked, in order, is `settings_stub_calls` (a state, "name" or
-- "name:detail" each). `ui.command`s change the data as the edge would on
-- its own, or make the next change fail:
--   settings_stub.sign_in          in a group, as Ada's Mac (else signed out)
--   settings_stub.restoring        the engine hasn't answered yet
--   settings_stub.signed_out       the engine says signed out
--   settings_stub.refuse_next      the next change is refused ("refused")

local host = require("@app/screens/settings/host")
local auth = require("@account/auth")

local M = {}

local calls = ui.state("settings_stub_calls", {} :: { string })
local voice = ui.state("settings_stub_voice", { cohere = "absent", supported = true } :: any)
local refuse = ui.state("settings_stub_refuse", false)
-- What the next refusal says ("refused" unless another is asked for:
-- the engine's own words, said as words the page knows).
local refuse_word = ui.state("settings_stub_refuse_word", "refused")
local about_next = ui.state("settings_stub_about_next", "ok")
-- The relay's address, as Settings keeps it, and what it answers: "relay",
-- "no_relay" or "offline" (a host named "offline.example" answers nothing,
-- "notrelay.example" something that isn't a relay).
local relay_url = "http://127.0.0.1:28641"
local relay_source = "default"
local relay_reach = "relay"
-- What the worktree cleanup answers: "full" (the two workspaces below),
-- "empty" (nothing to clean), "fails" (the scan can't read the disk), or
-- "delayed" (a hundred-worktree scan that lands after a wait).
local workspaces = ui.state("settings_stub_workspaces", "full")
-- Whether opening a folder in Finder fails (a path that is gone).
local reveal_fails = ui.state("settings_stub_reveal_fails", false)
-- What DeleteWorktrees does: "all" removes them, "kept" keeps them all with a
-- reason, "fails" fails them all. Removed paths leave later previews.
local delete_mode = ui.state("settings_stub_delete_mode", "all")
local deleted_paths = ui.state("settings_stub_deleted", {})

local function log(entry: string)
	calls:push(entry)
end

-- A promise already settled, as the host's settle: `:after` at once.
local function settled(value: any, word: string?): any
	local p = { done = true, value = if word then nil else value, error = if word then { message = word } else nil }
	function p.after(self: any, ok: ((any) -> ())?, bad: ((any) -> ())?)
		if word then
			if bad then
				bad({ message = word })
			end
		elseif ok then
			ok(value)
		end
	end
	return p
end

-- A change: refused if asked to be, else `value`.
local function change(value: any): any
	if refuse:peek() then
		refuse:set(false)
		return settled(nil, refuse_word:peek())
	end
	return settled(value)
end

local engine: { [string]: any } = {
	GetCommitCredit = { enabled = false },
	GetAsyncDelegation = { enabled = false, chosen = false },
	GetLogViewerUrl = { url = "http://127.0.0.1:18999/" },
	GetFeedbackSettings = {
		enabled = false,
		configured = true,
		target = "feedback-skill",
		repo = "blankPen/Nia",
		pending = 0,
		pendingReports = {},
		scanIntervalSecs = 1800,
		lastScanAt = nil,
		lastScanFound = 0,
	},
	GetWorktreeSettings = {
		settings = { useCustomDirectory = false },
		defaultDirectory = "~/.nia/worktrees",
		effectiveDirectory = "~/.nia/worktrees",
	},
	-- The worktree cleanup (Settings → Workspace cleanup): the rules, and
	-- when they next run.
	GetWorktreeCleanup = {
		settings = {
			enabled = false,
			merged = true,
			unchanged = true,
			inactive = false,
			inactiveDays = 30,
			intervalMinutes = 60,
			includeAgentWorktrees = false,
		},
		nextRunAt = nil,
		lastRunAt = nil,
		lastRun = nil,
	},
	GetTitleSettings = {},
	GetNativeSubagents = { switchable = { "claude-code" }, off = {} },
	GetCodeMode = { supported = { "codex", "muse" }, enabled = {} },
	GetNiaMcpOnly = { supported = { "claude-code", "codex", "pi" }, on = {} },
	GetBackgroundSettings = { keepRunningAfterQuit = true },
	-- This device's pairing (Settings → Devices): its name, and the group it
	-- is paired into.
	PairingStatus = {
		deviceId = "d_pair",
		paired = true,
		awaitingKey = false,
		groupId = "0123456789abcdef",
		name = "Ada's Mac",
	},
	-- The group's other devices.
	PairingPeers = { peers = {} },
	-- A match code this device minted: six digits, to read out or type in.
	PairingCode = {
		code = "472913",
		groupId = "0123456789abcdef",
		expiresAt = os.time() + 600,
	},
}
local banners = { desktop = true, background_only = true, agent_updates = true }
-- The browsers' cookie stores (Settings → Browser): Chrome and Safari
-- have cookies, the rest aren't found.
local cookies_scan = ui.state("settings_stub_cookies_scan", {
	supported = true,
	browsers = {
		{ id = "chrome", name = "Chrome", status = "ready", profiles = 2, cookies = 128 },
		{ id = "safari", name = "Safari", status = "ready", profiles = 1, cookies = 42 },
		{ id = "firefox", name = "Firefox", status = "not_found", profiles = 0, cookies = 0 },
		{ id = "edge", name = "Microsoft Edge", status = "not_found", profiles = 0, cookies = 0 },
		{ id = "arc", name = "Arc", status = "not_found", profiles = 0, cookies = 0 },
	},
} :: any)
local cookies_import = ui.state("settings_stub_cookies_import", "ok")

local answers: { [string]: (arg: any) -> any } = {
	["dictation.call"] = function(arg: any)
		local v = voice:peek()
		return settled(if arg.op == "status"
			then {
				supported = v.supported,
				models = {
					{ id = "parakeet-ultra-q8", name = "Parakeet Ultra", size = 740363168, memory = 1150000000, installed = true, present = true, marks = { "nvidia", "moondream" }, languages = table.create(25, "") },
					{ id = "cohere-transcribe-q5", name = "Cohere Transcribe", size = 1796963840, memory = 2800000000, installed = v.cohere == "installed", present = v.cohere ~= "absent", slow = true, marks = { "cohere" }, languages = table.create(14, "") },
				},
			}
			elseif arg.op == "inputs" then {}
			else nil)
	end,
	-- The relay's address (Settings → Devices): the stub keeps it in a
	-- variable, the way the app keeps it in the engine's data dir.
	["settings.relay.get"] = function()
		return settled({ url = relay_url, source = relay_source, reach = relay_reach })
	end,
	["settings.relay.set"] = function(arg: any)
		local url = tostring(arg.url or "")
		log(`settings.relay.set:{url}`)
		if string.sub(url, 1, 7) ~= "http://" and string.sub(url, 1, 8) ~= "https://" then
			return settled(nil, "invalid")
		end
		-- Only a relay is kept, as the host checks: nothing answering, or
		-- something else, is refused.
		if string.find(url, "offline%.example", 1) then
			return settled(nil, "unreachable")
		end
		if string.find(url, "notrelay%.example", 1) then
			return settled(nil, "not_relay")
		end
		relay_url = url
		relay_source = "file"
		relay_reach = "relay"
		return settled({ url = relay_url, source = relay_source })
	end,
	["settings.engine"] = function(arg: any)
		local m = arg.method
		-- The name this device goes by: the relay keeps it, so the group's
		-- other devices see it.
		if m == "PairingSetName" then
			local name = tostring(arg.params.name or "")
			log(`settings.engine:PairingSetName:{name}`)
			local r = change(nil)
			if r.error then
				return r
			end
			engine.PairingStatus = table.clone(engine.PairingStatus)
			engine.PairingStatus.name = name
			return settled({ name = name })
		end
		-- Another device's match code: the group it opens.
		if m == "PairingJoin" then
			local code = tostring(arg.params.code or "")
			log(`settings.engine:PairingJoin:{code}`)
			local r = change(nil)
			if r.error then
				return r
			end
			return settled({ groupId = "0123456789abcdef", expiresAt = os.time() + 600, needsKey = false })
		end
		-- A device taken out of the group.
		if m == "PairingRevoke" then
			local id = tostring(arg.params.deviceId or "")
			log(`settings.engine:PairingRevoke:{id}`)
			local r = change(nil)
			if r.error then
				return r
			end
			return settled({ revoked = id, groupIds = { "0123456789abcdef" }, delivered = 0 })
		end
		-- The worktree cleanup: the rules, what they would take, and the
		-- taking. (The preview never removes anything.)
		if m == "SetWorktreeCleanup" then
			local r = change(nil)
			if r.error then
				return r
			end
			local cur = engine.GetWorktreeCleanup
			engine.GetWorktreeCleanup = {
				settings = arg.params.settings,
				nextRunAt = if arg.params.settings.enabled then os.time() + 600 else nil,
				lastRunAt = cur.lastRunAt,
				lastRun = cur.lastRun,
			}
			return settled(engine.GetWorktreeCleanup)
		end
		if m == "PreviewWorktreeCleanup" then
			if workspaces:peek() == "fails" then
				return settled(nil, "the worktrees directory could not be read")
			end
			if workspaces:peek() == "delayed" then
				-- A real device's scan: every worktree read (97 of them,
				-- in the shape the engine sends), answered after a wait.
				local preview = {
					scanned = 100,
					candidates = require("./tests/fixtures/worktree_cleanup_candidates"),
				}
				local p = { done = false }
				function p.after(self: any, ok: ((any) -> ())?, _bad: ((any) -> ())?)
					ui.after(500, function()
						self.done = true
						if ok then
							ok(preview)
						end
					end)
				end
				return p
			end
			if workspaces:peek() == "empty" then
				return settled({ scanned = 0, candidates = {} })
			end
			local gone = deleted_paths:peek()
			local candidates = {
					{
						path = "/Users/ada/.nia/worktrees/nia/feature-login",
						repoPath = "/Users/ada/code/nia",
						repoName = "nia",
						branch = "nia/feature-login",
						name = "feature-login",
						defaultBranch = "origin/main",
						rules = { "merged" },
						dirty = false,
						dirtyFiles = 0,
						sizeBytes = 10485760,
						lastActivityAt = os.time() - 86400,
						busy = false,
						agentCreated = false,
						chatCount = 2,
					},
					{
						path = "/Users/ada/.nia/worktrees/nia/feature-notes",
						repoPath = "/Users/ada/code/nia",
						repoName = "nia",
						branch = "nia/feature-notes",
						name = "feature-notes",
						defaultBranch = "origin/main",
						rules = {},
						dirty = true,
						dirtyFiles = 2,
						blocked = "the worktree has uncommitted changes",
						sizeBytes = 2097152,
						lastActivityAt = os.time() - 7200,
						busy = false,
						agentCreated = false,
						chatCount = 0,
					},
					{
						path = "/Users/ada/.nia/worktrees/nia/feature-search",
						repoPath = "/Users/ada/code/nia",
						repoName = "nia",
						branch = "nia/feature-search",
						name = "feature-search",
						defaultBranch = "origin/main",
						rules = {},
						dirty = true,
						dirtyFiles = 2,
						sizeBytes = 5242880,
						lastActivityAt = os.time() - 3600,
						busy = true,
						agentCreated = true,
						chatCount = 1,
					},
				}
			local left = {}
			for _, c in candidates do
				if not gone[c.path] then
					table.insert(left, c)
				end
			end
			return settled({ scanned = #left, candidates = left })
		end
		if m == "RunWorktreeCleanup" then
			log(`settings.engine:{m}:{arg.params.rule or "all"}`)
			return settled({
				deleted = { { path = "/Users/ada/.nia/worktrees/nia/feature-login", branch = "nia/feature-login", rules = { "merged" }, deleted = true } },
				kept = {},
				failed = {},
			})
		end
		if m == "DeleteWorktrees" then
			log(`settings.engine:{m}:{table.concat(arg.params.paths, ",")}:{arg.params.force and "force" or "gentle"}`)
			local mode = delete_mode:peek()
			if mode == "kept" then
				local kept = {}
				for _, path in ipairs(arg.params.paths) do
					table.insert(kept, { path = path, branch = "", rules = {}, error = "the worktree has uncommitted changes" })
				end
				return settled({ deleted = {}, kept = kept, failed = {} })
			elseif mode == "fails" then
				local failed = {}
				for _, path in ipairs(arg.params.paths) do
					table.insert(failed, { path = path, branch = "", rules = {}, error = "permission denied" })
				end
				return settled({ deleted = {}, kept = {}, failed = failed })
			end
			local deleted = {}
			local gone = table.clone(deleted_paths:peek())
			for _, path in ipairs(arg.params.paths) do
				table.insert(deleted, { path = path, branch = "", rules = {}, deleted = true })
				gone[path] = true
			end
			deleted_paths:set(gone)
			return settled({ deleted = deleted, kept = {}, failed = {} })
		end
		if string.sub(m, 1, 3) == "Set" then
			local r = change(nil)
			if r.error then
				return r
			end
			local get = "Get" .. string.sub(m, 4)
			-- (An agent's settings, with the device they're for: "" for this one.)
			if m == "SetNiaMcpOnly" or m == "SetCodeMode" or m == "SetNativeSubagents" then
				log(`settings.engine:{m}:{arg.params.harness}:{arg.params.targetDeviceId or ""}`)
			end
			if m == "SetAsyncDelegation" then
				engine[get] = { enabled = arg.params.enabled, chosen = true }
			elseif m == "SetCommitCredit" then
				engine[get] = { enabled = arg.params.enabled }
			elseif m == "SetWorktreeSettings" then
				log(`settings.engine:{m}:{arg.params.customDirectory or ""}`)
				local w = table.clone(engine[get])
				w.settings = arg.params
				engine[get] = w
			elseif m == "SetTitleSettings" or m == "SetBackgroundSettings" then
				engine[get] = arg.params
			elseif m == "SetFeedbackSettings" then
				local cur = table.clone(engine[get])
				cur.enabled = arg.params.enabled == true
				engine[get] = cur
			elseif m == "SetNiaMcpOnly" then
				local cur = engine[get]
				local on = table.clone(cur.on)
				local idx = table.find(on, arg.params.harness)
				if arg.params.enabled and not idx then
					table.insert(on, arg.params.harness)
				elseif not arg.params.enabled and idx then
					table.remove(on, idx)
				end
				engine[get] = { supported = cur.supported, on = on }
			elseif m == "SetCodeMode" then
				local cur = engine[get]
				local enabled = table.clone(cur.enabled)
				local idx = table.find(enabled, arg.params.harness)
				if arg.params.enabled and not idx then
					table.insert(enabled, arg.params.harness)
				elseif not arg.params.enabled and idx then
					table.remove(enabled, idx)
				end
				engine[get] = { supported = cur.supported, enabled = enabled }
			end
			return settled(engine[get])
		end
		return settled(engine[m])
	end,
	["files.reveal_path"] = function()
		if reveal_fails:peek() then
			return settled(nil, "That file isn't there any more")
		end
		return settled(nil)
	end,
	["notifications.get"] = function()
		if refuse:peek() then
			refuse:set(false)
			return settled(nil, "failed")
		end
		return settled(table.clone(banners))
	end,
	["notifications.set"] = function(arg: any)
		local r = change(nil)
		if not r.error then
			for k, v in arg do
				banners[k] = v
			end
		end
		return r
	end,
	["agents.update"] = function()
		return settled(nil)
	end,
	["agents.set_update_policy"] = function()
		return settled(nil)
	end,
	-- The release feed and the engine's updater (src/about.rs): what the
	-- next check and update answer is `settings_stub_about_next`
	-- ("ok", "pending", or an outcome word).
	["about.check"] = function()
		local next = about_next:peek()
		if next == "pending" then
			-- (Still on its way: never settles.)
			return { done = false, after = function() end }
		elseif next ~= "ok" then
			return settled(nil, next)
		end
		return settled({ latest = "0.2.140", available = true })
	end,
	["about.apply"] = function()
		local next = about_next:peek()
		if next == "pending" then
			-- (Still on its way: never settles.)
			return { done = false, after = function() end }
		elseif next ~= "ok" then
			return settled(nil, next)
		end
		return settled({ version = "0.2.140" })
	end,
	-- This computer's fonts (src/fonts.rs), a few of each kind.
	["fonts.list"] = function()
		return settled({
			{ family = "Fira Code", mono = true },
			{ family = "Inter", mono = false },
			{ family = "JetBrains Mono", mono = true },
			{ family = "Noto Serif", mono = false },
		})
	end,
	-- A background image kept: the picked file itself (the app's own PNG,
	-- so a headless host can draw it), 512 square.
	["wallpaper.keep"] = function(arg: any)
		local name = string.match(arg.path, "[^/]+$") or arg.path
		return settled({ path = arg.path, name = name, w = 512, h = 512 })
	end,
	-- This Mac's browsers and their cookie stores (Settings → Browser):
	-- what the scan finds is `settings_stub_cookies_scan`, and what the
	-- next import answers is `settings_stub_cookies_import` ("ok",
	-- "partial", or an error word: "permission", "keychain", "not_found").
	["browser.cookies.scan"] = function()
		return settled(table.clone(cookies_scan:peek()))
	end,
	["browser.cookies.import"] = function(arg: any)
		log(`browser.cookies.import:{tostring(arg.browser or "")}:{tostring(arg.profile or "")}`)
		local mode = cookies_import:peek()
		if mode == "partial" then
			return settled({ imported = 30, profiles = 1, expired = 2, failed = 3 })
		elseif mode ~= "ok" then
			return settled(nil, mode)
		end
		return settled({ imported = 128, profiles = 2, expired = 1, failed = 0 })
	end,
}

local function detail(arg: any): string
	if type(arg) == "string" then
		return arg
	elseif type(arg) == "table" then
		return arg.id or arg.method or arg.name or arg.path or ""
	end
	return ""
end

local stub = host :: any
stub.call = function(name: string, arg: any?): any
	log(if detail(arg) ~= "" then `{name}:{detail(arg)}` else name)
	local answer = answers[name]
	return if answer then answer(arg) else settled(nil)
end
stub.invoke = function(name: string, arg: any?)
	log(if detail(arg) ~= "" then `{name}:{detail(arg)}` else name)
end
-- A picture picked (the wallpaper's): the app's own PNG, so a headless host
-- can draw it.
stub.open_files = function(_opts: any): any
	log("open_files")
	return settled({ { path = "assets/favicons/nia.png", name = "nia.png", size = 1, type = "image/png" } })
end
-- This computer's agents and another device's (account/agents): one each, so
-- a switch of device shows whose.
local agents = require("@account/agents")
local function agents_of(target: string?): any
	local name = if target then "Codex" else "Claude Code"
	local id = if target then "codex" else "claude-code"
	return {
		state = "ready",
		target = target,
		list = {
			{
				id = id,
				name = name,
				mark = if target then "openai" else "claude",
				installed = true,
				can_install = true,
				enabled = true,
				version = "1.0.0",
				installing = false,
				login = "idle",
				accounts = {},
			},
		},
	}
end
local agent_stub = agents :: any
agent_stub.load = function()
	log("agents.load")
	agents.now:set(agents_of(agents.now:peek().target))
end
agent_stub.target = function(device: string?)
	log(`agents.target:{device or ""}`)
	agents.now:set(agents_of(device))
end
-- A sign-in here is Claude's that asks for a code pasted back (no loopback
-- port free); the code finishes it with an account, or Cancel gives it up.
local function set_login(id: string, login: string, account: any?)
	local now = table.clone(agents.now:peek())
	local list = {}
	for _, a in now.list do
		local one = table.clone(a)
		if one.id == id then
			one.login = login
			if account then
				one.accounts = { account }
			end
		end
		table.insert(list, one)
	end
	now.list = list
	agents.now:set(now)
end
-- A key added to this Mac's agent: kept.
agent_stub.add_key = function(id: string, provider: string, _key: string, _name: string?): any
	log(`agents.add_key:{id}:{provider}`)
	local p = {}
	function p.after(_self: any, ok: ((any) -> ())?, _bad: ((any) -> ())?)
		if ok then
			ok(nil)
		end
	end
	return p
end
agent_stub.sign_in_to = function(id: string, provider: string)
	log(`agents.sign_in_to:{id}:{provider}`)
end
agent_stub.sign_in = function(id: string)
	log(`agents.sign_in:{id}`)
	set_login(id, "code")
end
agent_stub.cancel = function(id: string)
	log(`agents.cancel:{id}`)
	set_login(id, "idle")
end
agent_stub.complete = function(id: string, code: string)
	log(`agents.complete:{id}:{code}`)
	set_login(id, "idle", { id = "acc_1", email = "ada@example.net", plan = "Max", session = 0.2, week = 0.4, active = true })
end

-- Renaming a device (account/sessions), as the engine would answer.
local sessions_stub = require("@account/sessions") :: any
sessions_stub.rename_device = function(id: string, name: string): any
	log(`sessions.rename_device:{id}:{name}`)
	return change(nil)
end

local auths = auth :: any
auths.sign_out = function(done: (() -> ())?)
	log("account.sign_out")
	auth.account:set({ state = "signed_out", env = "staging" } :: any)
	if done then
		done()
	end
end

-- The launch before the engine has answered, and the engine saying signed out.
ui.command {
	id = "settings_stub.restoring",
	title = "The engine hasn't answered yet",
	run = function()
		auth.account:set({ state = "restoring", env = "staging" } :: any)
	end,
}
ui.command {
	id = "settings_stub.signed_out",
	title = "The engine says signed out",
	run = function()
		auth.account:set({ state = "signed_out", env = "staging" } :: any)
	end,
}

ui.command {
	id = "settings_stub.sign_in",
	title = "Signed in",
	run = function()
		auth.account:set({
			state = "signed_in",
			env = "staging",
			user = { id = "user_ada", name = "Ada" },
		} :: any)
	end,
}
-- What the main window's theme overrides now (ds.look): its accent, a
-- syntax colour and its fonts, for a test to read.
local window_theme = ui.state("settings_stub_window_theme", {} :: { [string]: any })
ui.command {
	id = "settings_stub.read_theme",
	title = "Read the window's theme",
	run = function()
		local t = require("@ds/look").window_theme() or {}
		window_theme:set({
			accent = t.accent,
			keyword = t["nia.syntax.keyword"],
			body = t["font.size.md"],
			window = t["nia.window"],
			sans = t["font.sans"],
			mono = t["font.mono"],
			secondary = t["text.secondary"],
			tertiary = t["text.tertiary"],
			-- (The page's and sidebar's fill and edge, when the window's
			-- theme says its own.)
			page_bg = t["nia.inset.bg"],
			page_edge = t["nia.inset.edge"],
			-- Resolved colours, including the active palette's foreground.
			inset_edge = ui.theme.get("nia.inset.edge"),
			focused_edge = ui.theme.get("nia.inset.focus_edge"),
			subtle_border = ui.theme.get("border.subtle"),
			primary_ink = ui.theme.get("text.primary"),
			-- "Accent colour throughout": a status dot, a find's highlight,
			-- an @file token, a list marker, and a link's ink (nil: the
			-- text's own).
			working_dot = t["nia.status.dot.working"],
			working = t["nia.status.working"],
			find = t["nia.editor.match"],
			file_token = t["nia.composer.token.file"],
			marker = t["nia.prose.marker"],
			link = require("@ds/look").accented_ink(nil)(),
			-- What the accent's own token is, and what the theme's says.
			accented_ink = ui.theme.get("nia.accented.ink"),
			accent_ink = ui.theme.get("accent"),
		})
	end,
}
ui.command {
	id = "settings_stub.workspaces_empty",
	title = "No workspaces to clean",
	run = function()
		workspaces:set("empty")
	end,
}
ui.command {
	id = "settings_stub.workspaces_fail",
	title = "The scan fails",
	run = function()
		workspaces:set("fails")
	end,
}
ui.command {
	id = "settings_stub.workspaces_delayed",
	title = "The scan answers late, with every workspace",
	run = function()
		workspaces:set("delayed")
	end,
}
ui.command {
	id = "settings_stub.delete_kept",
	title = "Deleting keeps every workspace, for a reason",
	run = function()
		delete_mode:set("kept")
	end,
}
ui.command {
	id = "settings_stub.delete_fails",
	title = "Deleting fails for every workspace",
	run = function()
		delete_mode:set("fails")
	end,
}
ui.command {
	id = "settings_stub.delete_ok",
	title = "Deleting removes every workspace",
	run = function()
		delete_mode:set("all")
		deleted_paths:set({})
	end,
}
ui.command {
	id = "settings_stub.reveal_fails",
	title = "Opening a workspace in Finder fails",
	run = function()
		reveal_fails:set(true)
	end,
}
ui.command {
	id = "settings_stub.reveal_ok",
	title = "Opening a workspace in Finder works",
	run = function()
		reveal_fails:set(false)
	end,
}
ui.command {
	id = "settings_stub.refuse_next",
	title = "Refuse the next change",
	run = function()
		refuse:set(true)
	end,
}
-- Browser cookies: no browser has cookies, permission is missing, or the
-- platform isn't supported.
ui.command {
	id = "settings_stub.cookies_none",
	title = "No browser cookies found",
	run = function()
		cookies_scan:set({
			supported = true,
			browsers = {
				{ id = "chrome", name = "Chrome", status = "not_found", profiles = 0, cookies = 0 },
				{ id = "safari", name = "Safari", status = "not_found", profiles = 0, cookies = 0 },
				{ id = "firefox", name = "Firefox", status = "not_found", profiles = 0, cookies = 0 },
				{ id = "edge", name = "Microsoft Edge", status = "not_found", profiles = 0, cookies = 0 },
				{ id = "arc", name = "Arc", status = "not_found", profiles = 0, cookies = 0 },
			},
		})
	end,
}
ui.command {
	id = "settings_stub.cookies_permission",
	title = "Browser cookies need Full Disk Access",
	run = function()
		cookies_scan:set({
			supported = true,
			browsers = {
				{ id = "chrome", name = "Chrome", status = "permission", profiles = 0, cookies = 0 },
				{ id = "safari", name = "Safari", status = "permission", profiles = 0, cookies = 0 },
				{ id = "firefox", name = "Firefox", status = "not_found", profiles = 0, cookies = 0 },
				{ id = "edge", name = "Microsoft Edge", status = "not_found", profiles = 0, cookies = 0 },
				{ id = "arc", name = "Arc", status = "not_found", profiles = 0, cookies = 0 },
			},
		})
	end,
}
ui.command {
	id = "settings_stub.cookies_unsupported",
	title = "Browser cookies aren't supported here",
	run = function()
		local browsers = {}
		for _, b in { { "chrome", "Chrome" }, { "safari", "Safari" }, { "firefox", "Firefox" }, { "edge", "Microsoft Edge" }, { "arc", "Arc" } } do
			table.insert(browsers, { id = b[1], name = b[2], status = "unsupported", profiles = 0, cookies = 0 })
		end
		cookies_scan:set({ supported = false, browsers = browsers })
	end,
}
ui.command {
	id = "settings_stub.cookies_import_ok",
	title = "Importing browser cookies works",
	run = function()
		cookies_import:set("ok")
	end,
}
ui.command {
	id = "settings_stub.cookies_import_partial",
	title = "Importing browser cookies skips expired and undecrypted ones",
	run = function()
		cookies_import:set("partial")
	end,
}
ui.command {
	id = "settings_stub.cookies_import_permission",
	title = "Importing browser cookies is refused for permission",
	run = function()
		cookies_import:set("permission")
	end,
}
ui.command {
	id = "settings_stub.cookies_import_keychain",
	title = "Importing browser cookies can't unlock the Keychain key",
	run = function()
		cookies_import:set("keychain")
	end,
}
ui.command {
	id = "settings_stub.cookies_import_not_found",
	title = "Importing browser cookies finds none",
	run = function()
		cookies_import:set("not_found")
	end,
}

-- The ACP registry's agents (Settings → Providers → Add an agent).
require("./registry_stub")

return M
