-- A selection's Mark (NIA-92): the bar offers Quote and Mark, Mark opens a
-- comment bubble by the selection, Send puts the mark on the composer's
-- strip as a chip (any number of them), and sending the message carries
-- them all to the Bot in one block; the sent message shows them as chips
-- above its bubble, as a quote shows on a message. On ui/chat_fixture.luau.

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

test("Mark opens the comment bubble by the selection, and Send puts it on the composer to go with the message", function()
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
	-- Nothing is sent yet: the mark waits on the composer's strip as a chip.
	local cargo = app:state("chat.composer.cargo") or {}
	expect(#cargo).to_be(1)
	expect(cargo[1].kind).to_be("mark")
	expect(cargo[1].mark.text).to_be("先把退避的初始间隔和最大间隔写成配置项，然后让 transport 层在重连失败时按指数退避重试。")
	expect(cargo[1].mark.comment).to_be("同意，但默认值要和 relay 的当前配置对齐，别一边 1 秒一边 2 秒。")
	local calls = app:state("calls") :: string
	expect(string.find(calls, "send:", 1, true)).to_be(nil)
	-- A second mark joins the first.
	app:command("mark_bar")
	app:frames(30)
	app:click("#transcript-mark")
	app:frames(30)
	app:set_state("ds.mark.draft", "这个默认值从哪来？")
	app:frames(20)
	app:click("#mark-send")
	app:frames(40)
	cargo = app:state("chat.composer.cargo") or {}
	expect(#cargo).to_be(2)
	expect(cargo[2].kind).to_be("mark")
	expect(cargo[2].mark.comment).to_be("这个默认值从哪来？")
	expect(app:state("chat.composer.text") or "").to_be("")
	-- Sent with the next message: both marks in one block after the words.
	app:type("role:textbox", "看下这两个问题")
	app:key("Enter")
	app:frames(40)
	calls = app:state("calls") :: string
	expect(string.find(calls, "send:s2:看下这两个问题\n\nComments on passages of this conversation:", 1, true) ~= nil).to_be(true)
	expect(string.find(calls, "quoted:", 1, true) ~= nil).to_be(true)
	expect(string.find(calls, "同意，但默认值要和 relay 的当前配置对齐", 1, true) ~= nil).to_be(true)
	expect(string.find(calls, "这个默认值从哪来？", 1, true) ~= nil).to_be(true)
	expect(#(app:state("chat.composer.cargo") or {})).to_be(0)
	-- Above the person's message, the marks as chips (as quotes show on a
	-- sent message), the bubble after them.
	local tree = app:tree("#transcript")
	expect(app:count(".mark-chip")).to_be(2)
	expect(app:count(".mark-card")).to_be(0)
	expect(app:count(".message-mark")).to_be(0)
	expect(tree).to_contain("先把退避的初始间隔和最大间隔写成配置项")
	expect(tree).to_contain("别一边 1 秒一边 2 秒")
	local mark_at = string.find(tree, "先把退避的初始间隔", 1, true)
	local bubble_at = string.find(tree, "看下这两个问题", 1, true)
	expect(mark_at ~= nil and bubble_at ~= nil and mark_at < bubble_at).to_be(true)
end)

test("several marks stay in the conversation, each its own chip", function()
	local app = open()
	app:command("mark_rows")
	app:frames(30)
	expect(app:count(".mark-chip")).to_be(2)
	expect(app:count(".mark-card")).to_be(0)
	local tree = app:tree("#transcript")
	expect(tree).to_contain("断线期间用户还在输入怎么办")
	expect(tree).to_contain("别一边 1 秒一边 2 秒")
end)
