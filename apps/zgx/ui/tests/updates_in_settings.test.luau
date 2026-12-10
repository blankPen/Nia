-- The update button, where it lives now: in Settings, under About & updates,
-- not on the top bar. (Its list, what each row can do: tests/
-- updates_button.test.luau.) On the shell in ui/shell_fixture.luau, with
-- Settings' host calls answered by ui/settings_stub.luau.

local NAV = "#settings-nav"

local function row(device: string, name: string, harness: string): any
	return {
		id = `{device}:{harness}`,
		device = device,
		device_name = device,
		here = device == "here",
		connected = true,
		kind = "agent",
		harness = harness,
		name = name,
		mark = "claude",
		phase = "available",
		installed = "1.0",
		latest = "1.1",
		action = "update",
		active = false,
	}
end

local function shell(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	return app
end

local function about(): any
	local app = shell()
	app:command("settings_stub.sign_in")
	app:command("shell.settings")
	app:frames(20)
	app:click(`{NAV} >> role:tab "About & updates"`)
	app:frames(30)
	return app
end

test("the top bar has no update button, whatever there is to update", function()
	local app = shell()
	app:set_state("updates", { rows = { row("here", "Claude Code", "claude-code") } })
	app:frames(20)
	expect(app:has("#updates-button")).to_be(false)
end)

test("About & updates says so when there's nothing to update", function()
	local app = about()
	app:set_state("updates", { rows = {} })
	app:frames(20)
	expect(app:has('"Agents and devices"')).to_be(true)
	expect(app:has('"Up to date"')).to_be(true)
	expect(app:has("#updates-button")).to_be(false)
end)

test("About & updates lists what's there to update, and can do it", function()
	local app = about()
	app:set_state("updates", {
		rows = { row("here", "Claude Code", "claude-code"), row("metal", "Codex", "codex") },
	})
	app:frames(20)
	expect(app:has("#updates-button")).to_be(true)
	app:click("#updates-button")
	app:frames(10)
	expect(app:has('role:button "Update · Claude Code"')).to_be(true)
	expect(app:has('role:button "Update · Codex"')).to_be(true)
end)
