-- Marks sent to the agent: a passage the person selected (in the
-- conversation, a file, or a terminal's output) and the comment they wrote
-- on it, appended to a prompt as its own trailing block.
--
--   M.with_marks("also answer this", { { text = "…", comment = "…", who = "Opus", from = "Sep 8, 1:43 PM", msg = "a1" } })
--   M.with_marks("", { M.make({ kind = "file", path = "src/app.rs", line = 12 }, "…", "…") })
--
-- The block's header, one bullet per mark: who said the passage (or the
-- file/terminal it came from) and when, a file/terminal mark's kind, the
-- message a conversation mark was selected in, then the passage and the
-- comment, each under its own key, a further line of either of them set in
-- two. Marks go with the person's message: attached to the composer's strip
-- as chips (like a quote), any number of them, and sent together when they
-- send the message. The host splits the block back out (apps/zgx/src/chat.rs
-- `split_marks`); the sent message shows each as the chip the composer
-- showed (ds/user_message), above its words, or as a row of chips of their
-- own (role "mark") when there were no words with them.

local Quote = require("@self/quote")

local M = {}

export type Source = {
	kind: "file" | "terminal",
	path: string?,
	line: number?,
	to: number?,
	terminal: string?,
	title: string?,
}

export type Mark = {
	text: string,
	comment: string,
	-- Who said the passage (a conversation mark), or the source's label (a
	-- file/terminal mark: `path:lines`, `terminal:<id> · <title>`).
	who: string?,
	from: string?,
	msg: string?,
	kind: "file" | "terminal"?,
}

M.HEADER = "Comments on passages of this conversation:"

-- The comment being written for a mark (the bubble's field): shared, so a
-- fixture can type into it as a person would.
M.draft = ui.shared("ds.mark.draft", "")

function M.reset_draft()
	M.draft:set("")
end

-- Where a selection is from, in words: `path:line` (or `path:line-to`)
-- for a file, `terminal:<id> · <title>` for a terminal.
function M.label(source: Source): string
	if source.kind == "terminal" then
		local id = source.terminal or ""
		local base = if id ~= "" then `terminal:{id}` else "terminal"
		if source.title and source.title ~= "" then
			return `{base} · {source.title}`
		end
		return base
	end
	local path = source.path or ""
	if source.line then
		if source.to and source.to ~= source.line then
			return `{path}:{source.line}-{source.to}`
		end
		return `{path}:{source.line}`
	end
	return path
end

-- A mark on a selection in a file or a terminal.
function M.make(source: Source, text: string, comment: string): Mark
	return { kind = source.kind, who = M.label(source), text = text, comment = comment }
end

-- A quote of such a selection (ds/quote): the same shape the transcript's
-- selection makes, so the composer's strip, the sent message's chips and
-- the prompt's `Selected from this conversation:` block carry it as they
-- are.
function M.quote(source: Source, text: string): { text: string, who: string }
	return { text = text, who = M.label(source) }
end

-- A mark carried on the composer's strip before it is sent: the passage's
-- excerpt over the comment (one line), the mark itself kept for its hover
-- card. Sending adds it to the prompt (M.with_marks), and the sent message
-- shows it again as a chip above the words (ds/user_message, ds/transcript).
function M.chip(mk: Mark, id: string): { [string]: any }
	return {
		id = id,
		kind = "mark",
		name = Quote.excerpt(mk.text),
		meta = Quote.excerpt(mk.comment),
		mark = mk,
	}
end

local function lines_of(s: string): { string }
	local out = {}
	local from = 1
	while true do
		local at = string.find(s, "\n", from, true)
		if not at then
			out[#out + 1] = string.sub(s, from)
			return out
		end
		out[#out + 1] = string.sub(s, from, at - 1)
		from = at + 1
	end
end

local function trimmed(s: string?): string
	return if s then string.gsub(s, "^%s+", ""):gsub("%s+$", "") else ""
end

-- One mark's bullet, without the leading "- ".
local function bullet(mk: Mark): { string }
	local out = { "who: " .. (if mk.who and mk.who ~= "" then mk.who else "OPUS") }
	if mk.kind and mk.kind ~= "" then
		out[#out + 1] = "kind: " .. mk.kind
	end
	if mk.from and mk.from ~= "" then
		out[#out + 1] = "at: " .. mk.from
	end
	if mk.msg and mk.msg ~= "" then
		out[#out + 1] = "msg: " .. mk.msg
	end
	out[#out + 1] = "quoted:"
	for _, line in lines_of(trimmed(mk.text)) do
		out[#out + 1] = "  " .. line
	end
	out[#out + 1] = "comment:"
	for _, line in lines_of(trimmed(mk.comment)) do
		out[#out + 1] = "  " .. line
	end
	return out
end

-- The prompt with the marks' block appended after `words`.
function M.with_marks(words: string, marks: { Mark }): string
	if #marks == 0 then
		return words
	end
	local block = { M.HEADER }
	for _, mk in marks do
		local lines = bullet(mk)
		block[#block + 1] = "- " .. lines[1]
		for i = 2, #lines do
			block[#block + 1] = "  " .. lines[i]
		end
	end
	local text = table.concat(block, "\n")
	if words == "" then
		return text
	end
	return words .. "\n\n" .. text
end

return M
