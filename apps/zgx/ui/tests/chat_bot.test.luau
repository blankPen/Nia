-- Bot main chats show the person-to-Bot conversation and a compact ticket tree.

local function open(): any
	local app = mount("chat_fixture.luau")
	app:resize(1000, 760)
	app:command("bot_main")
	app:frames(40)
	return app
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
	expect(app:tree()).to_contain("tk-24 · 修复登录超时")
	expect(app:tree()).to_contain("Worker is processing")
	expect(app:tree()).to_contain("tk-25 · 补 relay 单测")
	expect(app:tree()).to_contain("Waiting for you")
	expect(app:tree()).to_contain("tk-26 · 整理发布说明")
	expect(app:tree()).to_contain("Completed")
	app:click('role:button "Open tk-24 · 修复登录超时"')
	app:frames(20)
	expect(app:state("shell_route_path")).to_be("/session/worker-24")
	expect(app:error()).to_be(nil)
end)

test("Bot ticket group folds without changing the conversation", function()
	local app = open()
	app:click('role:button "3 tickets opened · 1 running"')
	app:frames(20)
	expect(app:tree()).never.to_contain("tk-24 · 修复登录超时")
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
		local _, last = edges("Open tk-26")
		local dock = edges("#chat-composer")
		assert(bottom <= top and last <= dock and dock - last < 16, `list {bottom}, tickets {top}–{last}, composer {dock}`)
	end
	check_position()
	app:resize(800, 600)
	app:frames(40)
	check_position()
	expect(app:error()).to_be(nil)
end)
