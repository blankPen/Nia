-- A fenced code block streaming in shows its code as it arrives: no blank
-- placeholder and no error while the veil fades it in. (The veil's cut in
-- ds/markdown's code_text was handed the piece's place where the piece's
-- text belongs, so every streaming code block raised in the window's content
-- and stayed a placeholder until the reply ended and the veil went.)

test("a streaming reply's fenced code block shows its code as it arrives", function()
	local app = mount("chat_fixture.luau")
	app:resize(900, 700)
	app:frames(2)
	app:command("go_s2")
	app:frames(30)
	app:command("start_block_reply")
	app:frames(5)
	local text = "Here is the plan.\n\n```rust\nfn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n```\n\nAfter the code.\n"
	for n = 8, #text + 7, 8 do
		local now = string.sub(text, 1, math.min(n, #text))
		app:set_state("chat.draft", { id = "live", text = now, part = "t", part_text = now })
		app:frames(2)
		expect(app:error()).to_be(nil)
	end
	-- Still streaming: the code block is drawn with its header and its lines.
	expect(app:has('~"Here is the plan."')).to_be(true)
	expect(app:has('~"fn add(a: i32, b: i32) -> i32 {"')).to_be(true)
	expect(app:has('~"a + b"')).to_be(true)
	expect(app:has('role:button "Copy code"')).to_be(true)
	expect(app:has('~"Rust"')).to_be(true)
	app:frames(30)
	expect(app:error()).to_be(nil)
	expect(app:has('~"fn add(a: i32, b: i32) -> i32 {"')).to_be(true)
	expect(app:has('~"After the code."')).to_be(true)
end)
