-- The composer's draft as plugins read it (`nia.gated("nia.draft")`,
-- "draft"): told to the host by the app (`nia.gated_set`), only while a
-- plugin that's on may read it, and kept out of every state a script
-- reaches (zgx 0.2: the shared state is one store, every script's, so a
-- draft written there would be every plugin's to read). On the shell in
-- ui/shell_fixture.luau.
--
-- A test's host has no actions of the app's, so what's told it (`pcall`ed)
-- leaves no trace here: what a script can see is held to what it must
-- never see — the draft, as a state, with a plugin on or off. That
-- `nia.gated` answers a plugin with "draft" alone is held in Rust
-- (src/plugins).

local function open(): any
	local app = mount("shell_fixture.luau")
	app:resize(1400, 800)
	app:set_state("shell_fixture.plugins", true)
	app:frames(30)
	app:click('#shell-sidebar >> role:button "Fix the build"')
	app:frames(30)
	return app
end

local function with_plugin(app: any, status: string)
	app:set_state("plugins", {
		state = "ready",
		list = { { id = "stash", name = "Stash", status = status, permissions = { "ui.add", "draft" }, allowed = { "ui.add", "draft" } } },
	})
	app:frames(5)
end

-- Whether the draft is a state no script may read: none named for it, in
-- any script's store (`name`, or `module.luau::name`).
local function held_apart(app: any): boolean
	for _, name in app:states() do
		if name == "nia.draft" or name:sub(-#"::nia.draft") == "::nia.draft" then
			return false
		end
	end
	return true
end

test("with no plugin that reads the draft, typing publishes nothing", function()
	local app = open()
	app:type("#chat-composer >> role:textbox", "a private thought")
	app:frames(5)
	expect(held_apart(app)).to_be(true)
	-- One that's off reads nothing either.
	with_plugin(app, "off")
	app:type("#chat-composer >> role:textbox", "still private")
	app:frames(5)
	expect(held_apart(app)).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("with a plugin on that reads the draft, it's the host's alone, never a script's state", function()
	local app = open()
	with_plugin(app, "on")
	app:type("#chat-composer >> role:textbox", "first words")
	app:frames(5)
	expect(app:text("#chat-composer >> role:textbox")).to_be("first words")
	expect(held_apart(app)).to_be(true)
	-- Turned off: nothing kept for it.
	with_plugin(app, "off")
	expect(held_apart(app)).to_be(true)
	expect(app:error()).to_be_nil()
end)
