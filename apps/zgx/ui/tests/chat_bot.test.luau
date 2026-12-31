-- A Bot's main chat shows the person-to-Bot conversation, with a quiet
-- ticket strip under it: the live workers behind the Bot, opening one in
-- the right panel without leaving the conversation.

local function open(): any
	local app = mount("chat_fixture.luau")
	app:resize(1000, 760)
	app:command("bot_main")
	app:frames(40)
	return app
end

local function completed(n: number)
	return {
		id = `tk-{n}`, botId = "bot-main", number = n, title = "Task",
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

test("Bot main chat hides issue receipts and shows status reminders as markers", function()
	local app = open()
	local tree = app:tree()
	expect(tree).to_contain("我已经安排好这两项工作。")
	expect(tree).to_contain("我会在 Issue 完成后汇总结果。")
	-- Receipts are machine-to-machine traffic: no marker, no placeholder,
	-- not even the receipt's own issue number or summary.
	expect(tree).never.to_contain("Issue receipt")
	expect(tree).never.to_contain("Issue 回执")
	expect(tree).never.to_contain("NIA-89")
	expect(tree).never.to_contain("旧回执记录")
	expect(tree).never.to_contain("历史回执摘要。")
	-- The other issue notices stay compact markers, not raw notice text
	-- rendered as a message from the person.
	expect(tree).to_contain("Issue progress")
	expect(tree).to_contain("Issue waiting")
	expect(tree).to_contain("需要确认口径。")
	expect(tree).to_contain("Issue blocked")
	expect(tree).to_contain("缺少基线分支。")
	expect(tree).to_contain("Issue failed")
	expect(tree).to_contain("worker 超时。")
	expect(tree).to_contain("NIA-90 · 旧记录清理")
	expect(tree).to_contain("NIA-91 · 补录说明")
	-- Delivery and exception receipts are quiet markers too, never a person's
	-- bubble with the raw notice text.
	expect(tree).to_contain("Issue alert")
	expect(tree).to_contain("PR 存在合并冲突")
	expect(tree).to_contain("Issue delivery")
	expect(tree).to_contain("PR CI 已通过")
	expect(tree).to_contain("Task report")
	expect(tree).to_contain("无异常。")
	-- A heartbeat leaves only a quiet tip with when it was triggered.
	expect(tree).to_contain("Heartbeat")
	expect(tree).to_contain("Triggered 2026-12-29 09:00")
	expect(tree).to_contain("NIA-24 已完成并合入；NIA-25 等待确认。")
	-- Other engine notices (channel failure, model switch) stay tips as well.
	expect(tree).to_contain("Channel delivery failed")
	expect(tree).to_contain("Notice")
	expect(tree).to_contain("原生前台模型")
	expect(tree).never.to_contain("Issue 回报")
	expect(tree).never.to_contain("[Issue 回报]")
	expect(tree).never.to_contain("[Issue 进展]")
	expect(tree).never.to_contain("[Issue 等待]")
	expect(tree).never.to_contain("[Issue 卡住]")
	expect(tree).never.to_contain("[Issue 失败]")
	expect(tree).never.to_contain("[Issue 异常]")
	expect(tree).never.to_contain("[Issue 交付]")
	expect(tree).never.to_contain("[后台任务回报]")
	expect(tree).never.to_contain("[Channel 投递失败]")
	expect(tree).never.to_contain("[心跳]")
	expect(tree).never.to_contain("[换脑]")
	expect(tree).never.to_contain("主会话交接")
	expect(tree).never.to_contain("这是 Bot 的定时巡检")
	expect(tree).never.to_contain("bot_heartbeat_submit")
	expect(tree).never.to_contain("建议：")
	expect(tree).never.to_contain("完整结果见")
	expect(tree).never.to_contain("github.com")
	expect(tree).never.to_contain("worker 会话")
	expect(tree).never.to_contain("bot_ticket_get")
	expect(tree).never.to_contain("bot_ticket_create")
	expect(tree).never.to_contain("read_chat")
	expect(tree).never.to_contain("send_message")
	expect(app:error()).to_be(nil)
end)

test("hiding a receipt is render-only: the stored message and ticket details stay", function()
	local app = open()
	local messages = app:state("chat.messages") :: any
	local stored = nil
	for _, message in messages do
		if message.id == "bot-report" then
			stored = message
		end
	end
	expect(stored).never.to_be(nil)
	expect(stored.role).to_be("user")
	expect(stored.text).to_contain("[Issue 回报] NIA-89 · 旧回执记录")
	expect(stored.text).to_contain("历史回执摘要。")
	-- The ticket strip and the Issues tab still know the Bot's issues.
	local stream = app:tree("#transcript")
	expect(stream).to_contain('button "Open NIA-24 · 修复登录超时"')
	expect(stream).to_contain("3 issues opened · 1 running")
	expect(app:error()).to_be(nil)
end)

test("the ticket strip lists live workers and opens one in the right panel", function()
	local app = open()
	local tree = app:tree()
	expect(tree).to_contain("3 issues opened · 1 running")
	-- The strip is a row inside the transcript's message stream (after the
	-- Bot's last message), not a fixed bar above the composer.
	local stream = app:tree("#transcript")
	expect(stream).to_contain('button "Open NIA-24 · 修复登录超时"')
	expect(stream).to_contain("3 issues opened · 1 running")
	local last_message = string.find(stream, "我会在 Issue 完成后汇总结果。")
	local strip_at = string.find(stream, 'button "Open NIA-24', 1, true)
	expect(last_message).never.to_be(nil)
	expect(strip_at).never.to_be(nil)
	expect(strip_at > last_message).to_be(true)
	expect(tree).to_contain("NIA-24 · 修复登录超时")
	expect(tree).to_contain("Worker is processing")
	expect(tree).to_contain("NIA-25 · 补 relay 单测")
	expect(tree).to_contain("Waiting for you")
	expect(tree).to_contain("NIA-26 · 整理发布说明")
	expect(tree).to_contain("Completed")
	app:click('role:button "Open NIA-24 · 修复登录超时"')
	app:frames(30)
	-- (The main page stays on the Bot's conversation; the worker opens beside it.)
	expect(app:state("shell_route_path")).to_be("/session/bot-home")
	local panel_open = app:state("shell_panel_open") :: any
	expect(panel_open["bot-home"]).to_be(true)
	local panel = (app:state("panel_sessions") :: any)["chat:bot-home"]
	expect(panel).never.to_be(nil)
	expect(#panel.tabs).to_be(1)
	expect(panel.tabs[1].kind).to_be("worker")
	expect(panel.tabs[1].chat).to_be("worker-24")
	expect(panel.tabs[1].title).to_be("NIA-24 · 修复登录超时")
	expect(panel.active).to_be(panel.tabs[1].id)

	-- Another worker gets its own tab and comes to the front.
	app:click('role:button "Open NIA-25 · 补 relay 单测"')
	app:frames(30)
	panel = (app:state("panel_sessions") :: any)["chat:bot-home"]
	expect(#panel.tabs).to_be(2)
	expect(panel.tabs[2].chat).to_be("worker-25")
	expect(panel.active).to_be(panel.tabs[2].id)

	-- Opening the first again brings its tab back instead of adding a second.
	app:click('role:button "Open NIA-24 · 修复登录超时"')
	app:frames(20)
	panel = (app:state("panel_sessions") :: any)["chat:bot-home"]
	expect(#panel.tabs).to_be(2)
	expect(panel.active).to_be(panel.tabs[1].id)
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
	expect(tree).to_contain("Showing 3 of 28 issues")
	expect(tree).to_contain("NIA-28 · Task")
	expect(tree).to_contain("NIA-26 · Task")
	expect(tree).to_contain("我会在 Issue 完成后汇总结果。")
	expect(app:error()).to_be(nil)
end)

test("Bot main chat drops archived workers from the rows and counts until restored", function()
	local app = open()
	local initial = app:state("sessions")

	archive(app, "worker-24")
	local tree = app:tree()
	expect(tree).to_contain('button "2 issues opened"')
	expect(tree).never.to_contain("NIA-24 ·")
	expect(tree).to_contain("NIA-25 · 补 relay 单测")
	expect(tree).to_contain("NIA-26 · 整理发布说明")

	archive(app, "worker-25", "worker-26")
	expect(app:tree()).never.to_contain("issues opened")
	expect(app:tree()).never.to_contain("Open NIA-")
	expect(app:tree()).to_contain("我会在 Issue 完成后汇总结果。")

	app:set_state("sessions", initial)
	app:frames(40)
	expect(app:tree()).to_contain("3 issues opened · 1 running")
	expect(app:tree()).to_contain("NIA-24 · 修复登录超时")
	expect(app:error()).to_be(nil)
end)

test("Bot main chat drops tickets archived in the Issues tab from the rows and counts until restored", function()
	local app = open()
	local original = app:state("bot_tickets")
	local function set_archived(...: string)
		local ids = { ... }
		local tickets = {}
		for _, ticket in original.tickets do
			local copy = table.clone(ticket)
			if table.find(ids, ticket.id) then
				copy.archived = true
			end
			table.insert(tickets, copy)
		end
		app:set_state("bot_tickets", { state = "ready", tickets = tickets })
		app:frames(40)
	end

	set_archived("NIA-26")
	local tree = app:tree()
	expect(tree).to_contain('button "2 issues opened · 1 running"')
	expect(tree).never.to_contain("NIA-26 ·")
	expect(tree).to_contain("NIA-24 · 修复登录超时")
	expect(tree).to_contain("NIA-25 · 补 relay 单测")

	set_archived("NIA-24", "NIA-25", "NIA-26")
	expect(app:tree()).never.to_contain("issues opened")
	expect(app:tree()).never.to_contain("Open NIA-")
	expect(app:tree()).to_contain("我会在 Issue 完成后汇总结果。")

	app:set_state("bot_tickets", original)
	app:frames(40)
	expect(app:tree()).to_contain("3 issues opened · 1 running")
	expect(app:tree()).to_contain("NIA-26 · 整理发布说明")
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
	expect(tree).to_contain("Showing 3 of 6 issues · 1 running")
	expect(tree).to_contain("NIA-24 · 修复登录超时")
	expect(tree).to_contain("NIA-25 · 补 relay 单测")
	expect(tree).to_contain("NIA-29 · Task")
	expect(tree).never.to_contain("NIA-28 · Task")

	archive(app, "worker-24")
	tree = app:tree()
	expect(tree).to_contain('button "Showing 3 of 5 issues"')
	expect(tree).never.to_contain("NIA-24 ·")
	expect(tree).to_contain("NIA-28 · Task")
	app:click('role:button "Open NIA-25 · 补 relay 单测"')
	app:frames(20)
	expect(app:state("shell_route_path")).to_be("/session/bot-home")
	local panel = (app:state("panel_sessions") :: any)["chat:bot-home"]
	expect(panel.active).never.to_be(nil)
	expect(panel.tabs[1].chat).to_be("worker-25")
	expect(app:error()).to_be(nil)
end)

test("the ticket strip scrolls with the message stream instead of fixing above the composer", function()
	local app = open()
	-- A long history above the Bot's last messages, so the stream scrolls.
	local list = {}
	for i = 1, 30 do
		table.insert(list, { id = `h{i}u`, role = "user", text = `Question number {i}` })
		table.insert(list, { id = `h{i}a`, role = "assistant", text = `Answer number {i}`, model = "Opus" })
	end
	for _, m in app:state("chat.messages") :: any do
		table.insert(list, m)
	end
	app:set_state("chat.messages", list)
	app:frames(40)
	expect(app:has('#transcript >> role:button "Open NIA-24 · 修复登录超时"')).to_be(true)

	app:scroll("#transcript", -100000)
	app:frames(40)
	expect(app:has('#transcript >> ~"Question number 1"')).to_be(true)
	expect(app:has('#transcript >> role:button "Open NIA-24 · 修复登录超时"')).to_be(false)
	expect(app:has('#transcript >> ~"我会在 Issue 完成后汇总结果。"')).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("a ticket awaiting PR review says so in the strip", function()
	local app = open()
	local tickets = {
		{ id = "tk-31", botId = "bot-main", number = 31, title = "PR 待审核", status = "waiting", needKind = "review", alias = "nia", workerChatId = "worker-31", updatedAt = "2026-12-26T10:00:00Z" },
	}
	app:set_state("bot_tickets", { state = "ready", tickets = tickets })
	app:frames(40)
	local tree = app:tree()
	expect(tree).to_contain("NIA-31 · PR 待审核")
	expect(tree).to_contain("Awaiting review")
	expect(tree).never.to_contain("Waiting for you")
	expect(app:error()).to_be(nil)
end)

test("Bot tickets without a worker chat stay listed without opening", function()
	local app = open()
	local tickets = {
		{ id = "tk-29", botId = "bot-main", number = 29, title = "等你回复但暂无 worker", status = "waiting", alias = "nia", workerChatId = "", updatedAt = "2026-12-21T12:03:00Z" },
		{ id = "tk-30", botId = "bot-main", number = 30, title = "等待调度", status = "todo", alias = "nia", updatedAt = "2026-12-21T12:04:00Z" },
		{ id = "tk-24", botId = "bot-main", number = 24, title = "修复登录超时", status = "running", alias = "nia", workerChatId = "worker-24", updatedAt = "2026-12-21T12:00:00Z" },
	}
	app:set_state("bot_tickets", { state = "ready", tickets = tickets })
	app:frames(40)
	local tree = app:tree()
	expect(tree).to_contain("NIA-29 · 等你回复但暂无 worker")
	expect(tree).to_contain("NIA-30 · 等待调度")
	expect(tree).to_contain("NIA-24 · 修复登录超时")
	expect(tree).never.to_contain('button "Open NIA-29')
	expect(tree).never.to_contain('button "Open NIA-30')
	expect(tree).to_contain('button "Open NIA-24 · 修复登录超时"')
	expect(app:error()).to_be(nil)
end)

test("a bare issue reference in a Bot main chat reply opens that issue's worker like a PR link", function()
	local app = open()
	-- The Bot's reply names two of its issues; both are links, not plain words.
	local transcript = app:tree("#transcript")
	expect(transcript).to_contain('link "NIA-24"')
	expect(transcript).to_contain('link "NIA-25"')
	-- (A reference inside a larger word stays plain.)
	expect(app:has('role:link "NIA-24A"')).to_be(false)
	app:click('#transcript >> role:link "NIA-24"')
	app:frames(30)
	expect(app:state("shell_route_path")).to_be("/session/bot-home")
	local panel = (app:state("panel_sessions") :: any)["chat:bot-home"]
	expect(panel).never.to_be(nil)
	expect(panel.tabs[1].kind).to_be("worker")
	expect(panel.tabs[1].chat).to_be("worker-24")
	expect(panel.tabs[1].title).to_be("NIA-24 · 修复登录超时")
	expect(panel.active).to_be(panel.tabs[1].id)
	-- The waiting one opens its own worker tab too.
	app:click('#transcript >> role:link "NIA-25"')
	app:frames(30)
	panel = (app:state("panel_sessions") :: any)["chat:bot-home"]
	expect(#panel.tabs).to_be(2)
	expect(panel.tabs[2].chat).to_be("worker-25")
	expect(panel.tabs[2].title).to_be("NIA-25 · 补 relay 单测")
	expect(app:error()).to_be(nil)
end)

test("a failed tool call leaves a visible marker with action, reason and next step", function()
	local app = mount("chat_fixture.luau")
	app:resize(1000, 760)
	app:command("bot_tool_failure")
	app:frames(40)
	local tree = app:tree()
	-- The Bot's vague reply is still there; beside it is the engine's marker.
	expect(tree).to_contain("抱歉，刚才那一下我没接住")
	expect(tree).to_contain("Tool call failed")
	expect(tree).to_contain("新建 Issue「把主会话工具调用失败做成工单」")
	expect(tree).to_contain("原因：request 必须逐字引用本轮用户原话")
	expect(tree).to_contain("下一步：把你的要求按原话完整重发一次")
	-- Raw notice prefix and internal tool names never reach the transcript.
	expect(tree).never.to_contain("[工具调用失败]")
	expect(tree).never.to_contain("bot_ticket_create")
	expect(app:error()).to_be(nil)
end)

test("a scheduled-task result tip is a quiet marker with the task name and trigger time", function()
	local app = open()
	app:command("bot_scheduled_result")
	app:frames(40)
	local tree = app:tree()
	expect(tree).to_contain("Scheduled task")
	expect(tree).to_contain("依赖巡检 · Triggered 2026-12-30 09:00")
	expect(tree).to_contain("已完成：所有依赖均在最新稳定版。")
	-- Never the raw notice prefix or a person's bubble.
	expect(tree).never.to_contain("[定时任务回报]")
	expect(app:error()).to_be(nil)
end)
