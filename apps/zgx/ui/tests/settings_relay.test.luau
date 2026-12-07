-- Settings → Devices: the relay's address — the one in use, where it came
-- from and whether a relay answers there; a new one changed in a dialog,
-- checked, kept and said so; and one that answers nothing, or something
-- that isn't a relay, refused in place. On the shell in
-- ui/shell_fixture.luau, Settings' calls answered by ui/settings_stub.luau.

local PAGE = "#settings-page"
local NAV = "#settings-nav"
-- (The address is typed in a dialog of its own, opened by Change address.)
local DIALOG = `role:dialog "Change the relay address"`
local FIELD = `{DIALOG} >> role:textbox ~"Relay address"`

-- A new address, typed and asked to be used.
local function change(app: any, address: string)
	app:click(`{PAGE} >> role:button "Change address"`)
	app:frames(10)
	app:fill(FIELD, address)
	app:frames(10)
	app:click(`{DIALOG} >> role:button "Use this address"`)
	app:frames(20)
end

local function open(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	app:command("settings_stub.sign_in")
	app:command("shell.settings")
	app:frames(20)
	app:click(`{NAV} >> role:tab "Devices"`)
	app:frames(30)
	-- (The relay's section is at the page's foot, under the signing keys:
	-- scrolled to first.)
	app:scroll(PAGE, 3000)
	app:frames(10)
	return app
end

local function shows(app: any, text: string): boolean
	return app:tree(PAGE):find(text, 1, true) ~= nil
end

local function asked(app: any, entry: string): boolean
	for _, c in (app:state("settings_stub_calls") :: any) or {} do
		if c == entry then
			return true
		end
	end
	return false
end

test("the relay in use is said, where it came from, and that it answers", function()
	local app = open()
	expect(shows(app, "Relay in use")).to_be(true)
	expect(shows(app, "http://127.0.0.1:28641")).to_be(true)
	-- Nothing is set yet: the default is in use, and said.
	expect(shows(app, "No address is set: the local relay's default is used.")).to_be(true)
	-- The address is only half of it: a relay answers there.
	expect(shows(app, "Connected — pairing and syncing work.")).to_be(true)
	-- Loopback never leaves the machine, so it is not marked as plaintext.
	expect(shows(app, "Plain http")).to_be(false)
end)

test("the address is changed in a dialog, not in a row of its own", function()
	local app = open()
	-- (No field on the page: the row keeps the address in use, and its two
	-- buttons.)
	expect(app:has(`{PAGE} >> role:textbox ~"Relay address"`)).to_be(false)
	app:click(`{PAGE} >> role:button "Change address"`)
	app:frames(20)
	expect(app:has(DIALOG)).to_be(true)
	expect(app:has(FIELD)).to_be(true)
	-- (It starts with the address in use, there to be rewritten.)
	expect(app:state("settings_relay_edit") :: any).to_be("http://127.0.0.1:28641")
end)

test("a new relay address is checked, kept, and said so", function()
	local app = open()
	change(app, "http://relay.example.com")
	expect(asked(app, "settings.relay.set:http://relay.example.com")).to_be(true)
	expect(shows(app, "Saved")).to_be(true)
	expect(shows(app, "http://relay.example.com")).to_be(true)
	expect(shows(app, "Connected — pairing and syncing work.")).to_be(true)
	-- (Kept: the dialog has done its work and gone.)
	expect(app:state("settings_relay_edit_open")).to_be(false)
end)

test("a relay address that cannot be used says why", function()
	local app = open()
	change(app, "relay.example.com")
	expect(asked(app, "settings.relay.set:relay.example.com")).to_be(true)
	expect(shows(app, "That address cannot be used")).to_be(true)
	expect(shows(app, "It must be an http or https address, with a host.")).to_be(true)
	-- (The dialog stays, what was typed still in its field.)
	expect(app:state("settings_relay_edit_open")).to_be(true)
end)

test("a relay address nothing answers at is not kept", function()
	local app = open()
	change(app, "http://offline.example")
	expect(asked(app, "settings.relay.set:http://offline.example")).to_be(true)
	expect(shows(app, "Nothing answers at that address — not saved.")).to_be(true)
	-- The address in use is the one it was.
	expect(shows(app, "http://127.0.0.1:28641")).to_be(true)
	expect(shows(app, "Saved")).to_be(false)
end)

test("a relay address that is not a relay is not kept", function()
	local app = open()
	change(app, "http://notrelay.example")
	expect(shows(app, "That address isn't a Nia relay — not saved.")).to_be(true)
	expect(shows(app, "Saved")).to_be(false)
end)

test("a relay check again asks the address it is using", function()
	local app = open()
	local before = #(app:state("settings_stub_calls") :: any)
	app:click(`{PAGE} >> role:button "Check again"`)
	app:frames(20)
	local after = app:state("settings_stub_calls") :: any
	-- (One more question: `settings.relay.get`.)
	expect(#after).to_be(before + 1)
	expect(after[#after]).to_be("settings.relay.get")
end)

test("a plain http relay is used, and warned about", function()
	local app = open()
	change(app, "http://relay.example.com")
	-- The address is the deployment's own: kept and used as it is.
	expect(shows(app, "http://relay.example.com")).to_be(true)
	expect(shows(app, "Connected — pairing and syncing work.")).to_be(true)
	-- What it costs is said beside it.
	expect(shows(app, "Plain http")).to_be(true)
	expect(shows(app, "This address is not encrypted")).to_be(true)
end)

test("an https relay is not warned about", function()
	local app = open()
	change(app, "https://relay.example.com")
	expect(shows(app, "https://relay.example.com")).to_be(true)
	expect(shows(app, "Plain http")).to_be(false)
end)
