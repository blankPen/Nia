-- Marks in the conversation: quoting a passage from anywhere (the
-- transcript, a file, a terminal) into the composer, and attaching a mark (a
-- passage with the comment written on it) there as a chip beside the quotes.
-- Marks wait on the composer's strip, as many as the person marks, and go
-- with the message when they send it: the prompt gets the marks' block
-- (ds/marks `with_marks`), the host splits it back out (apps/zgx/src/chat.rs
-- `split_marks`) and shows each mark as a card under the sent message
-- (ds/mark_card). The one place that reaches the chat's shared draft: ds/
-- marks and ds/mark_card stay free of the chat screens, and the file and
-- terminal pages come through here as the conversation does.
--
--   ChatMarks.attach_quote(source, text)   quoted into the composer (ds/quote)
--   ChatMarks.attach_mark(mark, chat?)     a chip on the composer, sent with it

local Marks = require("@ds/marks")
local shared = require("@app/screens/chat/shared")

local M = {}

-- Quote a selection into the chat's composer (its chip there, its words in
-- the prompt). Whether there was a chat page to take it.
function M.attach_quote(source: Marks.Source, text: string): boolean
	shared.attach_quote(Marks.quote(source, text))
	return true
end

-- Attach a mark to `chat`'s composer (the chat shown's when nil or not
-- shown): a chip on its strip, sent with the next message. Whether there was
-- a chat page to take it.
function M.attach_mark(mark: Marks.Mark, chat: string?): boolean
	shared.attach_mark(mark, if chat and chat ~= "" then chat else nil)
	return true
end

return M
