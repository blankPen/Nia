-- A name in Chinese in a dropdown (ui/dropdown_chinese_fixture.luau): a row's
-- tile is the name's first character, and a character is three bytes. The
-- tile shows the whole of it: a piece of one shows as the replacement
-- character (U+FFFD).

test("a Chinese name's tile shows its first character whole", function()
	local app = mount("dropdown_chinese_fixture.luau")
	app:resize(900, 600)
	app:frames(20)
	expect(app:error()).to_be_nil()
	app:click('role:button "Chinese"')
	app:frames(20)
	expect(app:error()).to_be_nil()
	-- (The names are whole.)
	local page = app:tree()
	expect(page).to_contain("错误警示条")
	expect(page).to_contain("刷新模型")
	-- (And no piece of one of them is there.)
	expect(page:find("\u{FFFD}", 1, true)).to_be_nil()
end)
