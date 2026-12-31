-- What a mark looks like in the conversation: a selection in a file and one
-- in a terminal, each sent as its own message and drawn as a mark card by
-- ds/mark_card -- the source it came from (the file and lines, or the
-- terminal's id and title), the passage quoted, and the comment. For
-- tests/selection_mark.test.luau and the offscreen pictures.

require("@app/test_english")

ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()
local Marks = require("@ds/marks")
local MarkCard = require("@ds/mark_card")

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

local FILE_SOURCE = { kind = "file", path = "src/app.rs", line = 12, to = 14 }
local TERM_SOURCE = { kind = "terminal", terminal = "term-1", title = "dev server" }

local FILE_MARK = Marks.make(FILE_SOURCE, FILE_TEXT, "退避上限为什么放在这里？放到配置文件里是不是更好调？")
local TERM_MARK = Marks.make(TERM_SOURCE, TERM_TEXT, "重连失败时是不是应该先回退到本地缓存？")

-- What a mark is made of, as the test reads it: the source's label in
-- words, the message the agent reads, and the quote a selection makes.
local checks = ui.state("test_mark_checks", {} :: any)
ui.command {
	id = "test.mark_roundtrip",
	title = "Check mark labels, messages and quotes",
	run = function()
		local file = Marks.make(FILE_SOURCE, "let x = 1;\nlet y = 2;", "why this?")
		local term = Marks.make(TERM_SOURCE, "error\nagain", "cache first?")
		checks:set {
			file_label = Marks.label(FILE_SOURCE),
			term_label = Marks.label(TERM_SOURCE),
			file_only = Marks.make({ kind = "file", path = "src/app.rs", line = 12 }, "a", "b").who,
			term_only = Marks.make({ kind = "terminal", terminal = "term-1" }, "a", "b").who,
			file_kind = file.kind,
			term_kind = term.kind,
			file_message = Marks.with_marks("", { file }),
			term_message = Marks.with_marks("", { term }),
			empty = Marks.with_marks("hi", {}),
			quote = Marks.quote({ kind = "file", path = "src/app.rs", line = 3 }, "let z = 0;"),
		}
	end,
}

local marks = ui.state("test_selection_marks", {
	{ id = "mark-file", mark = FILE_MARK },
	{ id = "mark-terminal", mark = TERM_MARK },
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
			return MarkCard.Card { mark = m.mark }
		end, {
			w_full = true,
			key = function(m: any): string
				return m.id
			end,
		}),
	},
}
