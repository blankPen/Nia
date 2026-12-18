-- The app's shortcuts, one table of rules: what a command's key is, and
-- when it applies. The rules are Nia's defaults; what the person changes
-- (Settings → Shortcuts) sits on top of them.
--
--   keymap.RULES       { { id, title, key, group, menu, reserved?, rule?,
--                         elsewhere?, when? }, … }
--                       in the order they're shown (and made)
--   keymap.get(id)     one rule, by its command's id
--   keymap.combo(id)   the combination the command holds now ("" for none)
--   keymap.key(id)     the same, for `ui.command`'s key (a function, so a
--                       change takes effect at once, menus and all)
--   keymap.bind / set_when / reset / reset_all / owner
--   keymap.when_kept   the condition kept for a rule, as a choice says it
--   keymap.context     the context the rules' `when` is read against
--   keymap.parse / to_file / save / file_path
--                       the person's own rules as a file (keybindings.json,
--                       src/keybindings.rs): read as the scripts load, and
--                       written as Settings changes one
--
-- `when` is a condition on that context, as t3code's: names, `!`, `&&`,
-- `||` and parentheses (`CodeEditor`, `terminalOpen && !terminalFocus`),
-- and `name == "value"` / `name != "value"` for a value. A rule with no
-- `when` always applies. The rules in order, and the last that applies to
-- a key owns it: one key, one command.
--
-- Nia's defaults as zgx's actions have them (crates/ui settings.rs
-- `default_combo_on`).

export type Rule = {
	id: string,
	title: string,
	key: string,
	group: string,
	menu: string,
	reserved: boolean?,
	-- A line after it in its menu.
	rule: boolean?,
	-- Made by its own screen, not the shell (its title and key kept the
	-- same there).
	elsewhere: boolean?,
	-- The context it applies in ("" for always).
	when: string?,
}

local M = {}

M.RULES = {
	{ id = "shell.new_chat", title = "New chat", key = "cmd+shift+n", group = "Sessions", menu = "File", reserved = true },
	-- (The project picked first, its machine named: ⌘N. ⌘⇧N takes the one this
	-- window is in, or none.)
	{ id = "shell.new_chat_in", title = "New chat in…", key = "cmd+n", group = "Sessions", menu = "File", reserved = true },
	-- (No key of its own now: Settings → Shortcuts can give it one.)
	{ id = "shell.new_project", title = "New project", key = "", group = "Sessions", menu = "File", reserved = true },
	{ id = "shell.archive", title = "Archive session", key = "cmd+shift+a", group = "Sessions", menu = "File", reserved = true },
	{ id = "shell.pin", title = "Pin or unpin this session", key = "cmd+alt+p", group = "Sessions", menu = "File", reserved = true },
	{ id = "shell.model_picker", title = "Choose model", key = "cmd+/", group = "Sessions", menu = "View", reserved = true },
	{ id = "shell.toggle_sidebar", title = "Toggle sidebar", key = "cmd+b", group = "Panels", menu = "View", reserved = true },
	{ id = "shell.toggle_files", title = "Toggle panel", key = "cmd+l", group = "Panels", menu = "View", reserved = true },
	{ id = "shell.toggle_files_tab", title = "Toggle files", key = "cmd+e", group = "Panels", menu = "View", reserved = true },
	{ id = "shell.toggle_terminal", title = "Toggle terminal", key = "cmd+j", group = "Panels", menu = "View", reserved = true },
	-- (The browser tab's own commands, screens/panel/browser: listed here so
	-- Settings shows them and no other takes their key; they act while a
	-- browser tab shows.)
	{ id = "panel.annotate", title = "Annotate Element", key = "cmd+shift+i", group = "Panels", menu = "View", elsewhere = true },
	{ id = "panel.new_browser_tab", title = "New Browser Tab", key = "cmd+t", group = "Panels", menu = "File", elsewhere = true },
	-- (⌘T with the panel's keyboard is the panel's: it goes to the panel's
	-- empty page, where a letter (B, F, T, S, K, C, H) opens that kind of
	-- tab — whatever tab was in front. So ⌘T then C then B opens a browser
	-- from anywhere in the panel. The browser's own new tab keeps ⌘T
	-- elsewhere.)
	{ id = "panel.new_tab", title = "New Tab", key = "cmd+t", group = "Panels", menu = "File", when = "panelFocus" },
	-- (⌘L where the page has the keyboard, as a browser's is; elsewhere ⌘L
	-- toggles the panel.)
	{ id = "panel.focus_address", title = "Open Location", key = "cmd+l", group = "Panels", menu = "View", elsewhere = true, when = "browserFocus" },
	{ id = "panel.reload_page", title = "Reload Page", key = "cmd+shift+r", group = "Panels", menu = "View", elsewhere = true },
	-- (The page's zoom, made by the browser tab too: its key was a literal
	-- there, so no other could take it and Settings never showed it.)
	{ id = "panel.zoom_in", title = "Zoom In", key = "cmd+=", group = "Panels", menu = "View", elsewhere = true },
	{ id = "panel.zoom_out", title = "Zoom Out", key = "cmd+-", group = "Panels", menu = "View", elsewhere = true },
	{ id = "panel.zoom_reset", title = "Actual Size", key = "cmd+0", group = "Panels", menu = "View", elsewhere = true },
	{ id = "shell.next_session", title = "Next session", key = "ctrl+tab", group = "Go", menu = "Go", reserved = true },
	{ id = "shell.previous_session", title = "Previous session", key = "ctrl+shift+tab", group = "Go", menu = "Go", reserved = true },
} :: { Rule }
-- ⌘1–9: the sidebar's first nine sessions.
for i = 1, 9 do
	table.insert(M.RULES, { id = `shell.session_{i}`, title = `Session {i}`, key = `cmd+{i}`, group = "Go", menu = "Go", reserved = true })
end
for _, k in
	{
		{ id = "shell.palette", title = "Search", key = "cmd+k", group = "App", menu = "File", reserved = true },
		-- (One card, four scopes: ⌘K's everything, ⌘P's files, ⌘⇧F's
		-- file contents, ⌘⇧P's settings. Pressed with it open, they move
		-- it and its search stays.)
		{ id = "shell.search_files", title = "Search Files", key = "cmd+p", group = "App", menu = "File", reserved = true },
		{ id = "shell.search_content", title = "Search File Contents", key = "cmd+shift+f", group = "App", menu = "File", reserved = true },
		{ id = "shell.search_settings", title = "Search Settings", key = "cmd+shift+p", group = "App", menu = "File", reserved = true },
		-- (The application menu's, over Services, as Nia's was: macOS's
		-- first menu. `Application` is zgx-desktop's APPLICATION_MENU.)
		{ id = "shell.check_updates", title = "Check for Updates…", key = "", group = "App", menu = "Application", rule = true },
		{ id = "shell.settings", title = "Settings", key = "cmd+,", group = "App", menu = "Application", reserved = true },
		-- (`reserved`: a terminal takes ⌘F itself — its own start_search —
		-- unless the app keeps it; what has focus in zgx still has it first,
		-- the code editor's own Find, a field.)
		{ id = "shell.find", title = "Find", key = "cmd+f", group = "App", menu = "Edit", reserved = true, when = "!browserFocus" },
		-- (Held: screens/chat/dictation makes its command.)
		{ id = "shell.dictate", title = "Hold to dictate", key = "cmd+d", group = "App", menu = "Edit", elsewhere = true },
		{ id = "shell.close", title = "Close", key = "cmd+w", group = "App", menu = "File", reserved = true },
		-- (⌃⌘F, macOS's own way in and out of full screen. Only there: on the
		-- platforms where `cmd` is Control the same string reads as ⌘F's.)
		{ id = "shell.full_screen", title = "Toggle Full Screen", key = "ctrl+cmd+f", group = "App", menu = "View", reserved = true, when = "isMac" },
		-- (No key of their own: Settings → Shortcuts can give them one.)
		{ id = "shell.reload", title = "Reload Nia", key = "", group = "App", menu = "View" },
		{ id = "shell.reload_interface", title = "Reload interface", key = "", group = "App", menu = "View" },
	} :: { Rule }
do
	table.insert(M.RULES, k)
end

local by_id: { [string]: Rule } = {}
for _, k in M.RULES do
	by_id[k.id] = k
end

--- A rule, by its command's id.
function M.get(id: string): Rule?
	return by_id[id]
end

-- ---------------------------------------------------------------------------
-- The context the rules' `when` is read against
-- ---------------------------------------------------------------------------

-- What is true now: a name, and its value (true, or a string for
-- `name == "value"`). Nothing is known outside an interface (a test
-- reading the table alone).
M.context = (if ui ~= nil then ui.state("nia_key_context", {}) else nil) :: State<{ [string]: any }>

--- Say the context holds `name` (`value` true, or a string). (Saying what it
--- already says changes nothing: the keys in force stay as they are.)
function M.set(name: string, value: boolean | string)
	if not M.context then
		return
	end
	local c = M.context:peek()
	if c[name] == value then
		return
	end
	c = table.clone(c)
	c[name] = value
	M.context:set(c)
end

--- The context holds `name` no more.
function M.clear(name: string)
	if not M.context then
		return
	end
	local c = M.context:peek()
	if c[name] == nil then
		return
	end
	c = table.clone(c)
	c[name] = nil
	M.context:set(c)
end

--- Whether the context holds `name` now, tracked.
function M.on_now(name: string): boolean
	return if M.context then M.context:get()[name] == true else false
end

--- Keep the context's `name` as `signal` is: true while it is true.
function M.flag(name: string, signal: any)
	if not M.context then
		return
	end
	ui.effect(function()
		if signal:get() == true then
			M.set(name, true)
		else
			M.clear(name)
		end
	end)
end

-- Who holds a context now, by its own token: the last one to take it
-- keeps it, and one giving it up takes it only if it is still its own
-- (a blur that comes after another thing's focus doesn't clear it).
local holders: { [string]: any } = {}

--- Say the context holds `name` while `token` has it (`token` says which
--- thing: the last one to take it keeps it).
function M.hold(name: string, token: any, held: boolean)
	if held then
		holders[name] = token
	elseif holders[name] == token then
		holders[name] = nil
	end
	if not M.context then
		return
	end
	if held then
		M.set(name, true)
	elseif holders[name] == nil then
		M.clear(name)
	end
end

--- Who holds the context `name` now (nil for none).
function M.held_by(name: string): any
	return holders[name]
end

-- (A field you can type in has the keyboard: the design system says so,
-- ds/focus. The app's rules read it as `editableFocus`; the shell's
-- script wires it, where the script's own life keeps it.)

--- Which platform this is, into the context: `isMac`, `isWindows`,
--- `isLinux` (one true).
function M.platform()
	local locale = require("@ds/locale")
	local name = locale.platform()
	if name == "macos" then
		M.set("isMac", true)
	elseif name == "windows" then
		M.set("isWindows", true)
	elseif name == "linux" then
		M.set("isLinux", true)
	end
end

-- Every name a rule's `when` may hold, in the order Settings offers them.
-- (`about` is the English; the settings page shows the contexts by their
-- own names, in English, as t3code does: a condition is written with the
-- name itself, so the choices keep to it.)
M.CONTEXTS = {
	{ name = "panelOpen", short = "Panel open", about = "The panel is open" },
	{ name = "panelFocus", short = "Panel focused", about = "The panel has the keyboard" },
	{ name = "fileTreeOpen", short = "Files open", about = "The panel shows the files" },
	{ name = "fileTreeFocus", short = "Files focused", about = "The files have the keyboard" },
	{ name = "terminalOpen", short = "Terminal open", about = "The panel shows a terminal" },
	{ name = "terminalFocus", short = "Terminal focused", about = "The terminal has the keyboard" },
	{ name = "browserOpen", short = "Browser open", about = "The panel shows a browser page" },
	{ name = "browserFocus", short = "Browser focused", about = "The browser page has the keyboard" },
	{ name = "composerFocus", short = "Composer focused", about = "The composer has the keyboard" },
	{ name = "composerEmpty", short = "Composer empty", about = "The composer's draft is empty" },
	{ name = "modelPickerOpen", short = "Model picker open", about = "The model picker is open" },
	{ name = "turnRunning", short = "Turn running", about = "A turn is running" },
	{ name = "editableFocus", short = "Editable focused", about = "A field you can type in has the keyboard" },
	{ name = "isMac", short = "On macOS", about = "This is macOS" },
	{ name = "isWindows", short = "On Windows", about = "This is Windows" },
	{ name = "isLinux", short = "On Linux", about = "This is Linux" },
} :: { { name: string, short: string, about: string } }

-- The names, in a set: what a `when` may say (else it never holds).
local NAMES: { [string]: boolean } = {}
for _, c in M.CONTEXTS do
	NAMES[c.name] = true
end

--- The names `source` says, in the order they appear (what Settings lists
--- under a rule).
function M.names_in(source: string): { string }
	local out: { string } = {}
	for word in string.gmatch(source, "[%a_][%w_]*") do
		if NAMES[word] and not table.find(out, word) then
			table.insert(out, word)
		end
	end
	return out
end

--- A context's name in the settings page: English, as t3code's are (a
--- condition is written with the name itself, so the choices keep to it).
function M.context_title(name: string): string
	for _, c in M.CONTEXTS do
		if c.name == name then
			return c.short
		end
	end
	return name
end

-- ---------------------------------------------------------------------------
-- The `when` expressions
-- ---------------------------------------------------------------------------

-- A condition on the context: a name (true when the context holds it),
-- `!`, `&&`, `||`, parentheses, and `name == "value"` / `name != "value"`.
type Predicate = (context: { [string]: any }) -> boolean

local parsed: { [string]: Predicate? } = {}

local function parse_when(source: string): Predicate?
	if parsed[source] ~= nil then
		return parsed[source]
	end
	local pos = 1
	local len = #source

	local function peek(): string
		return string.sub(source, pos, pos)
	end
	local function skip()
		while pos <= len and string.find(string.sub(source, pos, pos), "%s") do
			pos += 1
		end
	end
	local function eat(text: string): boolean
		skip()
		if string.sub(source, pos, pos + #text - 1) == text then
			pos += #text
			return true
		end
		return false
	end
	local function word(): string?
		skip()
		local start = pos
		while pos <= len and string.find(string.sub(source, pos, pos), "[%w_]") do
			pos += 1
		end
		if start == pos then
			return nil
		end
		return string.sub(source, start, pos - 1)
	end
	local function text(): string?
		skip()
		local quote = peek()
		if quote == '"' or quote == "'" then
			pos += 1
			local start = pos
			while pos <= len and peek() ~= quote do
				pos += 1
			end
			if pos > len then
				return nil
			end
			local out = string.sub(source, start, pos - 1)
			pos += 1
			return out
		end
		return word()
	end

	local expression: Predicate
	local conjunction: Predicate
	local unary: Predicate
	local primary: Predicate

	function primary(): Predicate
		skip()
		if eat("(") then
			local inside = expression()
			if not inside or not eat(")") then
				return nil :: any
			end
			return inside
		end
		local name = word()
		if not name then
			return nil :: any
		end
		skip()
		if eat("==") then
			local value = text()
			if not value then
				return nil :: any
			end
			return function(context: { [string]: any }): boolean
				return context[name] == value
			end
		end
		if eat("!=") then
			local value = text()
			if not value then
				return nil :: any
			end
			return function(context: { [string]: any }): boolean
				return context[name] ~= value
			end
		end
		return function(context: { [string]: any }): boolean
			return context[name] == true
		end
	end

	function unary(): Predicate
		if eat("!") then
			local inside = unary()
			if not inside then
				return nil :: any
			end
			return function(context: { [string]: any }): boolean
				return not inside(context)
			end
		end
		return primary()
	end

	function conjunction(): Predicate
		local left = unary()
		if not left then
			return nil :: any
		end
		while eat("&&") do
			local right = unary()
			if not right then
				return nil :: any
			end
			local was = left
			left = function(context: { [string]: any }): boolean
				return was(context) and right(context)
			end
		end
		return left
	end

	function expression(): Predicate
		local left = conjunction()
		if not left then
			return nil :: any
		end
		while eat("||") do
			local right = conjunction()
			if not right then
				return nil :: any
			end
			local was = left
			left = function(context: { [string]: any }): boolean
				return was(context) or right(context)
			end
		end
		return left
	end

	local out = expression()
	skip()
	if out and pos <= len then
		-- (Something left over: not a condition.)
		out = nil
	end
	parsed[source] = out
	return out
end

--- Whether the rule's `when` holds in `context` (a rule with none always
--- does; one whose `when` doesn't parse never does).
function M.holds(rule: Rule, context: { [string]: any }): boolean
	if not rule.when or rule.when == "" then
		return true
	end
	local predicate = parse_when(rule.when)
	if not predicate then
		return false
	end
	return predicate(context)
end

--- Whether `source` is a condition that parses (what Settings checks as it's
--- typed).
function M.parses(source: string): boolean
	if source == "" then
		return true
	end
	return parse_when(source) ~= nil
end

-- ---------------------------------------------------------------------------
-- What the person changed
-- ---------------------------------------------------------------------------

-- The person's own rules, by the id they belong to: `{ key = "cmd+j",
-- when = "CodeEditor" }` (either may be left out, and the rule's own is
-- kept then). None where there's no interface: a test reading the table
-- alone.
M.overrides = (if ui ~= nil then ui.persist("nia_keybindings", {} :: { [string]: { key: string?, when: string? } }) else nil) :: State<{ [string]: { key: string?, when: string? } }>

-- The bindings Nia had before the rules (a table of an id and its
-- combination): read once, carried into the rules, and left alone.
local OLD = (if ui ~= nil then ui.persist("shell_keymap", {} :: { [string]: string }) else nil) :: State<{ [string]: string }>

-- The bindings made before the rules (Settings → Shortcuts used to keep
-- one combination for a command, with no context to it): carried into the
-- rules, once, so nobody loses the keys they set.
do
	if M.overrides and OLD and next(OLD:peek()) ~= nil and next(M.overrides:peek()) == nil then
		local carried: { [string]: { key: string?, when: string? } } = {}
		for id, combo in OLD:peek() do
			carried[id] = { key = combo }
		end
		M.overrides:set(carried)
	end
end

-- ---------------------------------------------------------------------------
-- The rules file (keybindings.json, src/keybindings.rs)
-- ---------------------------------------------------------------------------

-- The person's own rules are also a file, in Nia's data dir, so they can be
-- written by hand as t3code's are (docs/shortcuts-design.md): a list
--
--   [ { "command": "shell.palette", "key": "cmd+k" },
--     { "command": "shell.find", "when": "!browserFocus" } ]
--
-- An entry gives its command a key, a `when`, or both; a command left out
-- keeps Nia's rule. `mod` reads as `cmd` (the key t3code means by it). The
-- file is the person's say: as the scripts load it is what they have, and
-- Settings → Shortcuts writes it as a rule changes. (Luau can't read a path
-- of its own, so the host has it: src/keybindings.rs.)

-- The entries for commands Nia doesn't know (a plugin's, a typo): kept as
-- they were, and written back as they were.
local foreign: { any } = {}

-- `mod+…` as Nia's `cmd+…`.
local function combo_of(keys: string): string
	if string.sub(keys, 1, 4) == "mod+" then
		return "cmd+" .. string.sub(keys, 5)
	end
	return keys
end

--- The person's own rules, from a file's list, by command. An entry whose
--- `when` doesn't parse is left out (it would never apply); one naming a
--- command Nia doesn't know is `foreign`, written back as it came.
function M.parse(rules: any): { [string]: { key: string?, when: string? } }
	local map: { [string]: { key: string?, when: string? } } = {}
	foreign = {}
	if type(rules) ~= "table" then
		return map
	end
	for _, entry in rules do
		if type(entry) ~= "table" or type(entry.command) ~= "string" or entry.command == "" then
			continue
		end
		if not by_id[entry.command] then
			table.insert(foreign, entry)
			continue
		end
		local key: string? = if type(entry.key) == "string" then combo_of(entry.key) else nil
		local when: string? = nil
		if type(entry.when) == "string" then
			-- (An empty one is a condition of its own — "always", where the
			-- rule has one of its own — so it is read, not passed over.)
			if not M.parses(entry.when) then
				continue
			end
			when = entry.when
		end
		if key ~= nil or when ~= nil then
			map[entry.command] = { key = key, when = when }
		end
	end
	return map
end

--- The list a file holds for `overrides`: the person's own rules (in the
--- order they're shown), then the entries kept as they came.
function M.to_file(overrides: { [string]: { key: string?, when: string? } }): { any }
	local out: { any } = {}
	for _, rule in M.RULES do
		local own = overrides[rule.id]
		if own then
			table.insert(out, { command = rule.id, key = own.key, when = own.when })
		end
	end
	for _, entry in foreign do
		table.insert(out, entry)
	end
	return out
end

--- The file written: what the person has now. (Nothing where there's no
--- interface, or no host to write it.)
function M.save()
	if not M.overrides or ui == nil then
		return
	end
	pcall(ui.invoke, "nia.keybindings.write", M.to_file(M.overrides:peek()))
end

-- The file read: where it is there, it is the say, even with no rules in it
-- (Nia's own rules don't live there). Where it isn't there yet, what was set
-- before it — the bindings carried above — is written to it, once.
do
	if M.overrides and ui ~= nil then
		local ok, read = pcall(ui.call_sync, "nia.keybindings.read")
		if ok and type(read) == "table" and type(read.exists) == "boolean" then
			local map = M.parse(read.rules)
			if read.exists then
				M.overrides:set(map)
			elseif next(M.overrides:peek()) ~= nil then
				M.save()
			end
		end
	end
end

--- Where the file is, for Settings to say ("" where the host has no such
--- file: a test's interface).
function M.file_path(): string
	if ui == nil then
		return ""
	end
	return ui.shared("nia.keybindings.path", ""):get()
end

--- The rule as it stands: the person's own, where they changed it.
function M.rule(id: string): Rule?
	local base = by_id[id]
	if not base then
		return nil
	end
	local own = if M.overrides then M.overrides:peek()[id] else nil
	if not own then
		return base
	end
	return {
		id = base.id,
		title = base.title,
		key = if own.key ~= nil then own.key else base.key,
		group = base.group,
		menu = base.menu,
		reserved = base.reserved,
		rule = base.rule,
		elsewhere = base.elsewhere,
		when = if own.when ~= nil then own.when else base.when,
	}
end

-- ---------------------------------------------------------------------------
-- The keys in force
-- ---------------------------------------------------------------------------

-- The rules in force now, each with the person's own changes.
local function rules_now(): { Rule }
	local out: { Rule } = {}
	for _, k in M.RULES do
		table.insert(out, M.rule(k.id) :: Rule)
	end
	return out
end

-- The key each rule's command holds in `context`: one key, one command, the
-- last rule that applies to it. A command holds the last key it kept.
function M.resolve(rules: { Rule }, context: { [string]: any }): { [string]: string }
	-- (One key, one command: a later rule takes the key from an earlier
	-- one.)
	local owners: { [string]: string } = {}
	for _, rule in rules do
		if rule.key ~= "" and M.holds(rule, context) then
			owners[rule.key] = rule.id
		end
	end
	-- (A command holds the last key it kept.)
	local held: { [string]: string } = {}
	for _, rule in rules do
		if rule.key ~= "" and owners[rule.key] == rule.id then
			held[rule.id] = rule.key
		end
	end
	return held
end

-- The keys in force now, kept as they were computed (the context and the
-- person's own rules decide them, and both are read as they change).
local NO_CONTEXT: { [string]: any } = {}
local NO_OVERRIDES: { [string]: { key: string?, when: string? } } = {}
local cached_context: any
local cached_overrides: any
local cached_keys: { [string]: string } = {}

local function keys_now(): { [string]: string }
	local context = if M.context then M.context:get() else NO_CONTEXT
	local overrides = if M.overrides then M.overrides:get() else NO_OVERRIDES
	if context == cached_context and overrides == cached_overrides then
		return cached_keys
	end
	local held = M.resolve(rules_now(), context)
	cached_context = context
	cached_overrides = overrides
	cached_keys = held
	return held
end

--- The combination the command holds now ("" for none).
function M.combo(id: string): string
	return keys_now()[id] or ""
end

--- A command's `key`: its combination, following a rebind.
function M.key(id: string): () -> string
	return function(): string
		return M.combo(id)
	end
end

--- Whether `id` has a combination of its own (Reset shows), tracked.
function M.customized(id: string): boolean
	local own = if M.overrides then M.overrides:get()[id] else nil
	return own ~= nil
end

--- `id` on `combo` ("" for none); its default again drops the binding.
function M.bind(id: string, combo: string)
	if not M.overrides then
		return
	end
	local map = table.clone(M.overrides:peek())
	local rule = by_id[id]
	map[id] = {
		key = if rule and rule.key == combo then nil else combo,
		when = map[id] and map[id].when or nil,
	}
	if map[id].key == nil and map[id].when == nil then
		map[id] = nil :: any
	end
	M.overrides:set(map)
	M.save()
end

--- The condition kept for a rule, as the choice says it. "Always" (an empty
--- condition) is a condition of its own: it overrides a rule that ships one.
--- For a rule with none it is that none, kept as no override of its own.
function M.when_kept(id: string, chosen: string): string?
	if chosen ~= "" then
		return chosen
	end
	local rule = by_id[id]
	if rule and rule.when and rule.when ~= "" then
		return ""
	end
	return nil
end

--- The context the command's rule applies in ("" for always).
function M.set_when(id: string, when: string)
	if not M.overrides then
		return
	end
	local map = table.clone(M.overrides:peek())
	local own = map[id] or {}
	map[id] = {
		key = own.key,
		when = M.when_kept(id, when),
	}
	if map[id].key == nil and map[id].when == nil then
		map[id] = nil :: any
	end
	M.overrides:set(map)
	M.save()
end

function M.reset(id: string)
	if not M.overrides then
		return
	end
	if M.overrides:peek()[id] == nil then
		return
	end
	local map = table.clone(M.overrides:peek())
	map[id] = nil
	M.overrides:set(map)
	M.save()
end

function M.reset_all()
	if not M.overrides then
		return
	end
	if next(M.overrides:peek()) ~= nil then
		M.overrides:set({})
		M.save()
	end
end

-- The command (its id: the app's, or a plugin's `<plugin>/<id>`) holding
-- `combo` now, other than `id`, or nil.
function M.owner(combo: string, id: string?): string?
	local owner = ui.shortcut_owner(combo)
	return if owner ~= id then owner else nil
end

-- ---------------------------------------------------------------------------
-- The names the rules are shown by
-- ---------------------------------------------------------------------------

-- What a shortcut is called in the locale shown (`title` stays the English
-- it's kept and compared by): read where it's drawn, or once as its
-- command is made.
function M.title(k: Rule): string
	local n = string.match(k.id, "^shell%.session_(%d+)$")
	if n then
		return ui.t("shell.keys.title.session_n", { i = n }):get()
	end
	local key = `shell.keys.title.{(string.gsub(k.id, "%.", "_"))}`
	local said = ui.t(key):get()
	return if said == key then k.title else said
end

-- A group's name in the locale shown (`group` stays the English).
local GROUPS: { [string]: string } = {
	Sessions = "shell.keys.group.sessions",
	Panels = "shell.keys.group.panels",
	Go = "shell.keys.group.go",
	App = "shell.keys.group.app",
}
function M.group_title(group: string): string
	local key = GROUPS[group]
	return if key then ui.t(key):get() else group
end

return M
