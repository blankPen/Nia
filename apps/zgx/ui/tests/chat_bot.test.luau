-- Bot main chats show the person-to-Bot conversation and a compact ticket tree.

local function open(): any
	local app = mount("chat_fixture.luau")
	app:resize(1000, 760)
	app:command("bot_main")
	app:frames(40)
	return app
end

local function completed(n: number)
	return {
		id = `NIA-{n}`, botId = "bot-main", number = n, title = "Task",
		status = "done", workerChatId = `worker-{n}`,
	}
end

local function archive(app: any, ...: string)
	local ids = { ... }
	local now = table.clone(app:state("sessions"))
	local chats, archived = {}, table.clone(now.archived)
	for _, chat in now.chats do
		table.insert(if table.find(ids, chat.id) then archived else chats, chat)
	end
	now.chats, now.archived = chats, archived
	app:set_state("sessions", now)
	app:frames(40)
end

test("Bot main chat hides worker reports and tool rows", function()
	local app = open()
	local tree = app:tree()
	expect(tree).to_contain("我已经安排好这两项工作。")
	expect(tree).to_contain("我会在工单完成后汇总结果。")
	expect(tree).never.to_contain("工单回报")
	expect(tree).never.to_contain("bot_ticket_create")
	expect(tree).never.to_contain("read_chat")
	expect(tree).never.to_contain("send_message")
	expect(app:error()).to_be(nil)
end)

test("Bot main chat groups tickets and opens a worker chat", function()
	local app = open()
	expect(app:tree()).to_contain("3 tickets opened · 1 running")
	expect(app:tree()).to_contain("NIA-24 · 修复登录超时")
	expect(app:tree()).to_contain("Worker is processing")
	expect(app:tree()).to_contain("NIA-25 · 补 relay 单测")
	expect(app:tree()).to_contain("Waiting for you")
	expect(app:tree()).to_contain("NIA-26 · 整理发布说明")
	expect(app:tree()).to_contain("Completed")
	app:click('role:button "Open NIA-24 · 修复登录超时"')
	app:frames(20)
	expect(app:state("shell_route_path")).to_be("/session/worker-24")
	expect(app:error()).to_be(nil)
end)

test("Bot main chat keeps the conversation visible with 28 tickets", function()
	local app = open()
	app:resize(800, 600)
	local tickets = {}
	for n = 28, 1, -1 do
		table.insert(tickets, completed(n))
	end
	app:set_state("bot_tickets", { state = "ready", tickets = tickets })
	app:frames(40)
	local tree = app:tree()
	local _, shown = tree:gsub('button "Open NIA%-', "")
	expect(shown).to_be(3)
	expect(tree).to_contain("Showing 3 of 28 tickets")
	expect(tree).to_contain("NIA-28 · Task")
	expect(tree).to_contain("NIA-26 · Task")
	expect(tree).to_contain("我会在工单完成后汇总结果。")
	expect(app:error()).to_be(nil)
end)

test("Bot main chat drops archived workers from the rows and counts until restored", function()
	local app = open()
	local initial = app:state("sessions")

	archive(app, "worker-24")
	local tree = app:tree()
	expect(tree).to_contain('button "2 tickets opened"')
	expect(tree).never.to_contain("NIA-24 ·")
	expect(tree).to_contain("NIA-25 · 补 relay 单测")
	expect(tree).to_contain("NIA-26 · 整理发布说明")

	archive(app, "worker-25", "worker-26")
	expect(app:tree()).never.to_contain("tickets opened")
	expect(app:tree()).never.to_contain("Open NIA-")
	expect(app:tree()).to_contain("我会在工单完成后汇总结果。")

	app:set_state("sessions", initial)
	app:frames(40)
	expect(app:tree()).to_contain("3 tickets opened · 1 running")
	expect(app:tree()).to_contain("NIA-24 · 修复登录超时")
	expect(app:error()).to_be(nil)
end)

test("Bot main chat keeps working and waiting tickets ahead of recent completions", function()
	local app = open()
	local tickets = table.clone(app:state("bot_tickets").tickets)
	for n = 27, 29 do
		table.insert(tickets, 1, completed(n))
	end
	app:set_state("bot_tickets", { state = "ready", tickets = tickets })
	app:frames(40)
	local tree = app:tree()
	expect(tree).to_contain("Showing 3 of 6 tickets · 1 running")
	expect(tree).to_contain("NIA-24 · 修复登录超时")
	expect(tree).to_contain("NIA-25 · 补 relay 单测")
	expect(tree).to_contain("NIA-29 · Task")
	expect(tree).never.to_contain("NIA-28 · Task")

	archive(app, "worker-24")
	tree = app:tree()
	expect(tree).to_contain('button "Showing 3 of 5 tickets"')
	expect(tree).never.to_contain("NIA-24 ·")
	expect(tree).to_contain("NIA-28 · Task")
	app:click('role:button "Open NIA-25 · 补 relay 单测"')
	app:frames(20)
	expect(app:state("shell_route_path")).to_be("/session/worker-25")
	expect(app:error()).to_be(nil)
end)

test("Bot tickets without a worker chat stay listed without opening", function()
	local app = open()
	local tickets = {
		{ id = "NIA-29", botId = "bot-main", number = 29, title = "等你回复但暂无 worker", status = "waiting", alias = "nia", workerChatId = "", updatedAt = "2026-12-21T12:03:00Z" },
		{ id = "NIA-30", botId = "bot-main", number = 30, title = "等待调度", status = "todo", alias = "nia", updatedAt = "2026-12-21T12:04:00Z" },
		{ id = "NIA-24", botId = "bot-main", number = 24, title = "修复登录超时", status = "running", alias = "nia", workerChatId = "worker-24", updatedAt = "2026-12-21T12:00:00Z" },
	}
	app:set_state("bot_tickets", { state = "ready", tickets = tickets })
	app:frames(40)
	local tree = app:tree()
	expect(tree).to_contain("NIA-29 · 等你回复但暂无 worker")
	expect(tree).to_contain("NIA-30 · 等待调度")
	expect(tree).never.to_contain('button "Open NIA-29')
	expect(tree).never.to_contain('button "Open NIA-30')
	-- An empty session id is never a session to navigate to: the Bot chat stays open.
	app:command("open_empty_session")
	app:frames(60)
	expect(app:state("shell_route_path")).to_be("/session/bot-home")
	expect(app:has("#chat-session-loading")).to_be(false)
	expect(app:has("#transcript")).to_be(true)
	expect(app:tree()).to_contain("我已经安排好这两项工作。")
	expect(app:error()).to_be(nil)
end)

test("Bot ticket group folds without changing the conversation", function()
	local app = open()
	app:click('role:button "3 tickets opened · 1 running"')
	app:frames(20)
	expect(app:tree()).never.to_contain("NIA-24 · 修复登录超时")
	expect(app:tree()).to_contain("我已经安排好这两项工作。")
	expect(app:error()).to_be(nil)
end)

test("Bot main chat pins tickets between the transcript and composer", function()
	local app = open()
	local function check_position()
		local tree = app:tree()
		local function edges(label: string): (number, number)
			for line in tree:gmatch("[^\n]+") do
				if line:find(label, 1, true) then
					local y, h = line:match(" %-?%d+,(%-?%d+) %d+x(%d+)")
					local top = assert(tonumber(y))
					return top, top + assert(tonumber(h))
				end
			end
			error(`missing {label}`)
		end
		local _, bottom = edges("#transcript")
		local top = edges("3 tickets opened · 1 running")
		local _, last = edges("Open NIA-26")
		local dock = edges("#chat-composer")
		assert(bottom <= top and last <= dock and dock - last < 16, `list {bottom}, tickets {top}–{last}, composer {dock}`)
	end
	check_position()
	app:resize(800, 600)
	app:frames(40)
	check_position()
	expect(app:error()).to_be(nil)
end)
