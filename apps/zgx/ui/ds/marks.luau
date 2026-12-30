-- Marks sent to the agent: a passage the person selected in the
-- conversation and the comment they wrote on it, appended to a prompt as
-- its own trailing block.
--
--   M.with_marks("also answer this", { { text = "…", comment = "…", who = "Opus", from = "Sep 8, 1:43 PM", msg = "a1" } })
--
-- The block's header, one bullet per mark: who said the passage (and when),
-- the message it was selected in, then the passage and the comment, each
-- under its own key, a further line of either of them set in two. The host
-- splits the block back out (apps/zgx/src/chat.rs `split_marks`) and shows
-- the message as a card row (role "mark") rather than as the person's words.

local M = {}

export type Mark = {
	text: string,
	comment: string,
	who: string?,
	from: string?,
	msg: string?,
}

M.HEADER = "Comments on passages of this conversation:"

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
