-- Setup's order, run inside a mounted app (the test VM has `ui` only
-- there): the scenarios of tests/onboarding_order.test.luau, and what
-- failed, one line each, in #result ("ok" when nothing did). Here, beside
-- app.luau, as a mounted script loads modules from its own directory down.
require("@app/test_english")

local state = require("@screens/onboarding/state")
local actions = require("@screens/onboarding/actions")

local failures: { string } = {}
local current = ""

local function same(a: any, b: any): boolean
	if type(a) ~= "table" or type(b) ~= "table" then
		return a == b
	end
	if #a ~= #b then
		return false
	end
	for i = 1, #a do
		if a[i] ~= b[i] then
			return false
		end
	end
	return true
end

local function show(v: any): string
	if type(v) == "table" then
		return "{" .. table.concat(v, ", ") .. "}"
	end
	return tostring(v)
end

local function expect(actual: any)
	local function check(wanted: any)
		if not same(actual, wanted) then
			table.insert(failures, `{current}: got {show(actual)}, wanted {show(wanted)}`)
		end
	end
	return { to_be = check, to_equal = check }
end

local function test(name: string, body: () -> ())
	current = name
	local ok, err = pcall(body)
	if not ok then
		table.insert(failures, `{name}: {err}`)
	end
end

type Run = {
	path: string,
	passed: { string }?,
}

-- A run, as `paired` (or `skip_sign_in`) leaves it.
local function run(r: Run): string
	state.path:set(r.path :: any)
	local done: { [string]: boolean } = {}
	for _, id in r.passed or {} do
		done[id] = true
	end
	state.device_done:set(done)
	state.step:set("signin")
	actions.start_run()
	return state.step:peek()
end

-- Every step Continue visits from `from` up to done.
local function forward(from: string): { string }
	state.step:set(from :: any)
	local seen = { from }
	for _ = 1, 12 do
		if state.step:peek() == "done" then
			break
		end
		actions.next()
		table.insert(seen, state.step:peek())
	end
	return seen
end

-- Every step Back visits from `from` until it stops.
local function backward(from: string): { string }
	state.step:set(from :: any)
	local seen = { from }
	for _ = 1, 12 do
		local before = state.step:peek()
		actions.back()
		if state.step:peek() == before then
			break
		end
		table.insert(seen, state.step:peek())
	end
	return seen
end

test("a new device opens on the look and goes through every step", function()
	expect(run { path = "signed_in" }).to_be("appearance")
	expect(forward("appearance")).to_equal({ "appearance", "projects", "providers", "done" })
end)

test("a device in a group goes back to the look, never to Pair", function()
	run { path = "signed_in" }
	expect(backward("done")).to_equal({ "done", "providers", "projects", "appearance" })
end)

test("without a group goes back to Pair as well", function()
	run { path = "skipped" }
	expect(forward("appearance")).to_equal({ "appearance", "projects", "providers", "done" })
	expect(backward("done")).to_equal({ "done", "providers", "projects", "appearance", "signin" })
end)

test("a returning device opens on its first page left, and Continue goes through every step from there", function()
	local first = run {
		path = "signed_in",
		passed = { "appearance" },
	}
	expect(first).to_be("projects")
	expect(backward("projects")).to_equal({ "projects", "appearance" })
	expect(forward("appearance")).to_equal({ "appearance", "projects", "providers", "done" })
end)

test("a page finished on this computer counts at the start too", function()
	state.path:set("signed_in")
	state.device_done:set({ appearance = true })
	state.step:set("signin")
	actions.start_run()
	expect(state.step:peek()).to_be("projects")
end)

test("a device that finished every page opens on done, and Back still works", function()
	state.path:set("signed_in")
	state.device_done:set({ appearance = true, projects = true, providers = true })
	state.step:set("signin")
	actions.start_run()
	expect(state.step:peek()).to_be("done")
	expect(backward("done")).to_equal({ "done", "providers", "projects", "appearance" })
end)

test("the dots count every step and never move", function()
	run { path = "signed_in" }
	local _, all = state.position("appearance")
	expect(all).to_be(4)
	local n, count = state.position("providers")
	expect(count).to_be(4)
	expect(n).to_be(3)
	local last = state.position("done")
	expect(last).to_be(4)
end)

return ui.text {
	id = "result",
	if #failures == 0 then "ok" else table.concat(failures, "\n"),
}
