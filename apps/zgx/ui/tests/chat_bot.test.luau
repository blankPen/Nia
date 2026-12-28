-- A Bot's main chat shows the person-to-Bot conversation alone: ticket
-- traffic sits in the right panel's Issues tab now (tests/bot_issues).

local function open(): any
	local app = mount("chat_fixture.luau")
	app:resize(1000, 760)
	app:command("bot_main")
	app:frames(40)
	return app
end

test("Bot main chat hides worker reports, tool rows and the ticket list", function()
	local app = open()
	local tree = app:tree()
	expect(tree).to_contain("我已经安排好这两项工作。")
	expect(tree).to_contain("我会在 Issue 完成后汇总结果。")
	expect(tree).never.to_contain("Issue 回报")
	expect(tree).never.to_contain("bot_ticket_create")
	expect(tree).never.to_contain("read_chat")
	expect(tree).never.to_contain("send_message")
	expect(tree).never.to_contain("tickets opened")
	expect(tree).never.to_contain("tk-24 · 修复登录超时")
	expect(app:error()).to_be(nil)
end)
