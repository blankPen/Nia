-- Watchdog's window: hands the settings and the words to the service (a
-- service can read neither) and says what the service reported.
--
-- The work is the service's (service.luau), which runs with no window
-- open: the window only carries the settings and the texts over, and
-- shows the report.

local nia = require("./nia")("watchdog")

local quiet = nia.setting("quiet")
local stuck = nia.setting("stuck")
local nudges = nia.setting("nudges")

-- A setting reads its default when it was never set, but a number it is
-- not would break the arithmetic below.
local function number(box: any, fallback: number): number
	local value = box:get()
	if type(value) ~= "number" then
		return fallback
	end
	return value
end

-- The plugin's own words, in the language Nia is in. A key the locale
-- does not have reads as the key itself: keep the English then.
local function word(key: string, fallback: string): string
	local text = nia.s(key)
	if type(text) ~= "string" or text == "" or text == key then
		return fallback
	end
	return text
end

local function configure()
	nia.service():call("configure", {
		quiet = number(quiet, 10) * 60,
		stuck = number(stuck, 10) * 60,
		nudges = number(nudges, 3),
		words = {
			title = word("watch.title", "The chat may be stuck"),
			body = word("watch.body", "This chat has been silent for {n} minutes (after being asked how far it had got)."),
			ask = word("watch.ask", "It has been {n} minutes. Please report in a sentence or two how far you have got: what you are doing, where you are stuck, what is left. If all is well, carry on."),
		},
	}):after(function() end, function() end)
end

-- At start, and again whenever a setting changes.
configure()
nia.on_setting(function(_id: string, _value: any, _was: any)
	configure()
end)

nia.service():on("stalled", function(e)
	local title = e.chat
	local session = nia.sessions()[e.chat]
	if session and session.title then
		title = session.title
	end
	nia.toast(nia.s("watch.toast", { title = title }))
end)
