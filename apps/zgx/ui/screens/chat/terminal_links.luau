-- A terminal mentioned in a message (crates/proto terminal_mentions.rs):
-- `[label](nia-terminal:<id>)`, its label on one line with its brackets,
-- backslashes and backticks escaped, and only a plain terminal id. The engine
-- reads it out to the agent as that terminal and how to read it.
--
--   terminal_links.link(label, id)   the link, or nil for an id that isn't plain
--   terminal_links.title(label)      the label as the chip and the link say it

local M = {}

function M.valid(id: string): boolean
	return #id > 0 and #id <= 128 and string.match(id, "^[%w_%-]+$") ~= nil
end

function M.title(label: string?): string
	local t = string.match((string.gsub(label or "", "%s+", " ")), "^%s*(.-)%s*$") or ""
	return if t ~= "" then t else ui.t("chat.terminal_links.untitled"):get()
end

function M.link(label: string?, id: string): string?
	if not M.valid(id) then
		return nil
	end
	local escaped = string.gsub(M.title(label), "[\\%[%]`]", function(c: string): string
		return "\\" .. c
	end)
	return `[{escaped}](nia-terminal:{id})`
end

return M
