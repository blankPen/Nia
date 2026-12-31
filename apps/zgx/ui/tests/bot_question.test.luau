-- A Bot main chat's interactive question card: the Bot's `[提问]` notice
-- (structured AskQuestion in a hidden marker) is drawn as clickable options;
-- picking sends the option's label as the person's own message, which the
-- card projects back as its "selected" terminal state. A typed reply closes
-- the card ("expired") without blocking the conversation, and a newer
-- question supersedes an older one. No second ledger: the chat document's
-- messages are the only record.

local function occurrences(hay: string, part: string): number
	local n, at = 0, 1
	while true do
		local i = string.find(hay, part, at, true)
		if not i then
			return n
		end
		n += 1
		at = i + #part
	end
end

local function open(command: string): any
	local app = mount("chat_fixture.luau")
	app:resize(1000, 760)
	app:command(command)
	app:frames(40)
	return app
end

test("A pending question card draws its options and a pick sends that label once", function()
	local app = open("bot_question")
	local tree = app:tree("#transcript")
	expect(tree).to_contain("PR #231 检查全过，要合并吗？")
	expect(tree).to_contain("合并确认")
	expect(tree).to_contain("Question")
	expect(tree).to_contain("合并 PR")
	expect(tree).to_contain("合并 PR #231 到 main")
	expect(tree).to_contain("先不合并")
	expect(tree).to_contain("保持分支与 PR 不动")
	expect(tree).to_contain("Click an option to answer")
	-- The structured marker and the raw notice never show as words.
	expect(tree).never.to_contain("nia-question")
	expect(tree).never.to_contain("[提问]")
	expect(app:has('#transcript >> role:radio "合并 PR"')).to_be(true)
	-- A second press before the message lands must not send a second answer.
	app:click('#transcript >> role:radio "合并 PR"')
	app:click('#transcript >> role:radio "合并 PR"')
	app:frames(20)
	expect(occurrences(app:state("calls") :: string, "send:bot-question-home:合并 PR")).to_be(1)
	local after = app:tree("#transcript")
	expect(after).to_contain("Selected")
	expect(after).to_contain("Answered: 合并 PR")
	expect(after).never.to_contain("Click an option to answer")
	-- The conversation goes on: the composer is still there.
	expect(app:has("#chat-composer >> role:textbox")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("A question allowing a custom answer sends the typed words as the reply", function()
	local app = open("bot_question")
	app:fill('#transcript >> role:textbox "Other…"', "Wait for CI to pass first")
	app:frames(10)
	app:click('#transcript >> role:button "Send"')
	app:frames(20)
	expect(occurrences(app:state("calls") :: string, "send:bot-question-home:其他：Wait for CI to pass first")).to_be(1)
	local after = app:tree("#transcript")
	expect(after).to_contain("Selected")
	expect(after).to_contain("Other: Wait for CI to pass first")
	expect(app:error()).to_be(nil)
end)

test("A multi-select question waits for Submit and sends every picked label", function()
	local app = open("bot_question_multi")
	expect(app:has('#transcript >> role:checkbox "补单测"')).to_be(true)
	expect(app:has('#transcript >> role:checkbox "补文档"')).to_be(true)
	-- No custom field when the question did not allow one.
	expect(app:has('#transcript >> role:textbox')).to_be(false)
	app:click('#transcript >> role:checkbox "补单测"')
	app:click('#transcript >> role:checkbox "补文档"')
	app:frames(10)
	expect(app:state("calls") :: string).never.to_contain("send:bot-question-multi-home")
	app:click('#transcript >> role:button "Submit"')
	app:frames(20)
	expect(occurrences(app:state("calls") :: string, "send:bot-question-multi-home:补单测、补文档")).to_be(1)
	local after = app:tree("#transcript")
	expect(after).to_contain("Selected")
	expect(after).to_contain("Answered: 补单测、补文档")
	expect(app:error()).to_be(nil)
end)

test("A typed reply closes the card without blocking the conversation", function()
	local app = open("bot_question_typed")
	local tree = app:tree("#transcript")
	expect(tree).to_contain("Expired")
	expect(tree).to_contain("You replied directly — this question is closed.")
	expect(tree).never.to_contain("Click an option to answer")
	expect(app:has('#transcript >> role:textbox "Other…"')).to_be(false)
	-- Nothing to press: the conversation and its composer stay usable.
	expect(app:has("#chat-composer >> role:textbox")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("A newer question supersedes the one before it", function()
	local app = open("bot_question_superseded")
	local tree = app:tree("#transcript")
	expect(tree).to_contain("Replaced by a newer question.")
	expect(tree).to_contain("发布确认")
	expect(tree).to_contain("发布补丁版")
	expect(tree).to_contain("Question")
	expect(tree).to_contain("Expired")
	-- The older card's options are closed; the newer one still answers.
	app:click('#transcript >> role:radio "发布补丁版"')
	app:frames(20)
	expect(occurrences(app:state("calls") :: string, "send:bot-question-superseded-home:发布补丁版")).to_be(1)
	local after = app:tree("#transcript")
	expect(after).to_contain("Answered: 发布补丁版")
	expect(after).to_contain("Replaced by a newer question.")
	expect(app:error()).to_be(nil)
end)

test("An answered question stays selected after the page is rebuilt from the stored chat", function()
	local app = open("bot_question_selected")
	expect(app:tree("#transcript")).to_contain("Answered: 合并 PR")
	-- The stored message is still the engine's raw notice: the card and its
	-- state are a projection, nothing else was written.
	local stored = nil
	for _, message in app:state("chat.messages") :: any do
		if message.id == "bot-question-s-merge" then
			stored = message
		end
	end
	expect(stored).never.to_be(nil)
	expect(stored.text).to_contain("[提问]")
	expect(stored.text).to_contain("<!--nia-question:")
	-- Rebuilt from the same stored messages: still the selected terminal.
	app:command("remake_session")
	app:frames(40)
	local tree = app:tree("#transcript")
	expect(tree).to_contain("Selected")
	expect(tree).to_contain("Answered: 合并 PR")
	expect(app:error()).to_be(nil)
end)
