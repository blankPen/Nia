-- An engine older than the one on disk: started again at once when it's
-- this app's and idle; offered ("Restart to update") when it's this app's
-- and busy; only noted when someone else started it. On the chip in
-- ui/engine_update_fixture.luau.

local function eventually(app: any, ok: () -> boolean, ms: number?): boolean
	local tries = math.ceil((ms or 15000) / 50)
	for _ = 1, tries do
		if ok() then
			return true
		end
		app:wait('"never shown, only waited past"', { timeout_ms = 50 })
	end
	return ok()
end

local function open(): any
	local app = mount("engine_update_fixture.luau")
	app:frames(10)
	expect(app:error()).to_be_nil()
	return app
end

test("current: nothing shown, nothing restarted", function()
	local app = open()
	app:set_state("engine.update", { stale = false, ours = true })
	app:frames(10)
	expect(app:has("#engine-update")).to_be(false)
	expect(app:state("test_engine_restarts")).to_be(0)
end)

test("stale, this app's and idle: started again at once, nothing shown", function()
	local app = open()
	app:set_state("engine.update", { stale = true, ours = true })
	expect(eventually(app, function(): boolean
		return app:state("test_engine_restarts") == 1
	end)).to_be(true)
	app:frames(10)
	expect(app:has("#engine-update")).to_be(false)
end)

test("stale, this app's and busy: offered, restarted only when asked", function()
	local app = open()
	app:set_state("test_engine_chats", { { id = "c1", title = "Working", device = "mac", status = "working", updated = 1, created = 1 } })
	app:frames(5)
	app:set_state("engine.update", { stale = true, ours = true })
	expect(app:wait('role:button "Restart to update"', { timeout_ms = 15000 })).to_be(true)
	expect(app:state("test_engine_restarts")).to_be(0)
	app:click('role:button "Restart to update"')
	expect(eventually(app, function(): boolean
		return app:state("test_engine_restarts") == 1
	end)).to_be(true)
end)

test("stale, someone else's: noted, never restarted", function()
	local app = open()
	app:set_state("engine.update", { stale = true, ours = false })
	expect(app:wait('"Engine out of date"', { timeout_ms = 15000 })).to_be(true)
	app:click("#engine-update")
	app:frames(10)
	expect(app:state("test_engine_restarts")).to_be(0)
end)

-- The beta's check: an engine that doesn't serve this interface (the stable
-- app's, from before the beta) is started again into the bundle's at once
-- when idle, as a stale one of this app's is; one that still can't, once
-- restarted, says Nia needs a newer engine and leads to About & updates.
test("an engine too old for this interface: restarted, then the way back to Stable", function()
	local app = open()
	app:set_state("engine.interface", { supported = false })
	expect(eventually(app, function(): boolean
		return app:state("test_engine_restarts") == 1
	end)).to_be(true)
	expect(app:wait('role:button "This Nia needs a newer engine"', { timeout_ms = 15000 })).to_be(true)
	expect(app:state("test_engine_restarts")).to_be(1)
	-- A newer engine serves it: nothing shown.
	app:set_state("engine.interface", { supported = true })
	app:frames(10)
	expect(app:has("#engine-update")).to_be(false)
end)

-- No engine at all, and none coming (src/engine_update.rs says why in
-- `engine.problem`): the reason is shown, so the app is not a mute
-- window.
test("no engine, and none coming: the reason is said", function()
	local app = open()
	app:set_state("engine.problem", { problem = "no_engine" })
	expect(app:wait('role:status >> ~"Nia has no engine to start."', { timeout_ms = 15000 })).to_be(true)
	expect(app:has("#engine-problem")).to_be(true)
	-- An engine again: the reason goes.
	app:set_state("engine.problem", { problem = nil })
	app:frames(10)
	expect(app:has("#engine-problem")).to_be(false)
end)
