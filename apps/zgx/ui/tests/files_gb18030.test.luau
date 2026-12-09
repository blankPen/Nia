-- A file in an encoding the engine reads but will not write back (GB18030,
-- as Chinese Windows writes it): its text shows whole, and it opens to be
-- read, not edited — a UTF-8 save would rewrite the file in another
-- encoding.

local TEXT = "你好，世界"

test("a file in GB18030 shows whole, read-only", function()
	local app = mount("files_gb18030_fixture.luau")
	app:resize(900, 600)
	app:frames(30)
	expect(app:wait('role:treeitem "gbk.txt"', { timeout_ms = 15000 })).to_be(true)
	app:click('role:treeitem "gbk.txt"')
	app:frames(40)
	local tree = app:tree()
	-- The text shows whole: no character cut in two (a cut shows as the
	-- replacement character).
	expect(tree:find(TEXT, 1, true) ~= nil).to_be(true)
	expect(tree:find("\u{FFFD}", 1, true)).to_be_nil()
	-- And it opens to be read, not edited: it is a viewer, and typing
	-- changes nothing.
	expect(app:has("#code-viewer")).to_be(true)
	app:click('role:textbox "gbk.txt"')
	app:type('role:textbox "gbk.txt"', "typed")
	app:frames(20)
	expect(app:tree():find("typed", 1, true)).to_be_nil()
end)
