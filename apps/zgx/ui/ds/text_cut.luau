-- Cutting text whole: at character boundaries, never between the bytes of
-- one character. Luau strings are bytes, so `string.sub(s, 1, n)` and
-- `string.upper(string.sub(s, 1, 1))` cut a Chinese (or emoji) character in
-- two for every `n` that isn't a boundary; zgx hands a script's string to
-- the window through a UTF-8 decode, so half a character shows as U+FFFD
-- (the diamond with a "?"). Every cut of a name, a title or a label goes
-- through here instead.
--
--   text_cut.starts(s, at)     whether byte `at` (1-based) starts a character
--   text_cut.span(s, at)       the bytes of the character at `at`
--   text_cut.chars(s)          its characters, each whole
--   text_cut.first(s)          its first whole character ("" for "")
--   text_cut.head(s, chars)    its first `chars` characters
--   text_cut.upper(s)          ASCII letters upper-cased, other text as it is
--   text_cut.capitalize(s)     its first character upper-cased, the rest as is

local M = {}

-- Whether byte `at` of `s` starts a character: any byte that isn't a
-- continuation (`10xxxxxx`), or either end of the string. The first byte
-- counts too: a string cut in two may begin in the middle of a character.
function M.starts(s: string, at: number): boolean
	if at < 1 or at > #s then
		return true
	end
	local b = string.byte(s, at) :: number
	return b < 0x80 or b >= 0xC0
end

-- The length of a character that starts with byte `b`.
local function size(b: number): number
	if b < 0x80 then
		return 1
	elseif b < 0xE0 then
		return 2
	elseif b < 0xF0 then
		return 3
	end
	return 4
end

-- The bytes of the character byte `at` is in: where it starts and where it
-- ends, `at` in the middle of one included (the whole character, never a
-- part of it). Nothing for a byte past the string's end.
function M.span(s: string, at: number): (number?, number?)
	local n = #s
	if at < 1 or at > n then
		return nil, nil
	end
	local from = at
	while from > 1 and not M.starts(s, from) do
		from -= 1
	end
	local b = string.byte(s, from) :: number
	if b >= 0x80 and b < 0xC0 then
		-- (A piece of a character, not one: there is no character here.)
		return nil, nil
	end
	local stop = from + size(b) - 1
	if stop > n then
		stop = n
	end
	return from, stop
end

-- How many characters come before byte `upto`: the place of a character in
-- its string, counted in characters as in bytes.
function M.count(s: string, upto: number): number
	local n = 0
	local i = 1
	local len = #s
	while i < upto and i <= len do
		local stop = i + size(string.byte(s, i) :: number) - 1
		if stop > len then
			stop = len
		end
		i = stop + 1
		n += 1
	end
	return n
end

-- Its characters, each whole: one string of its own bytes. A byte left
-- over at the end (a character cut in two) is a character of its own.
function M.chars(s: string): { string }
	local out: { string } = {}
	local i, n = 1, #s
	while i <= n do
		local stop = i + size(string.byte(s, i) :: number) - 1
		if stop > n then
			stop = n
		end
		table.insert(out, string.sub(s, i, stop))
		i = stop + 1
	end
	return out
end

-- Its first whole character: past any continuation bytes a cut upstream
-- left at its start, never a piece of the one there.
function M.first(s: string): string
	local n = #s
	local at = 1
	while at <= n and not M.starts(s, at) do
		at += 1
	end
	if at > n then
		return ""
	end
	local stop = at + size(string.byte(s, at) :: number) - 1
	if stop > n then
		return ""
	end
	return string.sub(s, at, stop)
end

-- Where the last whole character ends from `from` on: walking the characters
-- (a fragment among them, at either end, stops the walk).
local function whole_end(s: string, from: number): number
	local last = from - 1
	local i = from
	while i <= #s do
		if not M.starts(s, i) then
			break
		end
		local stop = i + size(string.byte(s, i) :: number) - 1
		if stop > #s then
			break
		end
		last = stop
		i = stop + 1
	end
	return last
end

-- Its first `chars` characters: a string that starts and ends whole, whatever
-- the cuts already made in it (the pieces of a character at either end are
-- dropped rather than shown as U+FFFD).
function M.head(s: string, chars: number): string
	if chars <= 0 then
		return ""
	end
	local from = 1
	while from <= #s and not M.starts(s, from) do
		from += 1
	end
	local seen = 0
	for i = from, #s do
		if M.starts(s, i) then
			seen += 1
			if seen > chars then
				return string.sub(s, from, i - 1)
			end
		end
	end
	return string.sub(s, from, whole_end(s, from))
end

-- Its ASCII letters upper-cased, everything else as it is: `string.upper`
-- works a byte at a time, and a title in Chinese has no case to change
-- (nor a byte to remap).
function M.upper(s: string): string
	return (string.gsub(s, "%l", string.upper))
end

-- Its first character upper-cased, the rest as it is (past any pieces of a
-- character a cut upstream left at its start).
function M.capitalize(s: string): string
	local at = 1
	while at <= #s and not M.starts(s, at) do
		at += 1
	end
	local head = M.head(string.sub(s, at), 1)
	return M.upper(head) .. string.sub(s, at + #head)
end

return M
