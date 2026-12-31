-- Selecting text in a file (ds/code_editor inside ds/file_viewer, on the
-- panel's files tab), in a Markdown file's preview (ds/file_viewer's
-- MarkdownPreview) and in a terminal's output (screens/panel/terminal):
-- the same floating bar ("Quote" / "Mark", ds/mark_card) opens on a
-- selection, quote puts the passage in the composer, mark opens the bubble
-- for a comment and puts the mark on the composer's strip as a chip, to go
-- with the next message -- the same mark format the conversation's own
-- marks use (ds/marks) -- whose card (ds/mark_card) names its source
-- (`path:line` or `terminal:<id> · <title>`), quotes the passage and shows
-- the comment. On ui/panel_fixture.luau (its stub
-- terminal and commands for the offscreen pictures) and
-- ui/selection_mark_fixture.luau (the cards as the conversation draws them).

local CODE = table.concat({
	"function(x: number): number return x * 2 end -- line 2",
	"local value3 = function(x: number): number return x * 3 end -- line 3",
}, "\n")

local function eventually(app: any, ok: () -> boolean, ms: number?): boolean
	for _ = 1, math.ceil((ms or 15000) / 50) do
		if ok() then
			return true
		end
		app:wait('"never shown, only waited past"', { timeout_ms = 50 })
	end
	return ok()
end

local function open_panel(): any
	local app = mount("panel_fixture.luau")
	-- (The panel's chat is the one the composer shows, as in the app.)
	app:set_state("chat.composer.here", "chat-1")
	app:resize(900, 640)
	app:frames(10)
	expect(app:error()).to_be(nil)
	expect(app:wait("#panel-empty", { timeout_ms = 15000 })).to_be(true)
	return app
end

local function open_code(): any
	local app = open_panel()
	app:set_state("test_open_path", "code.luau")
	app:command("test.open_file")
	expect(eventually(app, function(): boolean
		return app:has("#code-selection-mark-bar") or app:has('role:textbox "code.luau"')
	end)).to_be(true)
	app:frames(10)
	return app
end

local function select_code(app: any, range: string)
	app:set_state("test_code_sel", range)
	app:command("test.select_code")
	expect(app:wait("#code-selection-mark-bar", { timeout_ms = 5000 })).to_be(true)
	app:frames(3)
end

local function open_markdown(): any
	local app = open_panel()
	app:set_state("test_open_path", "notes.md")
	app:command("test.open_file")
	expect(app:wait('"Notes"', { timeout_ms = 15000 })).to_be(true)
	app:frames(10)
	return app
end

local function select_markdown(app: any, mode: string?, draft: string?)
	app:set_state("test_md_text", "relay retry loop")
	app:set_state("test_md_y", 120)
	app:set_state("test_md_h", 22)
	app:set_state("test_md_right", 80)
	app:set_state("test_md_mode", mode or "bar")
	app:set_state("test_md_draft", draft or "")
	app:command("test.select_markdown")
	app:frames(5)
end

local function open_terminal(): any
	local app = open_panel()
	app:set_state("test_term_output", "error: failed to connect to relay at 127.0.0.1:28654\nretrying in 2s (attempt 3 of 5)\n")
	app:command("test.show_terminal")
	expect(app:wait("#stub-terminal", { timeout_ms = 15000 })).to_be(true)
	app:frames(5)
	return app
end

local function select_terminal(app: any, mode: string?, draft: string?, title: string?)
	app:set_state("test_term_text", "failed to connect to relay")
	app:set_state("test_term_x", 260)
	app:set_state("test_term_y", 52)
	app:set_state("test_term_mode", mode or "bar")
	app:set_state("test_term_draft", draft or "")
	app:set_state("test_term_title", title or "")
	app:command("test.select_terminal")
	app:frames(5)
end

test("selection mark: a mark is labeled by its source and written in the conversation's block", function()
	local app = mount("selection_mark_fixture.luau")
	app:resize(900, 700)
	app:frames(10)
	app:command("test.mark_roundtrip")
	app:frames(3)
	local c = app:state("test_mark_checks")
	expect(c.file_label).to_be("src/app.rs:12-14")
	expect(c.file_only).to_be("src/app.rs:12")
	expect(c.term_label).to_be("terminal:term-1 · dev server")
	expect(c.term_only).to_be("terminal:term-1")
	expect(c.file_kind).to_be("file")
	expect(c.term_kind).to_be("terminal")
	-- The agent reads the same block the conversation's marks are sent in,
	-- with the file or terminal's kind.
	expect(c.file_message).to_be(table.concat({
		"Comments on passages of this conversation:",
		"- who: src/app.rs:12-14",
		"  kind: file",
		"  quoted:",
		"    let x = 1;",
		"    let y = 2;",
		"  comment:",
		"    why this?",
	}, "\n"))
	expect(c.term_message).to_be(table.concat({
		"Comments on passages of this conversation:",
		"- who: terminal:term-1 · dev server",
		"  kind: terminal",
		"  quoted:",
		"    error",
		"    again",
		"  comment:",
		"    cache first?",
	}, "\n"))
	expect(c.empty).to_be("hi")
	-- The quote carries the source as who said it.
	expect(c.quote.who).to_be("src/app.rs:3")
	expect(c.quote.text).to_be("let z = 0;")
	-- Marks wait on the composer's strip as chips: the passage's excerpt over
	-- the comment, any number of them.
	expect(c.chip_kind).to_be("mark")
	expect(c.chip_name).to_be("let x = 1; let y = 2;")
	expect(c.chip_meta).to_be("why this?")
	expect(c.mark_count).to_be(2)
	-- Sent with the words: both marks in one block after them, the words
	-- first; nothing of the marks as chips on the sent message.
	expect(c.multi_message).to_be("看下这两个问题\n\n" .. table.concat({
		"Comments on passages of this conversation:",
		"- who: src/app.rs:12-14",
		"  kind: file",
		"  quoted:",
		"    let x = 1;",
		"    let y = 2;",
		"  comment:",
		"    why this?",
		"- who: terminal:term-1 · dev server",
		"  kind: terminal",
		"  quoted:",
		"    error",
		"    again",
		"  comment:",
		"    cache first?",
	}, "\n"))
	expect(c.multi_shown).to_be(0)
	-- The row shown while sending: with words, the person's message with the
	-- marks under it; with only marks, a row of marks.
	expect(c.words_role).to_be("user")
	expect(c.words_marks).to_be(2)
	expect(c.words_text).to_be("看下这两个问题")
	expect(c.only_role).to_be("mark")
	expect(c.only_marks).to_be(2)
	expect(c.only_text).to_be("")
	expect(c.only_attachments).to_be("nil")
	expect(app:error()).to_be(nil)
end)

test("selection mark: selecting code in a file shows Quote and Mark, and Quote puts the passage in the composer", function()
	local app = open_code()
	select_code(app, "85,209")
	expect(app:tree("#code-selection-mark-bar")).to_contain('button "Quote the selection in your message"')
	expect(app:tree("#code-selection-mark-bar")).to_contain('button "Comment on the selected text"')
	-- Quote: the passage as a chip of the composer, its source as who.
	app:click("#selection-mark-quote")
	expect(eventually(app, function(): boolean
		return #(app:state("chat.composer.cargo") or {}) == 1
	end)).to_be(true)
	local cargo = app:state("chat.composer.cargo") or {}
	expect(cargo[1].kind).to_be("annotation")
	expect(cargo[1].who).to_be("code.luau:2-3")
	expect(cargo[1].quote).to_be(CODE)
	-- The float is gone once the selection is spent.
	expect(app:has("#code-selection-mark-bar")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("selection mark: Mark in a file opens the comment bubble and sends the card's message with path and lines", function()
	local app = open_code()
	select_code(app, "85,209")
	app:click("#selection-mark-mark")
	expect(app:wait("#code-selection-mark-bubble", { timeout_ms = 5000 })).to_be(true)
	app:frames(3)
	local bubble = app:tree("#code-selection-mark-bubble")
	expect(bubble).to_contain("Marked comment")
	expect(bubble).to_contain("code.luau:2-3")
	expect(bubble).to_contain("function(x: number): number return x * 2 end")
	expect(app:error()).to_be(nil)
	-- Cancel closes it and brings the bar back.
	app:click('#code-selection-mark-bubble >> role:button "Cancel"')
	expect(app:wait("#code-selection-mark-bar", { timeout_ms = 5000 })).to_be(true)
	expect(app:has("#code-selection-mark-bubble")).to_be(false)
	-- Mark again, write a comment, send.
	app:click("#selection-mark-mark")
	expect(app:wait("#code-selection-mark-bubble", { timeout_ms = 5000 })).to_be(true)
	app:set_state("ds.mark.draft", "为什么这里要包一个函数？")
	app:frames(3)
	app:click('#code-selection-mark-bubble >> role:button "Send"')
	expect(eventually(app, function(): boolean
		return not app:has("#code-selection-mark-bubble")
	end)).to_be(true)
	expect(app:has("#code-selection-mark-bar")).to_be(false)
	-- The mark waits on the composer's strip as a chip: the passage and the
	-- comment, to go with the next message (not sent on its own, the words
	-- left as they were).
	local cargo = app:state("chat.composer.cargo") or {}
	expect(#cargo).to_be(1)
	expect(cargo[1].kind).to_be("mark")
	expect(cargo[1].mark.kind).to_be("file")
	expect(cargo[1].mark.who).to_be("code.luau:2-3")
	expect(cargo[1].mark.text).to_be(CODE)
	expect(cargo[1].mark.comment).to_be("为什么这里要包一个函数？")
	expect(app:state("chat.composer.text") or "").to_be("")
	-- A second mark joins the first: both wait together.
	select_code(app, "85,209")
	app:click("#selection-mark-mark")
	expect(app:wait("#code-selection-mark-bubble", { timeout_ms = 5000 })).to_be(true)
	app:set_state("ds.mark.draft", "这段能合并成一行吗？")
	app:frames(3)
	app:click('#code-selection-mark-bubble >> role:button "Send"')
	expect(eventually(app, function(): boolean
		return not app:has("#code-selection-mark-bubble")
	end)).to_be(true)
	cargo = app:state("chat.composer.cargo") or {}
	expect(#cargo).to_be(2)
	expect(cargo[2].kind).to_be("mark")
	expect(cargo[2].mark.comment).to_be("这段能合并成一行吗？")
	expect(cargo[2].mark.text).to_be(CODE)
	expect(app:state("chat.composer.text") or "").to_be("")
	expect(app:error()).to_be(nil)
end)

test("selection mark: a Markdown preview's selection shows Quote and Mark, and Quote puts the passage in the composer", function()
	local app = open_markdown()
	select_markdown(app, "bar")
	app:frames(20)
	expect(app:error()).to_be(nil)
	expect(app:wait("#preview-mark-bar", { timeout_ms = 5000 })).to_be(true)
	expect(app:tree("#preview-mark-bar")).to_contain('button "Quote the selection in your message"')
	expect(app:tree("#preview-mark-bar")).to_contain('button "Comment on the selected text"')
	app:click("#selection-mark-quote")
	expect(eventually(app, function(): boolean
		return #(app:state("chat.composer.cargo") or {}) == 1
	end)).to_be(true)
	local cargo = app:state("chat.composer.cargo") or {}
	expect(cargo[1].kind).to_be("annotation")
	-- A preview has no lines: the source is the file's path.
	expect(cargo[1].who).to_be("notes.md")
	expect(cargo[1].quote).to_be("relay retry loop")
	expect(app:has("#preview-mark-bar")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("selection mark: Mark in a Markdown preview opens the comment bubble and sends the card's message naming the file", function()
	local app = open_markdown()
	select_markdown(app, "bubble", "")
	expect(app:wait("#preview-mark-bubble", { timeout_ms = 5000 })).to_be(true)
	app:frames(3)
	local bubble = app:tree("#preview-mark-bubble")
	expect(bubble).to_contain("Marked comment")
	expect(bubble).to_contain("notes.md")
	expect(bubble).to_contain("relay retry loop")
	expect(app:error()).to_be(nil)
	-- Cancel closes it and brings the bar back.
	app:click('#preview-mark-bubble >> role:button "Cancel"')
	expect(app:wait("#preview-mark-bar", { timeout_ms = 5000 })).to_be(true)
	expect(app:has("#preview-mark-bubble")).to_be(false)
	expect(app:state("ds.mark.draft")).to_be("")
	-- Mark again, write a comment, send.
	app:click("#selection-mark-mark")
	expect(app:wait("#preview-mark-bubble", { timeout_ms = 5000 })).to_be(true)
	app:set_state("ds.mark.draft", "为什么退避不直接读配置？")
	app:frames(3)
	app:click('#preview-mark-bubble >> role:button "Send"')
	expect(eventually(app, function(): boolean
		return not app:has("#preview-mark-bubble")
	end)).to_be(true)
	expect(app:has("#preview-mark-bar")).to_be(false)
	local cargo = app:state("chat.composer.cargo") or {}
	expect(#cargo).to_be(1)
	expect(cargo[1].kind).to_be("mark")
	expect(cargo[1].mark.kind).to_be("file")
	expect(cargo[1].mark.who).to_be("notes.md")
	expect(cargo[1].mark.text).to_be("relay retry loop")
	expect(cargo[1].mark.comment).to_be("为什么退避不直接读配置？")
	expect(cargo[1].name).to_be("relay retry loop")
	expect(cargo[1].meta).to_be("为什么退避不直接读配置？")
	expect(app:state("chat.composer.text") or "").to_be("")
	expect(app:error()).to_be(nil)
end)

test("selection mark: selecting terminal output shows Quote and Mark, and a mark names the terminal", function()
	local app = open_terminal()
	select_terminal(app, "bar", "", "dev server")
	expect(app:wait("#terminal-selection-mark-bar", { timeout_ms = 5000 })).to_be(true)
	expect(app:tree("#terminal-selection-mark-bar")).to_contain('button "Quote the selection in your message"')
	expect(app:tree("#terminal-selection-mark-bar")).to_contain('button "Comment on the selected text"')
	-- Quote: the output with the terminal as its source.
	app:click("#selection-mark-quote")
	expect(eventually(app, function(): boolean
		return #(app:state("chat.composer.cargo") or {}) == 1
	end)).to_be(true)
	local cargo = app:state("chat.composer.cargo") or {}
	expect(cargo[1].who).to_be("terminal:term-1 · dev server")
	expect(cargo[1].quote).to_be("failed to connect to relay")
	expect(app:has("#terminal-selection-mark-bar")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("selection mark: streaming output keeps the terminal bubble where it is, and sending marks the terminal", function()
	local app = open_terminal()
	select_terminal(app, "bubble", "为什么重连不先走本地缓存？", "dev server")
	expect(app:wait("#terminal-selection-mark-bubble", { timeout_ms = 5000 })).to_be(true)
	app:frames(3)
	local bubble = app:tree("#terminal-selection-mark-bubble")
	expect(bubble).to_contain("Marked comment")
	expect(bubble).to_contain("terminal:term-1 · dev server")
	expect(bubble).to_contain("failed to connect to relay")
	local before = app:state("ds.marks.terminal")
	local tab = before.tab1
	expect(tab ~= nil).to_be(true)
	expect(tab.mode).to_be("bubble")
	expect(tab.text).to_be("failed to connect to relay")
	-- More output arrives: rows appended to the terminal, the pane redrawn.
	for _ = 1, 4 do
		app:command("test.stream_terminal")
		app:frames(3)
	end
	expect(app:tree("#stub-terminal")).to_contain("error: failed to connect to relay")
	expect(app:state("test_term_output")).to_contain("line 5 of build output")
	expect(app:has("#terminal-selection-mark-bubble")).to_be(true)
	expect(app:has("#terminal-selection-mark-bar")).to_be(false)
	local after = app:state("ds.marks.terminal").tab1
	expect(after.mode).to_be("bubble")
	expect(after.text).to_be("failed to connect to relay")
	expect(after.x).to_be(tab.x)
	expect(after.y).to_be(tab.y)
	-- The comment is still what was typed; Cancel returns to the bar.
	expect(app:state("ds.mark.draft")).to_be("为什么重连不先走本地缓存？")
	-- Send: the mark goes out as its own message naming the terminal.
	app:set_state("ds.mark.draft", "重连为什么先打日志再回退？")
	app:frames(3)
	app:click('#terminal-selection-mark-bubble >> role:button "Send"')
	expect(eventually(app, function(): boolean
		return not app:has("#terminal-selection-mark-bubble")
	end)).to_be(true)
	local cargo = app:state("chat.composer.cargo") or {}
	expect(#cargo).to_be(1)
	expect(cargo[1].kind).to_be("mark")
	expect(cargo[1].mark.kind).to_be("terminal")
	expect(cargo[1].mark.who).to_be("terminal:term-1 · dev server")
	expect(cargo[1].mark.text).to_be("failed to connect to relay")
	expect(cargo[1].mark.comment).to_be("重连为什么先打日志再回退？")
	expect(cargo[1].name).to_be("failed to connect to relay")
	expect(cargo[1].meta).to_be("重连为什么先打日志再回退？")
	expect(app:state("chat.composer.text") or "").to_be("")
	expect(app:state("ds.marks.terminal").tab1).to_be_nil()
	expect(app:error()).to_be(nil)
end)

test("selection mark: a terminal bubble cancelled returns to the bar", function()
	local app = open_terminal()
	select_terminal(app, "bubble", "", "dev server")
	expect(app:wait("#terminal-selection-mark-bubble", { timeout_ms = 5000 })).to_be(true)
	app:click('#terminal-selection-mark-bubble >> role:button "Cancel"')
	expect(app:wait("#terminal-selection-mark-bar", { timeout_ms = 5000 })).to_be(true)
	expect(app:has("#terminal-selection-mark-bubble")).to_be(false)
	expect(app:state("ds.mark.draft")).to_be("")
	expect(app:error()).to_be(nil)
end)

-- The terminal's own right-click menu (ContextMenu over the terminal): its
-- Quote and Mark read the words selected through the terminal's copy
-- binding. Ghostty's copy-on-select and its right click have usually put the
-- selection on the clipboard already, so the menu must not depend on the
-- clipboard changing.
local function terminal_with_selection(app: any, selected: string, title: string?)
	app:set_state("test_term_title", title or "dev server")
	app:command("test.title_terminal")
	app:set_state("test_term_selected", selected)
	app:set_state("test_term_pointer_x", 260)
	app:set_state("test_term_pointer_y", 52)
	-- (As copy-on-select / right click leaves it: the selection on the
	-- clipboard before the menu item is clicked.)
	app:copy(selected)
	app:frames(3)
end

local function open_terminal_menu(app: any, item: string)
	app:right_click("#stub-terminal")
	expect(app:wait(`role:menuitem "{item}"`, { timeout_ms = 5000 })).to_be(true)
	-- (A menu takes no pick in its first moments: time passes.)
	app:wait('"nothing"', { timeout_ms = 400 })
	app:click(`role:menuitem "{item}"`)
end

test("selection mark: terminal right-click menu Quote quotes the selection already on the clipboard", function()
	local app = open_terminal()
	local selected = "failed to connect to relay"
	terminal_with_selection(app, selected)
	expect(app:clipboard()).to_be(selected)
	open_terminal_menu(app, "Quote")
	expect(eventually(app, function(): boolean
		return #(app:state("chat.composer.cargo") or {}) == 1
	end)).to_be(true)
	local cargo = app:state("chat.composer.cargo") or {}
	expect(cargo[1].kind).to_be("annotation")
	expect(cargo[1].who).to_be("terminal:term-1 · dev server")
	expect(cargo[1].quote).to_be(selected)
	-- (What was on the clipboard before is put back.)
	expect(app:clipboard()).to_be(selected)
	expect(app:has("#terminal-selection-mark-bubble")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("selection mark: terminal right-click menu Mark opens the bubble and sends a mark card for the terminal", function()
	local app = open_terminal()
	local selected = "failed to connect to relay"
	terminal_with_selection(app, selected)
	open_terminal_menu(app, "Mark")
	expect(app:wait("#terminal-selection-mark-bubble", { timeout_ms = 5000 })).to_be(true)
	app:frames(3)
	local bubble = app:tree("#terminal-selection-mark-bubble")
	expect(bubble).to_contain("Marked comment")
	expect(bubble).to_contain("terminal:term-1 · dev server")
	expect(bubble).to_contain(selected)
	app:set_state("ds.mark.draft", "为什么重连不先走本地缓存？")
	app:frames(3)
	app:click('#terminal-selection-mark-bubble >> role:button "Send"')
	expect(eventually(app, function(): boolean
		return not app:has("#terminal-selection-mark-bubble")
	end)).to_be(true)
	local cargo = app:state("chat.composer.cargo") or {}
	expect(#cargo).to_be(1)
	expect(cargo[1].kind).to_be("mark")
	expect(cargo[1].mark.kind).to_be("terminal")
	expect(cargo[1].mark.who).to_be("terminal:term-1 · dev server")
	expect(cargo[1].mark.text).to_be(selected)
	expect(cargo[1].mark.comment).to_be("为什么重连不先走本地缓存？")
	expect(app:clipboard()).to_be(selected)
	expect(app:error()).to_be(nil)
end)

test("selection mark: a drag over the terminal shows the bar even when copy-on-select already copied the selection", function()
	local app = open_terminal()
	local selected = "retrying in 2s (attempt 3 of 5)"
	app:set_state("test_term_title", "dev server")
	app:command("test.title_terminal")
	app:set_state("test_term_selected", selected)
	app:set_state("test_term_pointer_x", 300)
	app:set_state("test_term_pointer_y", 80)
	app:copy(selected)
	app:frames(3)
	app:command("test.drag_terminal")
	expect(app:wait("#terminal-selection-mark-bar", { timeout_ms = 5000 })).to_be(true)
	expect(app:tree("#terminal-selection-mark-bar")).to_contain('button "Quote the selection in your message"')
	expect(app:tree("#terminal-selection-mark-bar")).to_contain('button "Comment on the selected text"')
	app:click("#selection-mark-quote")
	expect(eventually(app, function(): boolean
		return #(app:state("chat.composer.cargo") or {}) == 1
	end)).to_be(true)
	local cargo = app:state("chat.composer.cargo") or {}
	expect(cargo[1].who).to_be("terminal:term-1 · dev server")
	expect(cargo[1].quote).to_be(selected)
	expect(app:has("#terminal-selection-mark-bar")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("selection mark: sent marks draw as chips with their excerpt and comment", function()
	local app = mount("selection_mark_fixture.luau")
	app:resize(900, 700)
	app:frames(20)
	expect(app:error()).to_be(nil)
	local tree = app:tree("#selection-mark-column")
	expect(tree).to_contain("let mut backoff = Duration::from_secs(1);")
	expect(tree).to_contain("退避上限为什么放在这里？放到配置文件里是不是更好调？")
	expect(tree).to_contain("error: failed to connect to relay at 127.0.0.1:28654")
	expect(tree).to_contain("重连失败时是不是应该先回退到本地缓存？")
	-- Two marks, two chips (as the composer showed them); the raw block
	-- text and where it came from stay in the hover card, not on the chip.
	expect(app:count(".mark-chip")).to_be(2)
	expect(string.find(tree, "Comments on passages of this conversation:", 1, true)).to_be_nil()
	expect(string.find(tree, "- who:", 1, true)).to_be_nil()
end)
