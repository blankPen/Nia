-- The Bots screens (ui/screens/bots, ui/bots_fixture.luau): the list with
-- each Bot's persona and counts, the board's tickets by state, and the
-- inbox of what waits on a person — each a tab, each its own route.

local function open(tab: string?): any
	local app = mount("bots_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	if tab then
		app:click(`role:button "{tab}"`)
		app:frames(20)
	end
	return app
end

test("bots: the list shows a Bot with its persona", function()
	local app = open()
	expect(app:tree()).to_contain("Repo keeper")
	expect(app:tree()).to_contain("Keeps the relay's tests green.")
	expect(app:tree()).to_contain("New Bot")
end)

test("bots: the board groups its tickets by state", function()
	local app = open("Board")
	local tree = app:tree()
	expect(tree).to_contain("Running")
	expect(tree).to_contain("Waiting on you")
	expect(tree).to_contain("把登录超时改成 30 秒")
	expect(tree).to_contain("补一条 relay 的单测")
end)

test("bots: the inbox says what a worker waits for", function()
	local app = open("Inbox")
	expect(app:tree()).to_contain("用 node --test 还是 vitest？")
	expect(app:tree()).to_contain("Question")
end)

test("bots: a remote ticket's Retry and Cancel name the device that owns it", function()
	local app = open("Board")
	app:set_state("bot_tickets", {
		state = "ready",
		tickets = {
			{
				id = "NIA-9",
				botId = "bot_01",
				number = 9,
				title = "别的设备上的工单",
				status = "waiting",
				alias = "nia",
				deviceId = "dev-other",
				updatedAt = "2026-12-09T12:02:00Z",
			},
		},
	} :: any)
	app:frames(20)
	expect(app:has('role:button "Retry"')).to_be(true)
	app:click('role:button "Retry"')
	app:frames(10)
	local last = app:state("bots.last") :: any
	expect(last.method).to_be("RetryTicket")
	expect(last.params.ticketId).to_be("NIA-9")
	expect(last.params.targetDeviceId).to_be("dev-other")
	app:click('role:button "Cancel"')
	app:frames(10)
	last = app:state("bots.last")
	expect(last.method).to_be("CancelTicket")
	expect(last.params.ticketId).to_be("NIA-9")
	expect(last.params.targetDeviceId).to_be("dev-other")
end)
