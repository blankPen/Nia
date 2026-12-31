-- What a mark looks like in the conversation: a selection in a file and one
-- in a terminal, each sent as its own message and drawn as a mark card by
-- ds/user_message (ds/selection_mark) -- the source it came from (the file
-- and lines, or the terminal's id and title), the passage quoted, and the
-- comment. For tests/selection_mark.test.luau and the offscreen pictures.

require("@app/test_english")

ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()
local SelectionMark = require("@ds/selection_mark")
local UserMessage = require("@ds/user_message")

ui.command { id = "theme_light", title = "Light theme", run = function()
	ui.theme.follow_system(false)
	ui.theme.current:set("nia-light")
end }
ui.command { id = "theme_dark", title = "Dark theme", run = function()
	ui.theme.follow_system(false)
	ui.theme.current:set("nia-dark")
end }

local FILE_TEXT = table.concat({
	"let mut backoff = Duration::from_secs(1);",
	"let mut attempt = 0;",
	"while attempt < MAX_ATTEMPTS {",
}, "\n")
local TERM_TEXT = table.concat({
	"error: failed to connect to relay at 127.0.0.1:28654",
	"retrying in 2s (attempt 3 of 5)",
}, "\n")

local FILE_MARK = SelectionMark.make(
	{ kind = "file", path = "src/app.rs", line = 12, to = 14 },
	FILE_TEXT,
	"退避上限为什么放在这里？放到配置文件里是不是更好调？"
)
local TERM_MARK = SelectionMark.make(
	{ kind = "terminal", terminal = "term-1", title = "dev server" },
	TERM_TEXT,
	"重连失败时是不是应该先回退到本地缓存？"
)

-- What a mark is made of, as the test reads it: the source's label in
-- words, the message sent and parsed back, and what is not a mark.
local checks = ui.state("test_mark_checks", {} :: any)
ui.command {
	id = "test.mark_roundtrip",
	title = "Check mark labels, messages and parse",
	run = function()
		local file = SelectionMark.make({ kind = "file", path = "src/app.rs", line = 12, to = 14 }, "let x = 1;\nlet y = 2;", "why this?")
		local term = SelectionMark.make({ kind = "terminal", terminal = "term-1", title = "dev server" }, "error\nagain", "cache first?")
		local function back(mark: any): any
			local got = SelectionMark.parse(SelectionMark.message(mark))
			if not got then
				return nil
			end
			return { kind = got.kind, label = got.label, text = got.text, comment = got.comment }
		end
		checks:set {
			file_label = file.label,
			term_label = term.label,
			file_only = SelectionMark.make({ kind = "file", path = "src/app.rs", line = 12 }, "a", "b").label,
			term_only = SelectionMark.make({ kind = "terminal", terminal = "term-1" }, "a", "b").label,
			file_message = SelectionMark.message(file),
			file_back = back(file),
			term_back = back(term),
			plain = SelectionMark.parse("hello") == nil,
			broken = SelectionMark.parse("Marked passages:\nnope") == nil,
			quote = SelectionMark.quote({ kind = "file", path = "src/app.rs", line = 3 }, "let z = 0;"),
		}
	end,
}

local marks = ui.state("test_selection_marks", {
	{ id = "mark-file", text = SelectionMark.message(FILE_MARK) },
	{ id = "mark-terminal", text = SelectionMark.message(TERM_MARK) },
})

return ui.column {
	id = "selection-mark-page",
	w_full = true,
	h_full = true,
	bg = "$nia.window",
	items = "center",
	ui.column {
		id = "selection-mark-column",
		w_full = true,
		max_w = 780,
		h_full = true,
		p = "$space.6",
		gap = "$space.5",
		ui.each(marks, function(m: any): Node
			return UserMessage { id = m.id, text = m.text }
		end, {
			w_full = true,
			key = function(m: any): string
				return m.id
			end,
		}),
	},
}
