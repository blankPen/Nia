-- The app's shortcuts, one table of rules (screens/shell/keymap): Nia's
-- defaults, each id and each key once, each in a group Settings lists; and
-- the `when` a rule applies in.

local keymap = require("../screens/shell/keymap")

test("each rule is one command's, on one key, in a known group", function()
	local ids: { [string]: boolean } = {}
	local taken: { [string]: number } = {}
	local GROUPS = { Sessions = true, Panels = true, Go = true, App = true }
	for _, k in keymap.RULES do
		expect(ids[k.id]).to_be(nil)
		ids[k.id] = true
		-- (Those with none have none to share. One key may be two rules'
		-- where it is the later one's only in its context (⌘L in a browser
		-- opens its address, ⌘L elsewhere toggles the panel): so the second
		-- has a `when`, and a third never.)
		if k.key ~= "" then
			local many = (taken[k.key] or 0) + 1
			taken[k.key] = many
			expect(`{k.key}: {many}`).never.to_be(`{k.key}: 3`)
			if many == 2 then
				expect(`{k.key}: {k.when ~= nil}`).to_be(`{k.key}: true`)
			end
		end
		expect(GROUPS[k.group]).to_be(true)
		expect(keymap.get(k.id)).to_be(k)
		-- (A `when` is a condition that parses, naming contexts there are.)
		if k.when then
			expect(`{k.id}: {keymap.parses(k.when)}`).to_be(`{k.id}: true`)
			expect(`{k.id}: {#keymap.names_in(k.when)}`).never.to_be(`{k.id}: 0`)
		end
	end
end)

test("Nia's defaults", function()
	local want = {
		["shell.toggle_sidebar"] = "cmd+b",
		["shell.toggle_files"] = "cmd+l",
		["shell.toggle_files_tab"] = "cmd+e",
		["shell.toggle_terminal"] = "cmd+j",
		["shell.model_picker"] = "cmd+/",
		["shell.archive"] = "cmd+shift+a",
		["shell.pin"] = "cmd+alt+p",
		["shell.next_session"] = "ctrl+tab",
		["shell.previous_session"] = "ctrl+shift+tab",
		-- (The chat this window is in; ⌘N asks for its project first.)
		["shell.new_chat"] = "cmd+shift+n",
		["shell.new_chat_in"] = "cmd+n",
		-- (New project has none: given by whoever wants one.)
		["shell.new_project"] = "",
		-- (One card, three scopes.)
		["shell.palette"] = "cmd+k",
		["shell.search_files"] = "cmd+p",
		["shell.search_content"] = "cmd+shift+f",
		["shell.search_settings"] = "cmd+shift+p",
	}
	for id, key in want do
		local k = keymap.get(id)
		expect(k).never.to_be_nil()
		expect(`{id} {(k :: any).key}`).to_be(`{id} {key}`)
		-- (The key it holds now is the same: no `when` is false yet.)
		expect(`{id} {keymap.combo(id)}`).to_be(`{id} {key}`)
	end
	for i = 1, 9 do
		expect((keymap.get(`shell.session_{i}`) :: any).key).to_be(`cmd+{i}`)
		expect(keymap.combo(`shell.session_{i}`)).to_be(`cmd+{i}`)
	end
	-- (⌃⌘F is the Mac's only: elsewhere `cmd` is Control, so the same string
	-- would read as ⌘F's and take the Find.)
	local full = keymap.get("shell.full_screen") :: any
	expect(full.key).to_be("ctrl+cmd+f")
	expect(full.when).to_be("isMac")
	expect(keymap.combo("shell.full_screen")).to_be("")
end)

test("⌘L is the page's in a browser and the panel's elsewhere", function()
	local in_page = keymap.resolve(keymap.RULES, { browserFocus = true })
	expect(in_page["panel.focus_address"]).to_be("cmd+l")
	expect(in_page["shell.toggle_files"]).to_be(nil)
	-- (⌘R is free now, so nothing but ⌘L toggles the panel.)
	local elsewhere = keymap.resolve(keymap.RULES, {})
	expect(elsewhere["shell.toggle_files"]).to_be("cmd+l")
	expect(elsewhere["panel.focus_address"]).to_be(nil)
end)

test("a shortcut another screen makes is listed as it makes it", function()
	-- (The browser tab's annotate: its own command, screens/panel/browser.)
	local k = keymap.get("panel.annotate") :: any
	expect(k.key).to_be("cmd+shift+i")
	expect(k.group).to_be("Panels")
	expect(k.elsewhere).to_be(true)
end)

test("⌘T with the panel's keyboard is the panel's; a browser tab's elsewhere", function()
	-- (The panel's empty page there, where a letter picks what to open
	-- (screens/panel `M.new_tab`); a new browser tab elsewhere, as the
	-- page's own.)
	local k = keymap.get("panel.new_tab") :: any
	expect(k.key).to_be("cmd+t")
	expect(k.group).to_be("Panels")
	expect(k.menu).to_be("File")
	expect(k.when).to_be("panelFocus")
	local in_panel = keymap.resolve(keymap.RULES, { panelFocus = true })
	expect(in_panel["panel.new_tab"]).to_be("cmd+t")
	expect(in_panel["panel.new_browser_tab"]).to_be(nil)
	local elsewhere = keymap.resolve(keymap.RULES, {})
	expect(elsewhere["panel.new_browser_tab"]).to_be("cmd+t")
	expect(elsewhere["panel.new_tab"]).to_be(nil)
end)

test("the page's zoom is a rule now, so Settings shows it and it can be rebound", function()
	-- (Its key was a literal in screens/panel/browser, where no other could
	-- take it and the page never listed it.)
	local want = {
		["panel.zoom_in"] = "cmd+=",
		["panel.zoom_out"] = "cmd+-",
		["panel.zoom_reset"] = "cmd+0",
	}
	for id, key in want do
		local k = keymap.get(id)
		expect(k).never.to_be_nil()
		expect((k :: any).key).to_be(key)
		expect((k :: any).group).to_be("Panels")
		expect((k :: any).elsewhere).to_be(true)
		expect(keymap.combo(id)).to_be(key)
	end
end)

test("Reload Nia and Reload interface are the app's, with no key of their own", function()
	for _, id in { "shell.reload", "shell.reload_interface" } do
		local k = keymap.get(id) :: any
		expect(k).never.to_be_nil()
		expect(k.group).to_be("App")
		expect(k.key).to_be("")
	end
	expect((keymap.get("shell.reload") :: any).title).to_be("Reload Nia")
end)

-- A rule with `when`, its key and title standing in.
local function with_when(when: string): any
	return { id = "test.rule", title = "Test", key = "cmd+f", group = "App", menu = "File", when = when }
end

test("a `when` holds only where the context does", function()
	local rule = with_when("CodeEditor")
	expect(keymap.holds(rule, { CodeEditor = true })).to_be(true)
	expect(keymap.holds(rule, {})).to_be(false)
	expect(keymap.holds(rule, { CodeEditor = false })).to_be(false)
end)

test("`!`, `&&`, `||` and parentheses", function()
	local and_rule = with_when("CodeEditor && !terminalFocus")
	expect(keymap.holds(and_rule, { CodeEditor = true })).to_be(true)
	expect(keymap.holds(and_rule, { CodeEditor = true, terminalFocus = true })).to_be(false)
	expect(keymap.holds(and_rule, { terminalFocus = false })).to_be(false)

	local or_rule = with_when("composerFocus || CodeEditor")
	expect(keymap.holds(or_rule, { composerFocus = true })).to_be(true)
	expect(keymap.holds(or_rule, { CodeEditor = true })).to_be(true)
	expect(keymap.holds(or_rule, {})).to_be(false)

	local grouped = with_when("(composerFocus || CodeEditor) && !terminalFocus")
	expect(keymap.holds(grouped, { composerFocus = true })).to_be(true)
	expect(keymap.holds(grouped, { composerFocus = true, terminalFocus = true })).to_be(false)
end)

test("a value is `==` or `!=`", function()
	expect(keymap.holds(with_when(`panel == "files"`), { panel = "files" })).to_be(true)
	expect(keymap.holds(with_when(`panel == "files"`), { panel = "terminal" })).to_be(false)
	expect(keymap.holds(with_when(`panel != "files"`), { panel = "terminal" })).to_be(true)
	expect(keymap.holds(with_when(`panel != "files"`), {})).to_be(true)
end)

test("no `when` always holds; one that doesn't parse never does", function()
	expect(keymap.holds(with_when(""), {})).to_be(true)
	expect(keymap.holds(with_when("CodeEditor &&"), { CodeEditor = true })).to_be(false)
	expect(keymap.holds(with_when("(CodeEditor"), { CodeEditor = true })).to_be(false)
	expect(keymap.holds(with_when("CodeEditor CodeEditor"), { CodeEditor = true })).to_be(false)
end)

test("the chat's Find is the page's while the page has the keyboard", function()
	-- (screens/panel/browser takes ⌘F itself there; elsewhere the shell's
	-- Find is ⌘F's.)
	local in_page = keymap.resolve(keymap.RULES, { browserFocus = true })
	local elsewhere = keymap.resolve(keymap.RULES, {})
	expect(in_page["shell.find"]).to_be(nil)
	expect(elsewhere["shell.find"]).to_be("cmd+f")
	-- (Its key isn't taken by another there: it's free for the page.)
	expect(in_page["panel.zoom_in"]).to_be("cmd+=")
end)

test("a context is a name with `!`, or a value", function()
	expect(keymap.parses("terminalFocus && !panelFocus")).to_be(true)
	expect(keymap.parses("(browserFocus")).to_be(false)
	local names = keymap.names_in("!browserFocus && terminalOpen")
	expect(#names).to_be(2)
	expect(names[1]).to_be("browserFocus")
	expect(names[2]).to_be("terminalOpen")
	-- (A word that isn't a context is not one Settings offers.)
	expect(#keymap.names_in("Nonsense")).to_be(0)
end)

-- `id` on `key`, in `when` (nil for always).
local function rule(id: string, key: string, when: string?): any
	return { id = id, title = id, key = key, group = "App", menu = "File", when = when }
end

test("one key, one command: the last rule that applies to it owns it", function()
	local rules = {
		rule("chat.find", "cmd+f", nil),
		rule("editor.find", "cmd+f", "CodeEditor"),
	}
	-- (The one after the other wins where it applies.)
	local in_editor = keymap.resolve(rules, { CodeEditor = true })
	expect(in_editor["editor.find"]).to_be("cmd+f")
	expect(in_editor["chat.find"]).to_be(nil)
	local elsewhere = keymap.resolve(rules, {})
	expect(elsewhere["chat.find"]).to_be("cmd+f")
	expect(elsewhere["editor.find"]).to_be(nil)
end)

test("a rule whose `when` is false takes no key, and leaves the key to an earlier one", function()
	local rules = {
		rule("a", "cmd+1", nil),
		rule("b", "cmd+1", "CodeEditor"),
	}
	local held = keymap.resolve(rules, {})
	expect(held["a"]).to_be("cmd+1")
	expect(held["b"]).to_be(nil)
end)

test("a command holds the last key it kept, and one rule, one key", function()
	local rules = {
		rule("find", "cmd+f", nil),
		rule("find", "cmd+shift+f", nil),
		rule("other", "cmd+g", nil),
	}
	local held = keymap.resolve(rules, {})
	expect(held["find"]).to_be("cmd+shift+f")
	expect(held["other"]).to_be("cmd+g")
	-- (A rule with no key holds none.)
	local none = keymap.resolve({ rule("x", "", nil) }, {})
	expect(none["x"]).to_be(nil)
end)

test("the contexts the app publishes are the ones a rule may name", function()
	local names: { [string]: boolean } = {}
	for _, c in keymap.CONTEXTS do
		names[c.name] = true
	end
	for _, want in {
		"panelOpen",
		"panelFocus",
		"fileTreeOpen",
		"fileTreeFocus",
		"terminalOpen",
		"terminalFocus",
		"browserOpen",
		"browserFocus",
		"composerFocus",
		"composerEmpty",
		"modelPickerOpen",
		"turnRunning",
		"editableFocus",
		"isMac",
		"isWindows",
		"isLinux",
	} do
		expect(`{want}: {names[want]}`).to_be(`{want}: true`)
	end
end)

test("a context is held by the last thing that took it", function()
	-- (The composer has the keyboard; another thing takes it, and the
	-- composer's blur comes after: the other one keeps it.)
	keymap.hold("composerFocus", "composer", true)
	expect(keymap.held_by("composerFocus")).to_be("composer")
	keymap.hold("composerFocus", "other", true)
	expect(keymap.held_by("composerFocus")).to_be("other")
	keymap.hold("composerFocus", "composer", false)
	expect(keymap.held_by("composerFocus")).to_be("other")
	keymap.hold("composerFocus", "other", false)
	expect(keymap.held_by("composerFocus")).to_be(nil)
end)

test("a rule's `when` may be written out of the contexts", function()
	local rule = with_when("composerFocus && !terminalFocus")
	expect(keymap.holds(rule, { composerFocus = true })).to_be(true)
	expect(keymap.holds(rule, { composerFocus = true, terminalFocus = true })).to_be(false)
	expect(keymap.holds(rule, { terminalFocus = false })).to_be(false)
	-- (Both of the contexts it names are ones the app publishes.)
	local names = keymap.names_in(rule.when)
	expect(#names).to_be(2)
	expect(names[1]).to_be("composerFocus")
	expect(names[2]).to_be("terminalFocus")
end)

-- The rules file (keybindings.json, src/keybindings.rs): what a list read
-- from it means to the rules, and the list written back.
test("a file's rules are the person's own, by their commands", function()
	local map = keymap.parse({
		{ command = "shell.palette", key = "cmd+shift+k" },
		{ command = "shell.find", when = "composerEmpty && !browserFocus" },
		-- (Neither a key nor a `when`: the rule keeps Nia's.)
		{ command = "shell.toggle_sidebar" },
	})
	expect(map["shell.palette"].key).to_be("cmd+shift+k")
	expect(map["shell.palette"].when).to_be(nil)
	expect(map["shell.find"].when).to_be("composerEmpty && !browserFocus")
	expect(map["shell.find"].key).to_be(nil)
	expect(map["shell.toggle_sidebar"]).to_be(nil)
	-- (No key at all, said: the command holds none.)
	local none = keymap.parse({ { command = "shell.reload", key = "" } })
	expect(none["shell.reload"].key).to_be("")
end)

test("`mod` in a file reads as Nia's `cmd`", function()
	-- (t3code's word for the platform's key, which is what Nia's `cmd` is.)
	local map = keymap.parse({ { command = "shell.palette", key = "mod+shift+k" } })
	expect(map["shell.palette"].key).to_be("cmd+shift+k")
	local plain = keymap.parse({ { command = "shell.palette", key = "ctrl+tab" } })
	expect(plain["shell.palette"].key).to_be("ctrl+tab")
end)

test("an entry whose `when` doesn't parse is left out", function()
	local map = keymap.parse({
		{ command = "shell.palette", key = "cmd+p", when = "terminalOpen &&" },
		{ command = "shell.find", key = "cmd+g" },
	})
	expect(map["shell.palette"]).to_be(nil)
	expect(map["shell.find"].key).to_be("cmd+g")
end)

test("a file's entries for commands Nia doesn't know are kept, as they came", function()
	local map = keymap.parse({
		{ command = "plugin.git.commit", key = "cmd+g" },
		{ command = "shell.palette", key = "cmd+p" },
	})
	-- (Not a rule of Nia's: not one of the person's own either.)
	expect(map["plugin.git.commit"]).to_be(nil)
	local written = keymap.to_file(map)
	expect(#written).to_be(2)
	expect(written[1].command).to_be("shell.palette")
	expect(written[2].command).to_be("plugin.git.commit")
	expect(written[2].key).to_be("cmd+g")
end)

test("the file written is the rules the person has, in the order they're shown", function()
	-- (Nothing kept from another reading.)
	keymap.parse({})
	local written = keymap.to_file({
		["shell.find"] = { when = "composerEmpty" },
		["shell.palette"] = { key = "cmd+shift+k" },
	})
	expect(#written).to_be(2)
	local at: { [string]: number } = {}
	for i, entry in written do
		at[entry.command] = i
	end
	expect(at["shell.palette"] < at["shell.find"]).to_be(true)
	-- (What was written is read back as it was.)
	local map = keymap.parse(written)
	expect(map["shell.palette"].key).to_be("cmd+shift+k")
	expect(map["shell.palette"].when).to_be(nil)
	expect(map["shell.find"].when).to_be("composerEmpty")
	expect(map["shell.find"].key).to_be(nil)
end)

test("Always on a rule with a condition of its own clears it", function()
	-- (The Find holds only away from a browser; "Always" is that cleared, and
	-- kept as a say of its own — an empty condition, not the rule's.)
	expect(keymap.when_kept("shell.find", "")).to_be("")
	-- (So it holds everywhere now, and says so.)
	expect(keymap.rule("shell.find").when).to_be("!browserFocus")
	expect(keymap.holds(keymap.rule("shell.find"), { browserFocus = true })).to_be(false)
	-- (A rule with no condition of its own is left as it was: "Always" is
	-- that none, kept as no say.)
	expect(keymap.when_kept("shell.palette", "")).to_be(nil)
	-- (Any other condition is kept as it stands.)
	expect(keymap.when_kept("shell.find", "panelOpen")).to_be("panelOpen")
	expect(keymap.when_kept("shell.palette", "panelOpen")).to_be("panelOpen")
end)

test("an empty condition is read from a file, and written back", function()
	-- ("Always", where the rule has a condition of its own, is a say: it is
	-- read, not passed over.)
	local map = keymap.parse({ { command = "shell.find", when = "" } })
	expect(map["shell.find"].when).to_be("")
	-- (And what was said is written back, empty and all, and reads as it was
	-- said.)
	local written = keymap.to_file(map)
	expect(#written).to_be(1)
	expect(written[1].command).to_be("shell.find")
	expect(written[1].when).to_be("")
	expect(keymap.parse(written)["shell.find"].when).to_be("")
end)
