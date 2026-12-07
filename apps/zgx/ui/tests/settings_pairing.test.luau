-- Settings → Devices: the pairing — this device's match code in a dialog of
-- six boxes, another device's code typed into the same shape, the rename
-- the relay keeps, and the relay's own state as a mark beside its address.
-- On the shell in ui/shell_fixture.luau, Settings' calls answered by
-- ui/settings_stub.luau.

local PAGE = "#settings-page"
local NAV = "#settings-nav"

local function open(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	app:command("settings_stub.sign_in")
	app:command("shell.settings")
	app:frames(20)
	app:click(`{NAV} >> role:tab "Devices"`)
	app:frames(30)
	return app
end

local function shows(app: any, text: string): boolean
	return app:tree(PAGE):find(text, 1, true) ~= nil
end

-- How many times `text` stands in the page (a device's name, say).
local function times(app: any, text: string): number
	local _, n = app:tree(PAGE):gsub(`text "{text}"`, "")
	return n
end

local function asked(app: any, entry: string): boolean
	for _, c in (app:state("settings_stub_calls") :: any) or {} do
		if c == entry then
			return true
		end
	end
	return false
end

test("the devices stand in one list, this device first, with the two ways in", function()
	local app = open()
	-- One list: this device, then the others.
	expect(shows(app, "My devices")).to_be(true)
	expect(app:has(`{PAGE} >> "MacBook Pro"`)).to_be(true)
	expect(app:has(`{PAGE} >> "devbox"`)).to_be(true)
	-- (The engine's devices and the group's are the same devices: a device
	-- is one row, never two.)
	expect(times(app, "MacBook Pro")).to_be(1)
	expect(times(app, "devbox")).to_be(1)

	-- This device's badge, and the pairing said in a line under the title.
	expect(shows(app, "This device")).to_be(true)
	expect(shows(app, "Ada's Mac is paired")).to_be(true)

	-- The two ways into the group: this device's code, and another one's.
	expect(app:has(`{PAGE} >> role:button "View match code"`)).to_be(true)
	expect(app:has(`{PAGE} >> role:button "Link a device"`)).to_be(true)
	-- (The old rows of its own are gone.)
	expect(app:has(`{PAGE} >> role:button "Show code"`)).to_be(false)
	expect(app:has(`{PAGE} >> role:button "Type another device's match code"`)).to_be(false)
end)

test("each device says whether it is there, in a green or red dot", function()
	local app = open()
	-- This device is here: its dot green.
	expect(app:has(`{PAGE} >> role:img "Online"`)).to_be(true)
	-- The other is not: its dot red.
	expect(app:has(`{PAGE} >> role:img "Offline"`)).to_be(true)
	-- (It comes back: its dot turns green.)
	app:command("fixture.box_online")
	app:frames(20)
	expect(app:has(`{PAGE} >> role:img "Offline"`)).to_be(false)
	expect(app:has(`{PAGE} >> role:img "Online"`)).to_be(true)
end)

test("the match code is eighteen digits in a dialog, to read out or copy", function()
	local app = open()
	-- The code is minted on demand.
	app:click(`{PAGE} >> role:button "View match code"`)
	app:frames(20)

	local dialog = `role:dialog "This device's match code"`
	expect(app:has(dialog)).to_be(true)
	-- Eighteen digits, one in each box: rows of six.
	for _, row in { { "4", "7", "2", "9", "1", "3" }, { "2", "8", "4", "1", "0", "5" }, { "7", "3", "6", "2", "9", "1" } } do
		for _, digit in row do
			expect(app:has(`{dialog} >> "{digit}"`)).to_be(true)
		end
	end
	-- How long it is good for, and a way to copy it.
	expect(app:tree(dialog):find("left", 1, true) ~= nil).to_be(true)
	expect(app:has(`{dialog} >> role:button "Copy the code"`)).to_be(true)
	-- (There is nothing to scan, so there is no picture either.)
	expect(app:has(`{dialog} >> role:img "Pairing code to scan"`)).to_be(false)
end)

test("linking a device asks for the other device's code, and links it", function()
	local app = open()
	app:click(`{PAGE} >> role:button "Link a device"`)
	app:frames(20)

	local dialog = `role:dialog "Type the other device's match code"`
	expect(app:has(dialog)).to_be(true)
	-- The field is there, but the way on waits for all the digits (or the six
	-- of a code minted before the width changed).
	expect(app:has(`{dialog} >> "Match code"`)).to_be(true)
	expect(app:tree(`{dialog} >> role:button "Link device"`)).to_contain("disabled")

	app:fill(`{dialog} >> "Match code"`, "472913")
	app:frames(10)
	expect(app:tree(`{dialog} >> role:button "Link device"`)).never.to_contain("disabled")
	app:click(`{dialog} >> role:button "Link device"`)
	app:frames(30)

	-- The engine is asked to join that group.
	expect(asked(app, "settings.engine:PairingJoin:472913")).to_be(true)
	-- (And the dialog goes: the device is linked.)
	expect(app:state("settings_pairing_join_open")).to_be(false)
end)

test("a code that isn't right says so, and the dialog stays", function()
	local app = open()
	app:command("settings_stub.refuse_next")
	app:click(`{PAGE} >> role:button "Link a device"`)
	app:frames(20)
	local dialog = `role:dialog "Type the other device's match code"`
	app:fill(`{dialog} >> "Match code"`, "000000")
	app:frames(10)
	app:click(`{dialog} >> role:button "Link device"`)
	app:frames(30)

	expect(shows(app, "That match code isn't right")).to_be(true)
	expect(app:state("settings_pairing_join_open")).to_be(true)
	expect(asked(app, "settings.engine:PairingJoin:000000")).to_be(true)
end)

test("a lost answer says the change may have gone through, not that the code was wrong", function()
	local app = open()
	-- (The relay took the request but its answer never came back.)
	app:set_state("settings_stub_refuse_word", "relay_answer_lost")
	app:command("settings_stub.refuse_next")
	app:click(`{PAGE} >> role:button "Link a device"`)
	app:frames(20)
	local dialog = `role:dialog "Type the other device's match code"`
	app:fill(`{dialog} >> "Match code"`, "472913")
	app:frames(10)
	app:click(`{dialog} >> role:button "Link device"`)
	app:frames(30)

	-- The pairing may have happened: saying "that code isn't right" would
	-- send the reader after a code that actually worked.
	expect(shows(app, "reached the relay")).to_be(true)
	expect(shows(app, "That match code isn't right")).to_be(false)
	expect(app:state("settings_pairing_join_open")).to_be(true)
end)

test("this device's name is renamed where it stands, and the relay is told", function()
	local app = open()
	-- Renamed in place: the field stands where the name was.
	app:click(`{PAGE} >> role:button "More for MacBook Pro"`)
	app:frames(10)
	app:click('role:menu >> role:button "Rename"')
	app:frames(10)
	expect(app:has(`{PAGE} >> "Name for MacBook Pro"`)).to_be(true)
	app:fill(`{PAGE} >> "Name for MacBook Pro"`, "Ada's Studio")
	app:key("Enter")
	app:frames(20)

	-- The relay keeps the name: it is what the group's other devices read.
	expect(asked(app, "settings.engine:PairingSetName:Ada's Studio")).to_be(true)
	expect(asked(app, "sessions.rename_device:mac:Ada's Studio")).to_be(true)
end)

test("a rename that is not wanted asks nothing", function()
	local app = open()
	app:click(`{PAGE} >> role:button "More for MacBook Pro"`)
	app:frames(10)
	app:click('role:menu >> role:button "Rename"')
	app:frames(10)
	app:fill(`{PAGE} >> "Name for MacBook Pro"`, "nope")
	app:key("Escape")
	app:frames(10)
	expect(app:has(`{PAGE} >> "Name for MacBook Pro"`)).to_be(false)
	expect(asked(app, "settings.engine:PairingSetName:nope")).to_be(false)
	expect(shows(app, "nope")).to_be(false)
end)

test("a device of the group is revoked, and leaves the group", function()
	local app = open()
	-- A peer of the group, which the engine's own list hasn't heard of.
	app:set_state("settings_pairing_peers", { { deviceId = "peer-1", name = "Test Peer", lastSeen = 1 } })
	app:frames(20)
	expect(app:has(`{PAGE} >> "Test Peer"`)).to_be(true)

	-- Its ⋯ says it leaves the group (not that it is merely taken off the
	-- list: the group's key is made afresh for those who stay).
	app:click(`{PAGE} >> role:button "More for Test Peer"`)
	app:frames(10)
	expect(app:has('role:menu >> role:button "Revoke pairing"')).to_be(true)
	app:click('role:menu >> role:button "Revoke pairing"')
	app:frames(20)
	local dialog = 'role:dialog "Revoke the pairing with “Test Peer”?"'
	expect(app:has(dialog)).to_be(true)
	app:click(`{dialog} >> role:button "Revoke pairing"`)
	app:frames(30)
	expect(asked(app, "settings.engine:PairingRevoke:peer-1")).to_be(true)
end)

test("the relay's state is said under its address, in no row of its own", function()
	local app = open()
	-- A relay answers there: said.
	expect(shows(app, "Connected — pairing and syncing work.")).to_be(true)
	-- (The old row of its own is gone: the mark beside the address says it.)
	expect(shows(app, "Connection")).to_be(false)
end)
