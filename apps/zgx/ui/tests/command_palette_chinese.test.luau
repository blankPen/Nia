-- A query in Chinese over the command palette
-- (ui/command_palette_chinese_fixture.luau): the letters of the query are
-- characters, not bytes, so what it marks is a whole character and no
-- piece of one shows as the replacement character (U+FFFD).

local LABELS = { "复制功能", "错误警示条", "刷新模型" }

-- What the tree of a row says, or "" where there is no such row.
local function row_text(app: any, label: string): string
	local tree = app:tree('role:option "' .. label .. '"')
	return tree or ""
end

test("a Chinese query matches its row, and marks it whole", function()
	local app = mount("command_palette_chinese_fixture.luau")
	app:resize(900, 600)
	app:frames(10)
	expect(app:error()).to_be_nil()
	app:type("role:textbox", "错条")
	app:frames(5)
	expect(app:error()).to_be_nil()
	-- (It found the row, and left the others out.)
	expect(app:has('role:option "错误警示条"')).to_be(true)
	expect(app:has('role:option "刷新模型"')).to_be(false)
	-- (The mark is a whole character: nothing of one shows as U+FFFD.)
	local row = row_text(app, "错误警示条")
	expect(row).to_contain("错误警示条")
	expect(row:find("\u{FFFD}", 1, true)).to_be_nil()
end)

test("a Chinese query out of order matches nothing, and shows nothing broken", function()
	local app = mount("command_palette_chinese_fixture.luau")
	app:resize(900, 600)
	app:frames(10)
	expect(app:error()).to_be_nil()
	-- ("功制" is not in "复制功能": the letters come in another order.)
	app:type("role:textbox", "功制")
	app:frames(5)
	expect(app:error()).to_be_nil()
	-- (Nothing matches it, so no row is there to be cut in two.)
	expect(app:has('role:option "复制功能"')).to_be(false)
	for _, label in LABELS do
		if app:has('role:option "' .. label .. '"') then
			local row = row_text(app, label)
			expect(row:find("\u{FFFD}", 1, true)).to_be_nil()
		end
	end
end)
