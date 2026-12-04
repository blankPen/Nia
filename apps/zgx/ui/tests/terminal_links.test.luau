-- A terminal mentioned in a message (crates/proto terminal_mentions.rs):
-- screens/chat/terminal_links makes `[label](nia-terminal:<id>)`, one line,
-- its brackets, backslashes and backticks escaped, and only a plain id.

local links = require("../screens/chat/terminal_links")

test("a terminal mention keeps its label on one line and a plain id", function()
	expect(links.link("zsh  ·  nia", "8f3c2a10-9b4e")).to_be("[zsh · nia](nia-terminal:8f3c2a10-9b4e)")
	expect(links.link("Terminal\n2", "t_2")).to_be("[Terminal 2](nia-terminal:t_2)")
end)

test("labels are escaped so a chip can't end early", function()
	expect(links.link("a[b]`c\\", "t1")).to_be("[a\\[b\\]\\`c\\\\](nia-terminal:t1)")
end)

test("ids that aren't plain are refused", function()
	for _, id in { "", "a b", "../x", "a/b", "a)b", "t:1", string.rep("a", 129) } do
		expect(links.link("t", id)).to_be(nil)
	end
end)
