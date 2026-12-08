-- A pick that is the whole answer goes on by itself: one option (not
-- several) answers the page as it is chosen, so the last page is sent
-- without a second press. A question where several may be chosen still
-- waits for Submit.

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

test("A pick answers a one-option question at once", function()
	local app = mount("chat_fixture.luau")
	app:resize(900, 700)
	app:command("go_s2")
	app:frames(30)
	app:command("ask_question")
	app:frames(30)
	expect(app:has('#chat-composer >> role:radio "A new branch"')).to_be(true)
	app:click('#chat-composer >> role:radio "A new branch"')
	app:frames(10)
	expect(app:state("calls")).to_contain("answer:s2:q1:fix")
	expect(app:error()).to_be(nil)
end)

test("A second press or Enter before the page moves answers once", function()
	local app = mount("chat_fixture.luau")
	app:resize(900, 700)
	app:command("go_s2")
	app:frames(30)
	app:command("ask_question")
	app:frames(30)
	app:click('#chat-composer >> role:radio "A new branch"')
	app:click('#chat-composer >> role:radio "A new branch"')
	app:key("Enter")
	app:frames(10)
	expect(occurrences(app:state("calls") :: string, "answer:s2:q1:fix")).to_be(1)
	expect(app:error()).to_be(nil)
end)

test("A number key answers a one-option question at once", function()
	local app = mount("chat_fixture.luau")
	app:resize(900, 700)
	app:command("go_s2")
	app:frames(30)
	app:command("ask_question")
	app:frames(30)
	app:key("2")
	app:frames(10)
	expect(app:state("calls")).to_contain("answer:s2:q1:fix")
	expect(app:error()).to_be(nil)
end)

test("A question with several answers waits for Submit", function()
	local app = mount("chat_fixture.luau")
	app:resize(900, 700)
	app:command("go_s2")
	app:frames(30)
	app:command("ask_question_multi")
	app:frames(30)
	expect(app:has('#chat-composer >> role:checkbox "Unit tests"')).to_be(true)
	app:click('#chat-composer >> role:checkbox "Unit tests"')
	app:frames(10)
	expect(app:state("calls")).never.to_contain("answer:s2:q3")
	app:click('#chat-composer >> role:button "Submit"')
	app:frames(10)
	expect(app:state("calls")).to_contain("answer:s2:q3:unit")
	expect(app:error()).to_be(nil)
end)
