-- A launch before the engine has answered: nobody is called signed out, in
-- the sidebar's foot, nor told they have no sessions, however long it takes;
-- the engine saying so is what shows it. On the shell in
-- ui/shell_fixture.luau, Settings' host calls answered by
-- ui/settings_stub.luau.

local SIDE = "#shell-sidebar"

local function open(command: string): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 1000)
	app:frames(30)
	app:command(command)
	app:frames(20)
	return app
end

local function shows(app: any, scope: string, text: string): boolean
	return app:tree(scope):find(text, 1, true) ~= nil
end

test("restoring: the sidebar's foot says no workspace of its own", function()
	local app = open("settings_stub.restoring")
	expect(shows(app, SIDE, "Local")).to_be(false)
end)

test("signed out, said by the engine: the sidebar's foot says Local", function()
	local app = open("settings_stub.signed_out")
	expect(shows(app, SIDE, "Local")).to_be(true)
end)

test("loading: the sidebar doesn't say there are no sessions", function()
	local app = open("fixture.sessions_loading")
	expect(app:has("#sidebar-empty")).to_be(false)
end)

test("answered with none: the sidebar says so", function()
	local app = open("fixture.no_sessions")
	expect(app:has("#sidebar-empty")).to_be(true)
end)
