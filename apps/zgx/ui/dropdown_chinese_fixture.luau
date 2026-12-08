-- A dropdown over items named in Chinese, for
-- tests/dropdown_chinese.test.luau: a row's tile is the name's first
-- character, and a character is more than one byte.
require("@app/test_english")

ui.theme.strict("warn")
local ds = require("@ds")
local Dropdown = require("@ds/dropdown")
ds.setup()

return ui.column {
	w_full = true,
	h_full = true,
	p = "$space.4",
	gap = "$space.4",
	ds.Dropdown {
		label = "Chinese",
		value = ui.state("test_chinese_value", nil :: string?),
		items = {
			{ value = "a", label = "错误警示条" },
			{ value = "b", label = "刷新模型" },
			{ value = "c", label = "复制功能" },
		},
		width = 280,
	},
}
