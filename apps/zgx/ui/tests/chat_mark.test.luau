-- A selection's Mark (NIA-92): the bar offers Quote and Mark, Mark opens a
-- comment bubble by the selection, Send posts a mark card (role "mark") and
-- sends the passage and comment to the Bot, and marks stack in a chat. On
-- ui/chat_fixture.luau.

local function open(): any
	local app = mount("chat_fixture.luau")
	app:resize(1000, 800)
	app:frames(30)
	app:command("mark_thread")
	app:frames(30)
	return app
end

test("a selection's bar offers Quote and Mark", function()
	local app = open()
	app:command("mark_bar")
	app:frames(30)
	expect(app:has("#transcript-quote")).to_be(true)
	expect(app:has("#transcript-mark")).to_be(true)
	expect(app:tree("#transcript-quote")).to_contain("Quote")
	expect(app:tree("#transcript-mark")).to_contain("Mark")
end)

test("Mark opens the comment bubble by the selection, and Send posts the card to the Bot", function()
	local app = open()
	app:command("mark_bar")
	app:frames(30)
	app:click("#transcript-mark")
	app:frames(30)
	expect(app:has("#mark-bubble")).to_be(true)
	app:command("mark_typed")
	app:frames(20)
	app:click("#mark-send")
	app:frames(40)
	expect(app:has("#mark-bubble")).to_be(false)
	local tree = app:tree("#transcript")
	expect(app:count(".mark-card")).to_be(1)
	expect(tree).to_contain("先把退避的初始间隔和最大间隔写成配置项")
	expect(tree).to_contain("别一边 1 秒一边 2 秒")
	local calls = app:state("calls") :: string
	expect(string.find(calls, "send:s2:Comments on passages of this conversation:", 1, true) ~= nil).to_be(true)
	expect(string.find(calls, "quoted:", 1, true) ~= nil).to_be(true)
	expect(string.find(calls, "同意，但默认值要和 relay 的当前配置对齐", 1, true) ~= nil).to_be(true)
	-- A mark is its own row (role mark), never a second person's bubble.
	expect(app:count(".message-mark")).to_be(1)
	expect(app:count(".message-user")).to_be(1)
end)

test("several marks stay in the conversation, each its own card", function()
	local app = open()
	app:command("mark_rows")
	app:frames(30)
	expect(app:count(".mark-card")).to_be(2)
	local tree = app:tree("#transcript")
	expect(tree).to_contain("断线期间用户还在输入怎么办")
	expect(tree).to_contain("别一边 1 秒一边 2 秒")
	-- Each says which passage it is about, and can go back to it.
	expect(tree).to_contain("Locate")
end)
