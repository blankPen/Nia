-- The command palette over items whose labels are in Chinese, for
-- tests/command_palette_chinese.test.luau: a query in Chinese matches
-- them, and what it marks is shown whole (a mark's place in the text is a
-- character's, not a byte's).
require("@app/test_english")

ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()
local CommandPalette = require("@ds/command_palette")

local function items(): { CommandPalette.Item }
	local list: { CommandPalette.Item } = {}
	table.insert(list, { id = `cmd1`, label = "复制功能", section = "Actions", run = function() end })
	table.insert(list, { id = `cmd2`, label = "错误警示条", section = "Actions", run = function() end })
	table.insert(list, { id = `cmd3`, label = "刷新模型", section = "Actions", run = function() end })
	return list
end

local open = ui.state("test_palette_chinese_open", true)
local root: CommandPalette.Page = { id = "root", title = "Nia", items = items }

return CommandPalette { open = open, root = root, recent = ui.state("test_palette_chinese_recent", {} :: { string }) }
