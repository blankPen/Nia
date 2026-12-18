-- The composer's mentions (ds/mention_tokens, the words' side of
-- ds/composer_mentions): the token the caret is in, and what a pick puts
-- in its place. Run with `zgx test ui`.

local mentions = require("@ds/mention_tokens")

local FILES: { mentions.Item } = {
	{ value = "crates/ui/src/queue.rs", label = "queue.rs", file = true },
	{ value = "crates/engine/tests/message_queue.rs", label = "message_queue.rs", file = true },
	{ value = "apps/zgx/ui/ds/init.luau", label = "init.luau", file = true },
	{ value = "apps/zgx/ui/screens/onboarding/init.luau", label = "init.luau", file = true },
}
local COMMANDS: { mentions.Item } = {
	{ value = "commit", label = "/commit" },
	{ value = "compact", label = "/compact" },
}
local SKILLS: { mentions.Item } = {
	{ value = "code-review", label = "Code review" },
	{ value = "release", label = "Release" },
}
local SOURCES: mentions.Sources = { ["@"] = FILES, ["/"] = COMMANDS, ["$"] = SKILLS }
local MESSAGE_QUEUE = FILES[2]

-- A pick with the caret at `caret` (bytes from 0) in `text`: the text
-- after it.
local function picked(text: string, caret: number, item: mentions.Item): string
	local from, to, replacement = mentions.pick(text, caret, item, SOURCES)
	assert(from and to and replacement, "no token at the caret")
	return string.sub(text, 1, from) .. replacement .. string.sub(text, to + 1)
end

test("the token runs from its trigger to its end, past the caret", function()
	local text = "Compare @queue.rs with"
	-- The caret after "@que": the query is what was typed, the token all of it.
	local t = mentions.token(text, 12)
	expect(t).to_be_truthy()
	assert(t, "no token at the caret")
	expect(t.trigger).to_be("@")
	expect(t.query).to_be("que")
	expect(t.from).to_be(8)
	expect(t.to).to_be(17)
end)

test("a pick replaces the whole token, caret at its end, middle or start", function()
	local text = "Compare @queue.rs with"
	expect(picked(text, 17, MESSAGE_QUEUE)).to_be("Compare @message_queue.rs with")
	expect(picked(text, 12, MESSAGE_QUEUE)).to_be("Compare @message_queue.rs with")
	expect(picked(text, 9, MESSAGE_QUEUE)).to_be("Compare @message_queue.rs with")
end)

test("a pick adds one space, never a second", function()
	expect(picked("Read @que", 9, MESSAGE_QUEUE)).to_be("Read @message_queue.rs ")
	expect(picked("Read @que then", 9, MESSAGE_QUEUE)).to_be("Read @message_queue.rs then")
end)

test("two tokens side by side: only the one the caret is in changes", function()
	local text = "@queue.rs @init.luau"
	expect(picked(text, 4, MESSAGE_QUEUE)).to_be("@message_queue.rs @init.luau")
	-- The last token, at the draft's end: a space follows the pick.
	expect(picked(text, 14, FILES[1])).to_be("@queue.rs @queue.rs ")
end)

test("commands and skills replace to their end too", function()
	expect(picked("then $code-review it", 9, SKILLS[2])).to_be("then $release it")
	expect(picked("and /commit now", 8, COMMANDS[2])).to_be("and /compact now")
	-- A command's run stops at a slash: `/co` inside a path is no command.
	expect(mentions.token("see /usr/bin", 12)).to_be_nil()
	expect(mentions.token("costs $12", 7)).to_be_nil()
end)

test("a token on a draft's later line, and none in a fence, however long the draft", function()
	local head = string.rep("a line of the draft before it\n", 3000)
	local text = head .. "Compare @queue.rs with"
	local t = mentions.token(text, #head + 12)
	assert(t, "no token at the caret")
	expect(t.query).to_be("que")
	expect(t.from).to_be(#head + 8)
	expect(t.to).to_be(#head + 17)
	expect(picked(text, #head + 12, MESSAGE_QUEUE)).to_be(head .. "Compare @message_queue.rs with")
	-- A fence opened (after blanks): nothing in it; closed, a token again.
	local fence = head .. "  ```lua\n@queue"
	expect(mentions.token(fence, #fence)).to_be_nil()
	local closed = fence .. "\nnot a ``` fence\n```\n/com"
	local c = mentions.token(closed, #closed)
	assert(c, "no command after the fence")
	expect(c.trigger).to_be("/")
	expect(c.query).to_be("com")
	expect(c.from).to_be(#closed - 4)
end)

test("a file is named by the shortest end of its path that is its own", function()
	expect(mentions.short(FILES, FILES[1])).to_be("queue.rs")
	expect(mentions.short(FILES, FILES[2])).to_be("message_queue.rs")
	expect(mentions.short(FILES, FILES[3])).to_be("ds/init.luau")
	expect(mentions.short(FILES, FILES[4])).to_be("onboarding/init.luau")
end)

local SESSIONS: { mentions.Item } = {
	{ value = "s1", label = "修复中文输入的问题" },
	{ value = "s2", label = "设计评审" },
	{ value = "s3", label = "Release中文说明" },
	{ value = "s4", label = "排期" },
}
local CN_SKILLS: { mentions.Item } = {
	{ value = "中文技能", label = "中文技能" },
	{ value = "release", label = "Release" },
}

test("a Chinese query after @ is a token and filters the sessions", function()
	local text = "看看 @中文"
	local t = mentions.token(text, #text)
	assert(t, "no token at the caret")
	expect(t.trigger).to_be("@")
	expect(t.query).to_be("中文")
	expect(t.from).to_be(#"看看 ")
	expect(t.to).to_be(#text)
	local got = mentions.filter(SESSIONS, t.query)
	expect(#got).to_be(2)
	expect(got[1].value).to_be("s1")
	expect(got[2].value).to_be("s3")
	expect(picked(text, #text, SESSIONS[1])).to_be("看看 @s1 ")
	-- A prefix of the label too.
	expect(#mentions.filter(SESSIONS, "修复")).to_be(1)
end)

test("mixed Chinese and English query, and a token after punctuation", function()
	local mixed = "看看 @Release中文"
	local m = mentions.token(mixed, #mixed)
	assert(m, "no token at the caret")
	expect(m.query).to_be("Release中文")
	local found = mentions.filter(SESSIONS, m.query)
	expect(#found).to_be(1)
	expect(found[1].value).to_be("s3")
	expect(#mentions.filter(SESSIONS, "中文")).to_be(2)
	-- After Chinese punctuation, without a space: a token starts.
	local punct = "好的，@设计"
	local p = mentions.token(punct, #punct)
	assert(p, "no token after punctuation")
	expect(p.trigger).to_be("@")
	expect(p.query).to_be("设计")
	expect(#mentions.filter(SESSIONS, p.query)).to_be(1)
	-- Fullwidth punctuation ends the token rather than joining it.
	local end_text = "看看 @中文，后面"
	local at_comma = #"看看 @中文"
	local e = mentions.token(end_text, at_comma)
	assert(e, "no token before punctuation")
	expect(e.query).to_be("中文")
	expect(e.to).to_be(at_comma)
	-- Caret past the punctuation is no longer in the token.
	expect(mentions.token(end_text, #end_text)).to_be_nil()
end)

test("a $ skill takes a Chinese query; digits stay money", function()
	local text = "用 $中文"
	local t = mentions.token(text, #text)
	assert(t, "no token at the caret")
	expect(t.trigger).to_be("$")
	expect(t.query).to_be("中文")
	expect(#mentions.filter(CN_SKILLS, t.query)).to_be(1)
	expect(mentions.token("花费 $12", #"花费 $12")).to_be_nil()
end)

test("highlight covers Chinese tokens and stops at fullwidth punctuation", function()
	local line = "看看 @中文，后面 /commit"
	local spans = mentions.highlight(line, 0)
	local triggers, inks = {}, {}
	for _, span in spans do
		local s = span :: { [number]: any, weight: number? }
		if s[3] == "$nia.composer.token.trigger" then
			table.insert(triggers, s[1])
		elseif s.weight == 500 then
			table.insert(inks, { s[1], s[2] })
		end
	end
	local at = #"看看 " + 1
	expect(#triggers).to_be(2)
	expect(triggers[1]).to_be(at)
	expect(triggers[2]).to_be(#"看看 @中文，后面 " + 1)
	expect(#inks).to_be(2)
	expect(inks[1][1]).to_be(at + 1)
	expect(inks[1][2]).to_be(at + #"中文")
	-- $ with a Chinese name highlights too.
	local skill = mentions.highlight("用 $中文技能", 0)
	local found = false
	for _, span in skill do
		local s = span :: { [number]: any, weight: number? }
		if s.weight == 500 then
			found = true
			expect(s[1]).to_be(#"用 $" + 1)
			expect(s[2]).to_be(#"用 $中文技能")
		end
	end
	expect(found).to_be(true)
end)

test("the draft's highlight styles a token in type alone", function()
	local spans = mentions.highlight("Read @queue.rs and /commit", 0)
	local glyphs, names = 0, 0
	-- A span is `{ from, to, color }` with its faces as fields too.
	for _, span in spans do
		local s = span :: { [number]: any, weight: number?, bg: string? }
		if s[3] == "$nia.composer.token.trigger" then
			glyphs += 1
		elseif s.weight == 500 then
			names += 1
			expect(s.bg).to_be_nil()
		end
	end
	expect(glyphs).to_be(2)
	expect(names).to_be(2)
end)
