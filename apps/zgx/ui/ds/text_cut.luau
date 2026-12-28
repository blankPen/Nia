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
--   text_cut.floor(s, at)      the first byte of the character at `at`
--   text_cut.end_of(s, at)     the last byte of the character at `at`
--   text_cut.slice(s, a, b)    the bytes `a` to `b`, cut where characters are whole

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

-- The first byte of the character that byte `at` of `s` falls in: the
-- largest byte at or before `at` that starts a character (0 before the
-- string). A byte `at` that is a character's last byte is in that
-- character, so this is its first byte, not `at`.
function M.floor(s: string, at: number): number
	if at < 1 then
		return 0
	end
	if at > #s then
		at = #s
	end
	while at > 0 and not M.starts(s, at) do
		at -= 1
	end
	return at
end

-- The last byte of the character that byte `at` of `s` falls in (the
-- string's length past its end). The character is whole: a byte in its
-- middle is in it too.
function M.end_of(s: string, at: number): number
	local n = #s
	if at < 1 then
		return 0
	end
	if at > n then
		return n
	end
	local f = M.floor(s, at)
	if f < 1 then
		-- (A lead byte the string's end cut off is no character at all: the
		-- byte stands for itself.)
		return at
	end
	local b = string.byte(s, f) :: number
	return math.min(n, f + size(b) - 1)
end

-- The bytes `a` to `b` of `s` (1-based, inclusive; to its end when `b` is
-- nil), cut where characters are whole: a range that fell between the
-- bytes of one character takes the whole of that character instead, so no
-- piece of a character is ever handed on (a piece shows as U+FFFD).
function M.slice(s: string, a: number, b: number?): string
	local n = #s
	if b == nil then
		b = n
	end
	if a < 1 then
		a = 1
	end
	if b > n then
		b = n
	end
	if a > b then
		return ""
	end
	local f = M.floor(s, a)
	local t = M.end_of(s, b)
	if f < 1 then
		f = 1
	end
	if t > n then
		t = n
	end
	if f > t then
		return ""
	end
	return string.sub(s, f, t)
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
-- and the `%l` class both go byte by byte through the C library's
-- `toupper`/`islower`, which follow the process locale. Once the embedded
-- terminal (Ghostty) initializes, the UI process runs under en_US.UTF-8,
-- where a Chinese character's lead byte is taken for a Latin-1 letter and
-- mapped (0xE5 of `对` becomes 0xC5, so `对话` shows as `ů` + U+FFFD +
-- `话`). `[a-z]` matches raw bytes whatever the locale: only a–z change.
function M.upper(s: string): string
	return (string.gsub(s, "[a-z]", function(c: string): string
		return string.char((string.byte(c) :: number) - 32)
	end))
end

-- Its first character upper-cased when it is an ASCII letter, the rest as
-- it is (past any pieces of a character a cut upstream left at its start).
function M.capitalize(s: string): string
	local at = 1
	while at <= #s and not M.starts(s, at) do
		at += 1
	end
	local head = M.head(string.sub(s, at), 1)
	return M.upper(head) .. string.sub(s, at + #head)
end

return M
